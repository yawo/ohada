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

## API HITL

Lancez l'API après migration de la base :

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
