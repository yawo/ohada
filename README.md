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

Lancez l'API avec `DATABASE_URL` et `API_TENANT_TOKENS` :

```sh
DATABASE_URL=sqlite:dev.db \
API_TENANT_TOKENS='tenant-id:reviewer-id:secret-token' \
cargo run -p api-server
```

`API_BIND_ADDR` configure l'écoute ; par défaut le serveur reste lié à
`127.0.0.1:3000`. Chaque credential `tenant-id:reviewer-id:secret-token`,
séparé par `;`, donne accès à un seul tenant. Le client s'authentifie en
envoyant le secret comme jeton porteur dans l'en-tête `Authorization` ;
l'identifiant d'acteur vient du credential, jamais d'un paramètre fourni par
le client. Ces tokens constituent une authentification minimale : les stocker
dans un gestionnaire de secrets et remplacer ce mécanisme par une
authentification robuste avant toute exposition publique.

Routes disponibles : `GET /hitl` (tâches ouvertes, pagination `limit` /
`offset`), `GET /hitl/count`, `GET /hitl/{task_id}` (extraction, décision
d'imputation, raisons et lignes), ainsi que `POST /hitl/{task_id}/approve`,
`POST /hitl/{task_id}/correct` et `POST /hitl/{task_id}/reject`. Les actions
sont atomiques et ajoutent une ligne à `audit_log`. Une correction d'une
écriture déjà postée conserve l'original et crée une extourne et une nouvelle
écriture postée. Les intégrations internes peuvent appeler
`AppState::notify_pending_hitl` après la création d'une tâche pour émettre un
événement broadcast ; `GET /hitl/count` fournit aussi un point de comptage pour
le polling.
