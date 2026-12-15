# Baseline de régression CI/TG (#106)

Filet de sécurité avant les évolutions (packs pays, schéma v2,
ingestion durable) : le comportement CI/TG actuel ne doit pas bouger
sans diff expliqué.

## Contenu

- `ci.json` / `tg.json` — fixtures fictives par pays : tenant créé
  via l'API (comptes financiers banque + Mobile Money), 1 écriture
  comptabilisée (`POSTED`), 1 tâche HITL en attente, 1 document
  facture, 1 relevé (Mobile Money CI, banque TG). Aucune donnée
  réelle, aucune règle fiscale nouvelle : montants équilibrés,
  comptes imputables du catalogue.
- `snapshots/api-contract.json` — réponses API représentatives
  normalisées : création tenant, settings, statut document, HITL
  list/detail/approve/correct/reject, soumission et lecture
  d'écritures, lignes de relevé, allocations, suggestions et
  rapprochement. Jetons, UUID, suffixes d'exécution et horodatages
  générés sont remplacés par des marqueurs.
- `snapshots/openapi-contract.json` — sortie OpenAPI courante
  résumée (chemins, méthodes, schémas) + empreinte SHA-256 de la
  spec canonique servie par `GET /openapi.json`.

## Rejouer

```bash
cargo test -p api-server --test baseline_regression baseline_sqlite
# PostgreSQL (base dédiée/éphémère) :
TEST_DATABASE_URL=postgres://… cargo test -p api-server \
  --test baseline_regression -- --ignored baseline_postgres --test-threads=1
# Suite complète + archive des résultats :
scripts/baseline.sh            # ou : make baseline
```

SQLite et PostgreSQL doivent produire exactement les mêmes
snapshots. Un diff non expliqué fait échouer le test.

## Mettre à jour les snapshots

Uniquement pour un changement de contrat voulu et expliqué en PR :

```bash
UPDATE_BASELINE_SNAPSHOTS=1 cargo test -p api-server \
  --test baseline_regression baseline_sqlite
```

Relire le diff des snapshots comme du code : c'est le contrat.

## Limites connues

- Upload réel non rejoué ici (pas de pipeline d'ingestion dans ce
  test) : le statut document est couvert par `GET /documents/{id}` ;
  l'upload avec ingestion mockée reste couvert par les tests
  unitaires de `crates/api-server/src/lib.rs`.
- Le branchement CI de `scripts/baseline.sh` (job dédié, archive en
  artefact) se fait dans `.github/workflows/` — hors périmètre de
  cette PR, à poser via l'UI GitHub. En attendant, `cargo test
  --workspace` (déjà en CI) exécute la baseline SQLite, et le job
  `rust-postgres` peut ajouter la commande PostgreSQL ci-dessus.
