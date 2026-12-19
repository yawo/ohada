# Sauvegarde et restauration PostgreSQL — runbook (#108)

Périmètre : sauvegarde/restauration de la base PostgreSQL et répétition de
montée de version avec historique. Hors périmètre : smoke de déploiement
et workflows GitHub (suivis séparément sur #108, que cette PR ne ferme
pas).

Outil : `scripts/backup_restore.py` (Python stdlib, pilote `pg_dump`,
`pg_restore`, `psql`). Les URL de base sont lues depuis des variables
d'environnement et ne sont jamais affichées ni passées en argument
visible dans les logs de l'outil.

## Principes

- Un dump logique `pg_dump --format=custom` est la sauvegarde
  transportable de référence : restaurable dans une base vide d'une
  autre instance, vérifiable par comptages et sommes de contrôle.
- Les sauvegardes automatiques de l'hébergeur (snapshots/PITR côté
  Cloud SQL) restent le premier recours en production, mais elles ne
  prouvent rien tant qu'une restauration n'a pas été répétée : c'est
  l'objet de `rehearse`.
- La base et les fichiers documents sont deux sauvegardes distinctes.
  Restaurer la base sans le stockage `STORAGE_DIR` laisse des
  `source_documents.storage_uri` orphelins ; restaurer les fichiers
  sans la base laisse des objets sans métadonnées. Les deux doivent
  être datés et restaurés de façon cohérente (voir § Stockage GCS).
- Ne jamais restaurer par-dessus la production. Toute restauration se
  fait d'abord dans une base jetable, est vérifiée, puis seulement
  basculée par décision explicite.

## Sauvegarde

```bash
export DATABASE_URL='postgresql://…'   # posé hors chat, jamais commité
python3 scripts/backup_restore.py backup \
  --database-url-env DATABASE_URL \
  --out backups/ohada-$(date +%F-%H%M).dump
```

- Refuse d'écraser un dump existant.
- Écrit `ohada-….dump.sha256` à côté du dump (empreinte du fichier).
- Avant une montée de version qui crée des index uniques (ex. 0016),
  lancer aussi le contrôle doublons, lecture seule :

```bash
python3 scripts/backup_restore.py check-0016 \
  --database-url-env DATABASE_URL
# code de sortie 2 si un doublon bloquerait
# extractions(tenant_id, document_id) ou
# statement_lines(tenant_id, document_id, line_no)
```

## Restauration (base jetable d'abord)

```bash
export RESTORE_DATABASE_URL='postgresql://…/ohada_restore_test'
python3 scripts/backup_restore.py restore \
  --database-url-env RESTORE_DATABASE_URL \
  --in backups/ohada-….dump
python3 scripts/backup_restore.py verify \
  --database-url-env RESTORE_DATABASE_URL
```

- Vérifie l'empreinte SHA-256 du dump si le sidecar est présent.
- Refuse une base cible non vide (`--allow-non-empty` seulement en
  connaissance de cause, jamais en production sans décision explicite).
- `verify` imprime en JSON, par table : comptage, somme de contrôle
  MD5 des lignes ordonnées, détail par tenant pour les tables métier
  (comptage `by_tenant` et somme MD5 `by_tenant_md5` pour documents,
  écritures, lignes, tâches de revue, lignes de relevé : une égalité
  globale ne masque pas un déplacement de lignes entre tenants),
  totaux débit/crédit XOF des lignes au total et par tenant,
  orphelins cross-tenant (doivent
  valoir 0) et migrations appliquées. Comparer ce JSON à celui pris
  avant sauvegarde : ils doivent être identiques.

## Répétition complète (données fictives, base jetable)

```bash
export REHEARSE_ADMIN_URL='postgresql://postgres@/postgres?host=/tmp/pgsock&port=5432'
python3 scripts/backup_restore.py rehearse \
  --admin-url-env REHEARSE_ADMIN_URL
# --pg-bin-dir <dir> si pg_dump/psql ne sont pas dans PATH
```

Refuse toute base non locale sauf `--allow-remote-disposable`
explicite. La répétition crée trois bases jetables, les supprime à la
fin (sauf `--keep`), et enchaîne :

1. Migrations jusqu'à 0013, puis historique fictif : deux tenants
   (CI/TG), proposition initiale en HITL, écriture comptabilisée
   pré-0014, son extourne, son écriture de remplacement (même
   `extraction_id`), relevé bancaire fictif.
2. Contrôle doublons 0016 négatif : copie jetable, doublon
   d'extraction fictif inséré, `check-0016` doit le détecter.
   Contrôle propre sur la source : aucun doublon.
3. Montée 0014 → dernière migration (0017 à ce jour) : sommes de
   contrôle des tables métier
   inchangées, `proposal_hitl_entries` reprend les 3 propositions
   initiales (extourne et remplacement non bloqués).
4. `backup` puis `restore` dans une base vide : JSON `verify`
   strictement identique avant/après.
5. Sommes de contrôle par tenant (écritures, documents, tâches de
   revue) comparées avant migration, après migration et après
   restauration : identiques aux trois étapes.
6. Isolation tenant : 0 orphelin cross-tenant ; opération autorisée
   dans le même tenant (écriture tenant A sur document tenant A)
   réussie puis retirée ; écriture tenant A pointant sur un document
   tenant B refusée par la contrainte composite nommée
   `fk_entries_document_tenant` (la répétition exige ce nom dans
   l'erreur, pas un refus quelconque).

## Montée de version PostgreSQL avec historique

- Répéter d'abord sur jetable avec `rehearse` (historique fictif
  pré-0014 inclus). La version majeure cible se teste en pointant
  `--pg-bin-dir` et l'instance jetable sur cette version ; un dump
  logique se restaure d'une majeure à l'autre, les extensions
  (pgvector) doivent exister côté cible avant restauration.
- En production : dump + `check-0016` (ou contrôle équivalent de la
  migration visée) avant, restauration jetable + `verify` après,
  bascule seulement si les sommes correspondent.
- Les migrations applicatives tournent au démarrage du service : un
  échec de migration (ex. doublon legacy face à un index unique)
  empêche le démarrage. Le contrôle préalable n'est pas optionnel.

## Stockage GCS monté, multi-instance : garanties réelles

Le stockage documents est un bucket GCS monté comme système de
fichiers (`STORAGE_DIR`). Ce montage n'est pas un disque POSIX :

- **Pas de verrou POSIX** : `flock`/`fcntl` ne coordonnent pas les
  instances entre elles. Aucune exclusion mutuelle ne doit reposer
  sur le système de fichiers monté.
- **Pas de renommage atomique supposé** : ni le renommage de
  répertoire, ni une publication « écrire temporaire puis renommer »
  ne doivent être traités comme atomiques multi-instance. L'écriture
  d'un objet n'est visible des autres instances qu'une fois
  finalisée ; un lecteur concurrent peut voir l'absence ou l'ancien
  objet, jamais un contenu partiel garanti par l'application.
- **Écrivains concurrents sur le même objet** : le premier à
  finaliser gagne, les autres peuvent échouer ou écraser selon le
  chemin. L'application ne doit jamais avoir deux écrivains légitimes
  pour le même chemin avec des contenus différents.

Pourquoi le code actuel reste sûr sous ces garanties :

- Chemins **adressés par contenu** : `STORAGE_DIR/<tenant>/<sha256>`.
  Deux instances qui écrivent le même document écrivent les mêmes
  octets au même chemin ; le perdant d'une course ne corrompt rien.
- Fichier temporaire **unique par tentative** (suffixe UUID) avant
  renommage vers le chemin canonique : pas d'écrasement croisé de
  temporaires.
- L'arbitre d'unicité est la **base**, pas le fichier : contrainte
  `(tenant_id, sha256)` sur `source_documents`, revendication
  d'étape d'ingestion par `UPDATE` conditionnel (#107). Un fichier
  écrit sans ligne en base est un orphelin inerte ; une ligne sans
  fichier est détectable par rapprochement `storage_uri` ↔ objets.
- Sauvegarde fichiers : copier les objets du bucket (versioning ou
  copie datée), jamais un `tar` du montage en cours d'écriture.
  Restauration : objets d'abord, base ensuite, puis rapprochement
  des `storage_uri` avant réouverture du trafic.

## Preuves d'exécution — répétition du 2026-12-15

Environnement jetable local, données 100 % fictives, aucun accès
production. PostgreSQL **16.2** local (binaires jetables, pgvector
inclus) ; la production est en PostgreSQL 17 : la répétition prouve
la procédure, les migrations et les contrôles, pas la parité de
version majeure — à rejouer sur PG17 avant le premier cabinet pilote.

Résultat `rehearse` : **OK**, bases jetables supprimées après coup.

| Étape | Résultat |
|---|---|
| Seed fictif pré-0014 | 2 tenants, 4 documents, 3 extractions, 5 écritures, 14 lignes, 3 tâches HITL, 2 lignes de relevé |
| Totaux lignes | débit = crédit = 316 180 XOF |
| Doublon fictif (copie jetable) | détecté : `extractions(tenant-a, doc-a1) ×2` |
| Contrôle doublons source | 0 doublon |
| Montée 0014→0016 | sommes de contrôle inchangées, 3 propositions initiales reprises |
| Backup | dump custom 92 366 octets, SHA-256 vérifié à la restauration |
| Restore base vide | comptages + MD5 identiques, table par table |
| Isolation tenant | 0 orphelin, insertion cross-tenant refusée |

Sommes de contrôle (MD5, identiques avant montée / après montée /
après restauration) :

| Table | Lignes | MD5 |
|---|---|---|
| tenants | 2 | `d04eb43ef4949b35b03a9505485d0ea8` |
| source_documents | 4 | `c0577d717288ab75d0291ae64dcafaf8` |
| extractions | 3 | `c1673ef4209e19018db13550e7ca59fa` |
| journal_entries | 5 | `c5d5f3ecdfebc1202a87886b49c0c793` |
| journal_lines | 14 | `ae2f0048412135b4ab482daf8bfdc5af` |
| hitl_tasks | 3 | `1d7cb0591f72234b5ffcff91ec488466` |
| statement_lines | 2 | `f7697e8bffd61714b0651fe6d017d61a` |
| proposal_hitl_entries (après 0014) | 3 | `2cf728c6…` |

Détail par tenant après restauration : documents A=3/B=1, écritures
A=4/B=1, lignes A=12/B=2, tâches HITL A=2/B=1.

## Preuves d'exécution — répétition PG17 du 2026-12-18

Rejeu de la répétition du 2026-12-15 sur la majeure de production,
données 100 % fictives, aucun accès production, aucune base réelle :

- Instance jetable locale **PostgreSQL 17.11**, socket Unix local
  seul (aucune écoute réseau), **pgvector 0.8.7** (version de
  production) compilé contre ces binaires ; bases jetables créées
  puis supprimées par `rehearse`.
- Commande (URL sans secret, socket local) :

```bash
REHEARSE_ADMIN_URL='postgresql://postgres@/postgres?host=<socket>&port=<port>' \
python3 scripts/backup_restore.py --pg-bin-dir <bin-pg17> rehearse
```

- Résultat : **OK, deux exécutions**, preuves identiques hors noms
  des bases jetables et empreinte du dump.
- Historique pré-0014 rejoué : migrations jusqu'à 0013, écriture
  comptabilisée, son extourne et son remplacement (même
  `extraction_id`), proposition HITL, relevé fictif, 2 tenants.
- Contrôle pré-0016 : doublon d'extraction fictif détecté sur copie
  jetable (`extractions(tenant-a, doc-a1) ×2`), 0 doublon sur la
  source sans doublon.
- Montée 0014 → 0017 : sommes de contrôle des tables métier
  inchangées, 3 propositions initiales reprises dans
  `proposal_hitl_entries`.
- Backup : dump custom 93 598 octets, SHA-256 vérifié ; restore
  dans base vide : JSON `verify` strictement identique avant/après.
- Comptages et MD5 identiques à la répétition PG16.2 du 2026-12-15
  (table ci-dessus), `proposal_hitl_entries` 3 lignes
  `2cf728c68c9ba04f1b7e4f4144e1ca11`, `ingestion_steps` 0 ligne.
- Totaux débit = crédit par tenant : tenant-a 296 180 XOF,
  tenant-b 20 000 XOF (total 316 180 XOF).
- Isolation après restauration : 0 orphelin cross-tenant (5
  contrôles), insertion écriture tenant-a sur document tenant-b
  refusée.

### Complément du 2026-12-18 : sommes par tenant et isolation deux sens

Nouvel essai sur la même instance jetable PostgreSQL **17.11** /
pgvector **0.8.7**, données fictives, `rehearse` **OK deux fois**,
preuves identiques hors noms des bases jetables et empreinte du dump
(93 594 octets). Sommes MD5 par tenant, **identiques avant
migration, après migration (0014→0017) et après restauration** :

| Table | tenant-a | tenant-b |
|---|---|---|
| journal_entries | `7ae587217700eba26d24dd4618274b0d` | `cad18c3bfc07cba72114515e0c15566a` |
| source_documents | `0c20bff959b0a792332b3f157107ed43` | `a3f625015823f36ba8513c3d6929d205` |
| hitl_tasks | `96688c9005f95da77b3accd246a16d3a` | `66d05ba2c4491d1c4fef0503f57b93f7` |

Isolation après restauration, deux sens : écriture tenant-a sur
document tenant-a **acceptée** (insérée puis retirée, sommes
inchangées) ; écriture tenant-a sur document tenant-b **refusée par
`fk_entries_document_tenant`** ; 0 orphelin cross-tenant.

La parité de version majeure est donc prouvée pour la procédure
backup/restore/migrations. Restent hors de cette preuve, suivis
séparément sur #108 : smoke de déploiement Cloud Run concluant et
comportement GCS multi-instance en conditions réelles. Voir le
[protocole de vérification Cloud Run et GCS](cloud-run-smoke.md).

## Limites connues

- Répétition PG17.11 locale jetable : prouve procédure, migrations
  et contrôles sur la majeure de production, pas le comportement
  Cloud SQL managé (rôles, PITR, paramètres d'instance).
- Le dump logique ne couvre ni les rôles PostgreSQL ni les secrets
  (Secret Manager) ni les objets GCS : trois sauvegardes séparées,
  à dater de façon cohérente.
- Aucun RPO/RTO chiffré n'est promis ici : ils dépendent de la
  politique de sauvegarde de l'hébergeur, hors périmètre de cette PR.
