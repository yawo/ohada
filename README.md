# ohada

## Migrations

Les migrations communes restent dans `migrations/` et sont appliquées dans l'ordre
`0001_ledger.sql`, garde-fous `0002` spécifiques au moteur, puis
`0003_money_routing.sql`. Le runner `scripts/migrate.py` sélectionne explicitement
la variante SQLite ou PostgreSQL et enregistre chaque migration appliquée dans
`_schema_migrations`.

En local, créez ou mettez à jour `dev.db` avec :

```sh
make migrate-sqlite
```

Cette commande utilise `sqlite:dev.db`. Pour PostgreSQL, définissez `DATABASE_URL`,
puis lancez `make migrate-pg`. `make check-migrations` est destiné à CI : il exige
un schéma PostgreSQL vide, applique toutes les migrations sur les deux moteurs
(SQLite en mémoire et PostgreSQL), puis compare les noms des tables et colonnes.

Le serveur applique aussi ces migrations automatiquement à son démarrage
(`crates/api-server/src/migrations.rs`, mêmes fichiers et même ordre) : un
démarrage sur une base vide crée le schéma, un redémarrage ne rejoue rien.
Cas particulier : la migration `0006` sur SQLite crée une table virtuelle
`vec0` et exige l'extension sqlite-vec ; définissez `SQLITE_VEC_PATH` vers
le `vec0.so` (dans l'image Docker, `/usr/local/lib/vec0.so`). Sans cette
variable, 0006 est ignorée avec un avertissement — la table
`account_embeddings` n'est utilisée par aucun code Rust à ce jour.

## API HITL

Lancez l'API (les migrations s'appliquent automatiquement au démarrage) :

```sh
API_TOKEN_HASH_KEY="${API_TOKEN_HASH_KEY:?set a stable secret of at least 32 bytes}" \
DATABASE_URL=sqlite:dev.db cargo run -p api-server
```

`API_BIND_ADDR` configure l'écoute ; par défaut le serveur reste lié à
`127.0.0.1:3000`. `API_TOKEN_HASH_KEY` doit être générée aléatoirement,
conservée dans un gestionnaire de secrets et rester stable entre les
redémarrages. Pour provisionner les premiers jetons d'un tenant, définissez
temporairement `API_TENANT_TOKENS` dans le format
`tenant-id:actor-id:scopes:token`, avec des entrées séparées par `;` et des
scopes séparés par `,` (`read`, `hitl`, `admin`). L'ancien format
`tenant-id:actor-id:token` reste accepté en lecture seule ; ajoutez un scope
explicite pour les opérations HITL ou admin. Les jetons sont
hachés par HMAC-SHA-256 avec cette clé avant insertion et ne sont provisionnés
que si le tenant n'a pas encore d'historique de jetons ; retirez donc cette
variable après le provisionnement initial. Le jeton porteur doit être transmis dans
`Authorization`, et l'identifiant d'acteur vient de la base, jamais de la
requête cliente.

Routes disponibles : `GET /hitl` (tâches ouvertes, pagination `limit` /
`offset`), `GET /hitl/count`, `GET /hitl/{task_id}` (extraction, décision
d'imputation, raisons et lignes), ainsi que `POST /hitl/{task_id}/approve`,
`POST /hitl/{task_id}/correct` et `POST /hitl/{task_id}/reject`. Les lectures
exigent `read`, les décisions HITL `hitl`, et `admin` inclut les deux droits.
`POST /entries/{id}/reverse` (scope `hitl`) extourne seule une écriture
`POSTED` : lignes exactement inversées, libellé préfixé `EXT-`, née `POSTED`,
originale inchangée, trace dans `audit_log`.
`POST /auth/rotate` exige `admin`, révoque immédiatement tous les jetons actifs
du tenant et renvoie le nouveau jeton une seule fois. Chaque succès, échec,
limitation, verrouillage, rotation et action HITL est écrit dans `audit_log`;
les échecs sans tenant connu y sont enregistrés avec `tenant_id` nul. Une
limitation par jeton et un verrouillage temporaire après cinq échecs répétés
sont également appliqués. Une correction d'une écriture déjà postée conserve
l'original et crée une extourne et une nouvelle écriture postée. Les
intégrations internes peuvent appeler
`AppState::notify_pending_hitl` après la création d'une tâche pour émettre un
événement broadcast ; `GET /hitl/count` fournit aussi un point de comptage pour
le polling.

Le contrat HTTP est servi par `GET /openapi.json` (route publique).

## Contrat API et conventions DTO

Le contrat HTTP est figé dans `specs/openapi.json` (OpenAPI 3). Toute route
ajoutée, retirée ou modifiée doit être répercutée dans ce fichier dans le même
commit : le test `openapi_spec_covers_all_routes` compare les routes axum
(`API_ROUTES`) aux chemins documentés et casse la CI en cas d'écart. La spec
est maintenue à la main (pas de génération `utoipa`) et servie telle quelle par
`GET /openapi.json`.

Conventions des DTO :

- Montants XOF : entiers `i64` (FCFA, 0 décimale) sérialisés en **string**
  JSON (`"54000"`), jamais en nombre, pour éviter toute perte de précision
  côté client (décision FRONTEND.md §0.2 #4). En entrée, les deux formes
  (string ou entier JSON) restent acceptées.
- Identifiants : `TEXT` (UUID), sérialisés en string.
- Dates : `entry_date` au format `YYYY-MM-DD` ; horodatages en TEXT
  (`CAST(CURRENT_TIMESTAMP AS TEXT)`).
- Enums : `SCREAMING_SNAKE_CASE` (`POSTED`, `PENDING_HITL`, `VAT_INPUT`, ...).
- Confidences, taux et scores : entiers en points de base
  (`confidence_bp`, 0-10000).
- Erreurs : `{ "error": "message" }` avec le code HTTP adapté.
## Ingestion de documents

`POST /documents` (scope `hitl`) accepte un fichier binaire brut (corps =
fichier, `Content-Type` = type MIME) ou un `multipart/form-data` (champ
`file`, champ texte optionnel `financial_account_id`). Types acceptés : PDF,
PNG, JPEG, WebP ; taille maximale 20 Mio. Le fichier est stocké sous
`STORAGE_DIR/<tenant_id>/<sha256>` (`STORAGE_DIR` vaut `storage` par défaut),
son `sha256` est calculé, la pièce est insérée dans `source_documents`, puis
le pipeline complet s'exécute dans l'ordre triage (Jev) → extraction
(Gemini) → lignes de relevé (relevés, `financial_account_id` requis) →
étape d'écriture (factures). `GET /documents/{id}` (scope `read`) renvoie le
statut : `RECEIVED`, `ACCEPTED`, `IGNORED`, `EXTRACTED`, `PENDING_HITL`,
`POSTED`, `REJECTED` ou `ERROR` (avec `error_message` persistant). Le même
fichier (même `sha256`) pour le même tenant est rejeté en `409` sans
dupliquer ni document ni extraction.

Les clients HTTP réels Jev et Gemini vivent dans `crates/ai-pipeline/src/clients.rs`
(`JEV_API_URL`, `JEV_API_KEY`, `GEMINI_API_KEY`, `GEMINI_API_URL`,
`GEMINI_FLASH_MODEL`, `GEMINI_PRO_MODEL`, `JEV_TIMEOUT_SECS`,
`GEMINI_TIMEOUT_SECS`, délai par défaut 30 s ; les clés ne sont jamais
journalisées). Sans ces clés, le serveur démarre quand même mais
`POST /documents` répond `503`. Le contrat HTTP Jev est
[À VÉRIFIER] auprès du fournisseur (voir le module). L'étape d'écriture est
différée en production (`entry_deferred_reason: "IMPUTATION_UNAVAILABLE"`) :
l'imputation réelle exige un fournisseur d'embeddings BGE-M3 qui n'existe pas
encore dans ce dépôt ; les tests injectent une étape de test qui prouve le
câblage ingestion → `generate_entry` → HITL.

## Fichiers et réglages

`GET /tenants/{id}/documents/{doc_id}/file` (scope `read`) sert le fichier
uploadé avec son `mime_type` enregistré (proxy same-origin depuis
`STORAGE_DIR`, pas d'URL présignée) ; le `sha256` du contenu relu est
vérifié, et tout chemin hors du stockage du tenant est refusé. `GET /me`
renvoie l'acteur et le(s) tenant(s) résolus depuis le jeton. `GET
/tenants/{id}/settings` (scope `read`) renvoie `country_code`,
`hitl_amount_threshold_xof` (XOF string), `hitl_confidence_threshold_bp`
et `reconciliation_date_window_days`. `PATCH /tenants/{id}/settings`
(scope `admin`) met à jour les seuils fournis uniquement (entiers, `0`
désactive le seuil de montant) ; chaque changement est écrit dans
`audit_log` (`SETTINGS_UPDATE`).

## Déploiement (Cloud Run)

### Image Docker

Image multi-étapes, base finale Debian slim (bookworm, glibc), utilisateur
non root (`ohada`, uid 10001), binaire `api-server` seul + `vec0.so`.
Un binaire statique musl a été écarté : les dépendances Rust compilent pour
`x86_64-unknown-linux-musl`, mais un binaire statique musl ne peut pas
charger l'extension sqlite-vec (`vec0.so`, liée à glibc), nécessaire à la
migration 0006 sur SQLite — l'image slim applique donc l'intégralité des
migrations au démarrage. Aucun secret n'est présent dans l'image : tout
arrive par variables d'environnement (Secret Manager en production).

Construction et test local (SQLite, vérifie `/healthz` après démarrage) :

```sh
docker build -t ohada-api .
docker run --rm -p 8080:8080 \
  -e DATABASE_URL='sqlite:/tmp/ohada-test.db' \
  -e API_TOKEN_HASH_KEY='cle-de-test-d-au-moins-32-octets-pour-les-tests' \
  ohada-api
curl http://127.0.0.1:8080/healthz
# {"status":"ok"}
```

### Variables d'environnement

| Variable | Défaut | Description |
| --- | --- | --- |
| `DATABASE_URL` | — (obligatoire) | `sqlite:dev.db` en local ; `postgres://...` en production (Cloud SQL). |
| `API_BIND_ADDR` | `127.0.0.1:3000` | Adresse d'écoute, prioritaire sur `PORT`. |
| `PORT` | — | Injectée par Cloud Run (8080) : le serveur écoute alors sur `0.0.0.0:PORT`. |
| `API_TOKEN_HASH_KEY` | — (obligatoire) | Secret stable d'au moins 32 octets (HMAC-SHA-256 des jetons) ; cf. issue #35. |
| `API_TENANT_TOKENS` | — | Provisionnement initial des jetons (`tenant-id:actor-id:scopes:token`, `;` entre entrées) ; retirer après. |
| `CORS_ALLOWED_ORIGINS` | — (aucune origine) | Origines du frontend autorisées en CORS, séparées par des virgules (ex. `https://app.example.com`) ; sans elle, le navigateur bloque les appels quand frontend et API sont sur deux origines (issue #80). Auth par jeton porteur, pas de credentials. |
| `STORAGE_DIR` | `storage` | Stockage des pièces uploadées (`/var/lib/ohada/storage` dans l'image). |
| `SQLITE_VEC_PATH` | — | Chemin du `vec0.so` sqlite-vec (migration 0006 SQLite) ; `/usr/local/lib/vec0.so` dans l'image. |
| `JEV_API_KEY`, `JEV_API_URL` | — | Triage Jev (sans ces clés, `POST /documents` répond 503). |
| `GEMINI_API_KEY`, `GEMINI_API_URL`, `GEMINI_FLASH_MODEL`, `GEMINI_PRO_MODEL` | — | Extraction Gemini (sans ces clés, `POST /documents` répond 503). |

### Cloud Run

Instance PostgreSQL 17 + pgvector (Cloud SQL) :

```sh
gcloud sql instances create ohada-pg \
  --database-version=POSTGRES_17 --tier=db-custom-1-3840 --region=REGION
gcloud sql databases create ohada --instance=ohada-pg
# L'extension vector est créée par la migration 0006 au démarrage ;
# l'utilisateur de base doit donc pouvoir exécuter CREATE EXTENSION,
# sinon créez-la une fois : CREATE EXTENSION IF NOT EXISTS vector;
```

Secrets (jamais en clair, jamais commités) :

```sh
openssl rand -hex 32 | gcloud secrets create api-token-hash-key --data-file=-
gcloud secrets create database-url --data-file=- <<<"postgres://USER:PASSWORD@/ohada?host=/cloudsql/PROJECT:REGION:ohada-pg"
gcloud secrets create jev-api-key --data-file=- <<<"VOTRE_CLE_JEV"
gcloud secrets create gemini-api-key --data-file=- <<<"VOTRE_CLE_GEMINI"
```

Construction de l'image et déploiement du service :

```sh
gcloud builds submit --tag REGION-docker.pkg.dev/PROJECT/ohada/api-server .
gcloud run deploy ohada-api \
  --image REGION-docker.pkg.dev/PROJECT/ohada/api-server \
  --region REGION \
  --add-cloudsql-instances PROJECT:REGION:ohada-pg \
  --set-secrets DATABASE_URL=database-url:latest,API_TOKEN_HASH_KEY=api-token-hash-key:latest,JEV_API_KEY=jev-api-key:latest,GEMINI_API_KEY=gemini-api-key:latest
```

Sonde de démarrage (à déclarer dans le YAML du service, `gcloud run services replace`) :

```yaml
startupProbe:
  httpGet:
    path: /healthz
    port: 8080
  initialDelaySeconds: 5
  periodSeconds: 5
  failureThreshold: 6
```

`GET /healthz` est publique et ne touche pas la base : elle répond 200 dès
que le serveur écoute, donc après l'application des migrations au démarrage.

