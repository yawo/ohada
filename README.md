# ohada

## Documentation

- [Guide expert-comptable](docs/expert-comptable.md) — flux de travail, contrôles HITL, rapprochement banque / Mobile Money, craintes et FAQ.
- [Connexion Google](docs/connexion-google.md) — OIDC serveur, sessions navigateur, enrôlement et rollback (#163), désactivé par défaut.
- [Lien de démo](docs/lien-demo.md) — invitation à usage unique, lecture seule sur tenant fictif, émission/révocation opérateur (#164), désactivé par défaut.
- [Validation fiscale](docs/fiscal-validation.md) — règles fiscales CI/TG et leur état de vérification.
- [Dossier sourcé tg-2026-v1 vs OTR](docs/country-packs/tg-2026-v1-vs-otr.md) — confrontation du pack draft Togo aux sources officielles, photographie datée du 22 décembre 2026, note de mise à jour du 23 décembre ; ce dossier ne valide aucune règle par lui-même.

## Lancement local

Parcours vérifié de bout en bout sur une base vierge (backend SQLite +
frontend Vite, sans aucune clé IA) : le serveur démarre, crée le premier
tenant, émet un jeton, et le frontend s'y connecte. L'ingestion de
documents est la seule fonction inactive sans configuration IA (voir
« Limites en local »).

### Prérequis

- Rust stable (le fichier `rust-toolchain.toml` le sélectionne via rustup ;
  `rust-version = "1.75"` minimum déclaré). Première compilation :
  quelques minutes.
- Node.js 22 (version CI ; testé aussi en 24) et npm, pour le frontend.
- Python 3, uniquement pour `scripts/migrate.py` (optionnel, voir plus bas).
- Aucun PostgreSQL requis en local : SQLite suffit. PostgreSQL 17 +
  pgvector ne sert qu'en production/CI.
- `curl` et `openssl` pour les exemples ci-dessous.

### 1. Backend (API, port 3000)

Le serveur applique les migrations automatiquement au démarrage : il n'y a
rien à préparer, une base SQLite vide est créée au premier lancement.
Deux variables sont obligatoires : `DATABASE_URL` et `API_TOKEN_HASH_KEY`
(secret stable d'au moins 32 octets, qui hache les jetons — le changer
invalide tous les jetons existants). Au tout premier démarrage, ajoutez
`API_TENANT_TOKENS` pour provisionner un jeton d'amorçage (bootstrap) :
format `tenant-id:actor-id:scopes:token`, ici un tenant jetable
`bootstrap` avec le scope `admin`. `CORS_ALLOWED_ORIGINS` autorise le
frontend Vite (origine exacte `http://localhost:5173` — attention,
`http://127.0.0.1:5173` est une autre origine) :

```sh
export API_TOKEN_HASH_KEY="$(openssl rand -hex 32)"  # à conserver : stable entre redémarrages
DATABASE_URL=sqlite:dev.db \
API_TENANT_TOKENS='bootstrap@CI:dev:admin:jeton-bootstrap-local' \
CORS_ALLOWED_ORIGINS='http://localhost:5173' \
cargo run -p api-server
```

Au démarrage, les migrations s'appliquent une à une (`applied migration
...`), puis deux avertissements normaux en local sans configuration
supplémentaire :

- `warning: skipping migration 0006...` : l'extension sqlite-vec n'est pas
  configurée (`SQLITE_VEC_PATH`). Sans effet : la table
  `account_embeddings` n'est utilisée par aucun code à ce jour.
- `warning: document ingestion disabled: missing provider credential...
  JEV_API_KEY` : sans clé IA, `POST /documents` répondra `503`, le reste
  de l'API fonctionne.

Vérification rapide (autre terminal) :

```sh
curl http://127.0.0.1:3000/healthz
# {"status":"ok"}
curl -H 'Authorization: Bearer jeton-bootstrap-local' http://127.0.0.1:3000/me
# {"actor":"dev","scopes":["admin"],"tenant_id":"bootstrap","tenants":["bootstrap"]}
```

Le serveur écoute par défaut sur `127.0.0.1:3000` (`API_BIND_ADDR` pour
changer). Le contrat OpenAPI est servi publiquement sur
`GET /openapi.json`.

### 2. Créer le vrai tenant et son jeton

Le tenant `bootstrap` n'a aucun journal seedé : il ne sert qu'à créer le
vrai tenant via `POST /tenants` (scope `admin`), qui seede les journaux
(HA, VE, BQ, CA, OD, AN, MM) et renvoie le premier jeton admin du tenant,
une seule fois :

```sh
curl -X POST -H 'Authorization: Bearer jeton-bootstrap-local' \
  -H 'Content-Type: application/json' \
  -d '{"id":"mon-entreprise","name":"Mon Entreprise","country_code":"CI"}' \
  http://127.0.0.1:3000/tenants
# {"id":"mon-entreprise","country_code":"CI","journals":["HA","VE","BQ","CA","OD","AN","MM"],
#  "token":"ohada_...","token_scopes":["admin"], ...}
```

Notez le `token` renvoyé : c'est celui à utiliser partout ensuite (API et
frontend). `country_code` vaut `CI` ou `TG`.

Ensuite, redémarrez le serveur **sans** `API_TENANT_TOKENS` : le
provisionnement n'a lieu qu'une fois et la variable ne doit pas rester.
Attention : retirer la variable ne révoque pas le jeton bootstrap, qui
reste valide. Pour le neutraliser, faites-le tourner une fois (l'ancien
jeton devient invalide immédiatement) et jetez le nouveau :

```sh
curl -X POST -H 'Authorization: Bearer jeton-bootstrap-local' \
  http://127.0.0.1:3000/auth/rotate
curl -H 'Authorization: Bearer jeton-bootstrap-local' http://127.0.0.1:3000/me
# 401
```

### 3. Frontend (port 5173)

```sh
cd frontend
npm ci
npm run dev
# VITE ready — Local: http://localhost:5173/
```

Ouvrez `http://localhost:5173`, puis dans l'écran Réglages collez le jeton
du tenant (celui renvoyé par `POST /tenants`) et enregistrez : le frontend
le vérifie via `GET /me`. Par défaut, le frontend appelle
`http://127.0.0.1:3000` ; pour une autre adresse d'API, définissez
`VITE_API_URL` avant `npm run dev` (ou changez l'URL dans Réglages), et
ajoutez l'origine du frontend à `CORS_ALLOWED_ORIGINS` côté serveur.

### Variables d'environnement (local)

| Variable | Obligatoire | Défaut | Rôle |
| --- | --- | --- | --- |
| `DATABASE_URL` | oui | — | `sqlite:dev.db` en local (fichier créé au démarrage). |
| `API_TOKEN_HASH_KEY` | oui | — | Secret stable ≥ 32 octets ; le changer invalide tous les jetons. |
| `API_TENANT_TOKENS` | premier démarrage | — | Jeton bootstrap (`tenant:acteur:scopes:token`) ; retirer après création du tenant. |
| `CORS_ALLOWED_ORIGINS` | pour le frontend | aucune origine | Origines autorisées, séparées par des virgules ; `http://localhost:5173` pour Vite. |
| `FRONTEND_DIST_DIR` | non | `/app/frontend/dist` si présent | Build frontend servi par l'API (même origine, zéro CORS) ; en production l'image contient `dist/`. |
| `API_BIND_ADDR` | non | `127.0.0.1:3000` | Adresse d'écoute de l'API. |
| `STORAGE_DIR` | non | `storage` | Pièces uploadées (`STORAGE_DIR/<tenant>/<sha256>`). |
| `SQLITE_VEC_PATH` | non | — | `vec0.so` sqlite-vec pour la migration 0006 ; ignorée sans elle. |
| `JEV_API_KEY`, `GEMINI_API_KEY` | non | — | Mode IA historique : active l'ingestion de documents. |
| `VITE_API_URL` (frontend) | non | même origine en prod, `http://127.0.0.1:3000` en dev | Adresse de l'API vue par le navigateur. |

La liste complète (Vertex, Cloud Run) est dans « Variables
d'environnement » plus bas.

### Limites en local

- Sans clé IA (`JEV_API_KEY`/`GEMINI_API_KEY`) ni mode Vertex,
  `POST /documents` répond `503 {"error":"ingestion not configured"}` ;
  tout le reste (journal, HITL, rapprochement, réglages) fonctionne.
- Même avec les clés du mode historique, l'imputation des factures reste
  différée (`IMPUTATION_UNAVAILABLE`) ; les suggestions d'imputation
  exigent le mode Vertex (voir « Mode Google Cloud / Vertex AI »), qui
  attend l'identité Cloud Run et ne se teste pas tel quel en local.
- `make migrate-sqlite` n'est **pas** nécessaire (le serveur migre au
  démarrage) et échoue si le paquet Python `sqlite-vec` n'est pas installé
  (`pip install sqlite-vec`) : c'est la migration 0006, que le serveur,
  lui, saute proprement sans `SQLITE_VEC_PATH`.
- Base locale = fichier `dev.db` (ignoré par git, comme `storage/` n'est
  pas ignoré : pensez à ne pas le commiter). Repartir de zéro : arrêter le
  serveur, supprimer `dev.db`, relancer avec `API_TENANT_TOKENS`.

### Dépannage

- `API_TOKEN_HASH_KEY must be set...` au démarrage : variable absente ou
  trop courte (< 32 octets).
- `401` sur `/me` : jeton absent, révoqué, ou `API_TOKEN_HASH_KEY`
  différente de celle du provisionnement.
- Le navigateur bloque les appels API (erreur CORS dans la console) :
  `CORS_ALLOWED_ORIGINS` absente ou origine différente — `localhost` et
  `127.0.0.1` ne sont pas interchangeables.
- `503 ingestion not configured` sur `POST /documents` : aucune clé IA
  configurée, comportement attendu (voir « Limites en local »).
- Port déjà pris : `API_BIND_ADDR=127.0.0.1:3001 cargo run -p api-server`
  côté API (et `VITE_API_URL=http://127.0.0.1:3001` côté frontend) ;
  Vite choisit lui-même un autre port si 5173 est occupé — pensez alors à
  mettre à jour `CORS_ALLOWED_ORIGINS`.

### Tests

```sh
cargo test --workspace   # backend
cd frontend && npm test && npm run typecheck && npm run build
```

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
explicite pour les opérations HITL ou admin. Si le tenant n'existe pas
encore (premier démarrage), sa ligne est créée au provisionnement
(`name` = tenant-id, aucun journal seedé) : pays via le suffixe optionnel
`tenant-id@CI` ou `tenant-id@TG`, défaut `TG` sans suffixe. Ce tenant
bootstrap est un porteur d'admin jetable, pas un tenant fiscal : créez le
vrai tenant via `POST /tenants` (pays explicite, journaux seedés), retirez
`API_TENANT_TOKENS`, puis supprimez jeton et tenant bootstrap. Un tenant
existant n'est jamais modifié par le bootstrap. Les jetons sont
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
le pipeline s'exécute dans l'ordre triage → extraction → relevé
(`financial_account_id` requis) ou suggestions de comptes (factures, mode
Vertex uniquement). `GET /documents/{id}` (scope `read`) renvoie le statut du
document. Un fichier identique pour le même tenant est rejeté en `409`.

### Mode Google Cloud / Vertex AI

`OHADA_AI_PROVIDER=vertex` utilise l'identité de service Cloud Run pour le
triage et l'extraction (Gemini 3.8 Flash par défaut) ainsi que pour la
décision d'imputation (Gemini Decisions). La clé Jev n'est pas requise dans
ce mode ; `GEMINI_API_KEY` reste requise pour Gemini Decisions, sauf si le
projet est sur la liste d'autorisation Vertex de cette API (voir plus bas).
L'API Vertex AI doit être activée et le compte de service doit disposer de
l'autorisation de prédiction (`aiplatform.endpoints.predict`, par exemple via
`roles/aiplatform.user`). Ce mode attend le serveur de métadonnées Google,
pas un fichier de clé ni le jeton d'un utilisateur. Limiter les premiers
essais sur un projet approuvé à des pièces fictives. Le triage et
l'extraction envoient la pièce à Vertex AI. Les passages d'imputation
utilisent les données extraites, sans renvoyer la pièce originale.

**Décision (Gemini Decisions).** Le choix et l'évaluation des comptes
passent par l'API Gemini Decisions, un modèle discriminatif qui renvoie des
probabilités calibrées sans générer de texte. L'étape Choice est une
question `choice` (les cinq candidats plus une option fourre-tout `AUTRE`,
qui évite un choix forcé parmi de mauvais candidats) ; l'étape Score regroupe
en une seule requête des questions binaires `noul` : une par ligne, une
globale, une pour la revue humaine et une par risque fiscal. Une probabilité
binaire devient des points de base ; le seuil de décision binaire est 0,5.
La justification stockée est reconstruite de façon déterministe à partir des
probabilités, et `product_category_hint` n'est plus produit (le flag
`REDUCED_VAT_POSSIBLE` couvre ce risque). Le transport se choisit par
`OHADA_DECISIONS_BACKEND` : `developer` (défaut) appelle `gemini-decision-1`
sur la Gemini Developer API avec `GEMINI_API_KEY` (niveau sans frais
disponible, puis facturé au million de jetons d'entrée) ; `vertex` appelle
`gemini-decision-exp` sur l'emplacement `global` avec l'identité Cloud Run,
sans clé — mais Google réserve ce transport aux projets sur liste
d'autorisation (HTTP 404 sinon), donc il reste un opt-in explicite.

**Embeddings.** `gemini-embedding-001` est utilisé en 1 024 dimensions.
Le catalogue utilise `RETRIEVAL_DOCUMENT`, les lignes `RETRIEVAL_QUERY`.
La génération est en `eu` et les embeddings en `europe-west4` par défaut.
La dimension ne change pas, mais les vecteurs BGE-M3 et Gemini ne sont
pas interchangeables. Le mode Vertex ne lit ni n'écrase la table historique
`account_embeddings`. Avant de l'activer, utiliser un catalogue SYSCOHADA
validé (le fichier d'exemple du dépôt n'est pas validé), puis calculer un
snapshot complet. Ne pas modifier `verified` sur le fichier d'exemple
pour passer la validation. La commande suivante effectue de vrais appels
potentiellement facturés : l'exécuter explicitement dans un environnement
Google Cloud disposant de l'identité et des permissions voulues, après accord.

```sh
GOOGLE_CLOUD_PROJECT=PROJECT \
  api-server --build-vertex-catalog /config/accounts.json > /config/gemini-index.new.json
```

Après un code de sortie 0, monter le catalogue et le snapshot ensemble en
lecture seule (`OHADA_VERTEX_CATALOG_PATH` et `OHADA_VERTEX_INDEX_PATH`).
Changer ensemble ces deux fichiers lors d'une nouvelle révision du service.
L'API vérifie le hash SHA-256 des octets du catalogue, l'identité et la version
du modèle, les codes, la couverture et chaque dimension avant de servir les
uploads Vertex. Elle ne recalcule pas l'index au démarrage ni lors d'un upload.
En cas de changement de catalogue ou d'espace vectoriel, générer un nouveau
snapshot complet. Aucun backfill des factures déjà extraites n'est déclenché.

**Résultat.** Pour une facture, le serveur compare la ligne aux comptes
postables éligibles, limite la sélection à cinq candidats, puis demande à
Gemini Decisions un compte ou `AUTRE` avec leurs probabilités calibrées,
puis une confiance par ligne et globale. Le code vérifie les références,
les comptes, les scores et le schéma final.
Le résultat est visible dans `document.imputation_suggestion` au retour du
POST et sur `GET /documents/{id}` (tenant courant). Il contient les candidats
et les versions utilisées. La migration `0013` ajoute une table distincte
reliée à l'extraction, sans réécrire les vecteurs, pièces ou journaux existants.
Le document reste `EXTRACTED` avec `entry_deferred_reason: "SUGGESTION_ONLY"`.
Un avis `needs_human_review` ne crée pas de tâche HITL. Aucun montant fiscal
n'est calculé par Gemini et aucune écriture n'est créée ou postée. La prochaine
étape est un générateur déterministe d'écritures (contreparties, taxes,
contrôle de l'équilibre), puis le routage HITL. La préversion est limitée à
20 lignes par facture et ne comporte pas d'écran pour les suggestions.
Les relevés suivent toujours leur parcours de validation existant, sans
imputation de facture.

Sans `OHADA_AI_PROVIDER=vertex`, le mode historique Jev + Gemini Developer API
reste disponible. Il ne produit pas de suggestions et garde
`entry_deferred_reason: "IMPUTATION_UNAVAILABLE"` pour les factures extraites.
Si la configuration du mode choisi n'est pas valide, `POST /documents`
répond `503` et le reste de l'API peut continuer à servir.

Sources Google Cloud : [modèles et durée de vie](https://docs.cloud.google.com/gemini/platform/models/model-versions),
[Gemini 3.8 Flash](https://docs.cloud.google.com/gemini-enterprise-agent-platform/models/gemini/3-8-flash),
[API d'embeddings texte](https://docs.cloud.google.com/gemini-enterprise-agent-platform/reference/models/text-embeddings-api),
[sorties structurées](https://docs.cloud.google.com/gemini/platform/models/capabilities/control-generated-output),
[Gemini Decisions (référence)](https://aistudio.google.com/api-reference/decisions),
[Gemini Decisions (guide)](https://aistudio.google.com/docs/decisions-api),
[résidence des données](https://docs.cloud.google.com/gemini/platform/resources/data-residency),
[identité Cloud Run](https://docs.cloud.google.com/run/docs/configuring/instances/service-identity).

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
| `OHADA_AI_PROVIDER` | `legacy` | `vertex` pour le parcours Google. |
| `OHADA_PROFILE` | `production` | Profil validé (`production` ou `fictitious-test`) ; inconnu = démarrage refusé. Ne choisit plus la version d'extraction. |
| `OHADA_EXTRACTION_VERSION` | `v2` | Sélecteur explicite `v1` ou `v2`, indépendant du profil et du provider ; absent = v2 pour les nouvelles extractions. Retour v1 = poser `v1` puis redémarrer (retirer le profil test ne suffit plus), sans réécrire le persisté. Cf. `docs/extraction-v2.md`. |
| `OHADA_SN_ENABLED` | `false` | Flag Sénégal (#112), fermé par défaut ; SN accepté seulement flag ouvert et pack affecté `sn-2026-v1-2` (1.2.0, published, e-facture hors périmètre) effectivement publié, aucun repli CI/TG. Absent = `false`, valeur invalide = démarrage refusé. Ouverture du flag = décision de déploiement séparée. |
| `OHADA_GOOGLE_AUTH_ENABLED` | `false` | Connexion Google OIDC (#163), fermée par défaut ; ouverte, exige `GOOGLE_OIDC_ISSUER`, `GOOGLE_OIDC_CLIENT_ID`, `GOOGLE_OIDC_CLIENT_SECRET` (Secret Manager) et `OHADA_PUBLIC_ORIGIN` (origine HTTPS exacte), sinon démarrage refusé. Cf. `docs/connexion-google.md`. |
| `OHADA_BROWSER_SESSION_TTL_SECONDS` | `14400` | Expiration absolue des sessions navigateur (300 à 86400). |
| `OHADA_DEMO_LINK_ENABLED` | `false` | Liens de démo jetables/durables (#164, #167), fermés par défaut ; ouvert, exige `OHADA_PUBLIC_ORIGIN` et `OHADA_DEMO_TENANT_IDS` (tenants fictifs explicites), sinon démarrage refusé. Cf. `docs/lien-demo.md`. |
| `OHADA_WAVE_ENABLED` | `false` | Synchronisation Wave en lecture seule (#174), fermée par défaut ; valeur invalide = démarrage refusé. Ouverte, exige `OHADA_WAVE_API_KEY` (secret d'environnement, jamais en base ni dans l'interface) et `OHADA_WAVE_BASE_URL` (aucun hôte par défaut inventé) pour appeler, sinon la route répond `503 WAVE_SYNC_NOT_CONFIGURED`. Activation réelle = feu vert séparé après le go/no-go de `docs/wave-sync.md`. |
| `OHADA_DEMO_TRUST_X_FORWARDED_FOR` | `false` | Quota démo par source (#164) : `true` seulement si la chaîne de confiance proxy est établie (dernière entrée `X-Forwarded-For`) ; sinon pair TCP seul, en-tête ignoré. Cf. `docs/lien-demo.md`. |
| `GOOGLE_CLOUD_PROJECT` | — | Projet Vertex en mode `vertex`. |
| `OHADA_VERTEX_CATALOG_PATH`, `OHADA_VERTEX_INDEX_PATH` | — | Catalogue JSON validé et snapshot Gemini requis en mode `vertex`. |
| `OHADA_VERTEX_GENERATION_MODEL` | `gemini-3.8-flash` | Modèle Vertex pour la génération structurée (triage et extraction). |
| `OHADA_DECISIONS_BACKEND` | `developer` | Transport de l'API Gemini Decisions ; `vertex` (sans clé) exige un projet sur liste d'autorisation Google. |
| `OHADA_GEMINI_DECISION_MODEL` | `gemini-decision-exp` (Vertex), `gemini-decision-1` (Developer) | Modèle Gemini Decisions pour le choix et le score d'imputation. |
| `OHADA_VERTEX_GENERATION_LOCATION`, `OHADA_VERTEX_EMBEDDING_LOCATION` | `eu`, `europe-west4` | Emplacements Vertex (vérifier la disponibilité et la résidence avant toute modification). |
| `JEV_API_KEY`, `JEV_API_URL` | — | Triage du mode historique seulement. |
| `GEMINI_API_KEY`, `GEMINI_API_URL`, `GEMINI_FLASH_MODEL`, `GEMINI_PRO_MODEL` | — | Extraction Gemini Developer API en mode historique ; `GEMINI_API_KEY` sert aussi au transport `developer` de Gemini Decisions. |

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
# JEV_API_KEY : mode legacy uniquement. GEMINI_API_KEY : mode legacy et, sauf
# liste d'autorisation Vertex pour Gemini Decisions, mode vertex.
gcloud secrets create jev-api-key --data-file=- <<<"VOTRE_CLE_JEV"
gcloud secrets create gemini-api-key --data-file=- <<<"VOTRE_CLE_GEMINI"
```

Construction de l'image et exemple historique de déploiement. Pour le mode
Vertex, remplacer les clés Jev/Gemini par l'identité de service et les
variables/montages décrits ci-dessus :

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

