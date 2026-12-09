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
