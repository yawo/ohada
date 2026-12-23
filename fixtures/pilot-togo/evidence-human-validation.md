# Preuve — validation humaine avant comptabilisation (#114)

Dossier 100 % fictif : facture fournisseur togolaise
`FACT-FICTIVE-TG-114-001` (2026-01-05, HT 100 000 XOF, TVA 18 %
18 000 XOF, TTC 118 000 XOF), pack `tg-2026-v1` version `1.0.0`,
empreinte `sha256:83146f1294351cff1fe71864817a523a6c88c2d49a4aa1fcdaa482e95c45ad4c`
(brouillon, non activé). Confiance IA 9999.

## Niveau de rejeu interface

Interface **rendue** : `frontend/tests/pilot-togo-rendered.test.tsx`
monte le composant réel `HitlDetail` en jsdom (Vitest + Testing
Library, devDependencies de test uniquement), affiche la facture en
attente, clique le bouton « Approuver », puis vérifie dans le DOM
que la même écriture est comptabilisée et que l'audit rendu
enregistre la décision. Le backend servi par `fetch` mocké est
fictif à état (mêmes formes que l'API) : ce n'est ni un navigateur
réel ni le vrai api-server. Le niveau chargeurs/actions reste
couvert par `frontend/tests/pilot-togo-review.test.ts`, et le
parcours moteur réel (import → extraction → proposition →
approbation → POSTED → rapprochement) par
`pilot_togo_supplier_invoice_end_to_end`
(`crates/api-server/src/lib.rs`).

Assertions rendues, avant clic : titre
`Facture fournisseur FACT-FICTIVE-TG-114-001`, `statut PENDING_HITL`,
motif `HUMAN_VALIDATION_REQUIRED`, fournisseur
`Fournisseur Fictif Pilote Togo`, montants `100 000 XOF` /
`118 000 XOF`, badge `IA · 99,99 %`, aucun texte `POSTED` ni
« Écriture comptabilisée », bouton « Approuver » actif. Après clic :
résumé « écriture entry-pilot-togo-114 → POSTED » (même identifiant),
`statut POSTED`, « Écriture comptabilisée », bouton disparu, audit
rendu `SEND_TO_HITL · system` avant `APPROVE · reviewer-fictif`
dans le DOM, un seul `POST /hitl/{task_id}/approve`.

Rejouer :

```bash
cargo test -p api-server pilot_togo_supplier_invoice_end_to_end -- --nocapture
cd frontend && npm test  # chargeurs/actions + interface rendue (vitest/jsdom)
```

## Trace ordonnée (assertée dans les deux tests)

| # | Étape interface / moteur | État observé |
|---|---|---|
| 1 | `GET /hitl` — file de revue | tâche du dossier fictif ouverte |
| 2 | `GET /hitl/{task_id}` — détail écran | écriture `PENDING_HITL`, confiance 9999, motif `HUMAN_VALIDATION_REQUIRED`, proposition équilibrée 604/4452/401, totaux 100 000 / 18 000 / 118 000, badge IA 9999 rang 1 — **zéro POSTED** |
| 3 | Action humaine `POST /hitl/{task_id}/approve` | validation humaine explicite |
| 4 | Réponse d'approbation | écriture `POSTED`, même `entry_id` |
| 5 | `GET /hitl/{task_id}/audit` | audit `SEND_TO_HITL` puis `APPROVE`, dans l'ordre |

La comptabilisation (`POSTED`) n'apparaît qu'après l'action humaine
d'approbation, malgré la confiance 9999. Le rejet de la seconde
facture fictive (`FACT-FICTIVE-TG-114-002`) laisse zéro écriture
`POSTED` (audit `SEND_TO_HITL`/`REJECT`).

## Rapprochement — suggestion générée, confirmation humaine

Historique : au 2026-12-18, la suggestion de rapprochement du
scénario était **injectée par le test**, le produit ne la générait
pas. La suite #114 (PR dédiée rapprochement 1:1) branche le moteur
pur existant à l'import du relevé : la suggestion est désormais
**générée par le produit**, sans injection ni solution de secours,
et vise l'écriture de paiement fictive comptabilisée
(`payment-entry.json`, mouvement -118 000 XOF sur 521), pas
l'écriture de facture du même montant TTC.

Trace assertée : import du relevé → ligne `SUGGESTED` (pas
`MATCHED`), une seule suggestion `AMOUNT_DATE` score 9000 vers
l'écriture de paiement, zéro audit `MATCH` avant confirmation ;
relance d'ingestion et second import → toujours une seule
suggestion ; confirmation humaine → `MATCHED`, montant importé
-118 000 intact, un seul audit `MATCH` ; double confirmation
refusée, aucun second audit.

Unicité écriture <-> ligne (reprise #114) : deux lignes du même
import correspondant à la même écriture ne reçoivent aucune
proposition, dans les deux ordres de fichier ; entre imports, la
réservation active `match_entry_claims` (migration 0018) bloque la
seconde proposition jusqu'à libération par ignore ; deux
confirmations simultanées sur PostgreSQL (test `pg_smoke` dédié,
exécuté en CI `rust-postgres`) ne produisent qu'un seul `MATCH` et
un seul audit, le perdant reçoit un 409 ; une suggestion dont le
paiement a été extourné depuis sa création est refusée à la
confirmation, sans audit, et une écriture de remplacement reste
proposable et confirmable.

Ordre de réservation (reprise #114) : les réservations sont prises
dans un ordre stable par identifiant d'écriture, pas dans l'ordre
des lignes du relevé, pour éviter l'interblocage entre deux
imports simultanés en ordre inverse. Deux tests PostgreSQL sur les
vrais chemins d'import (`POST /documents`, providers mockés,
relevés multilignes fictifs en ordre inverse, exécutés en CI
`rust-postgres`) le vérifient : import contre import — les deux
imports aboutissent, une seule suggestion active par écriture,
aucun `MATCH` ; import contre confirmation — les deux aboutissent,
jamais deux suggestions actives ni deux `MATCH` pour la même
écriture, au plus un audit `MATCH`, montants importés intacts.
Les deux relevés portent des références bancaires distinctes :
avec des `bank_ref` identiques sur le même compte, l'anti-doublon
d'import `idx_stmt_bank_ref` rejette le second relevé comme un
doublon de lignes, avant la génération des suggestions — la
course testée porte sur les réservations d'écriture.

Navigateur réel (#114, suite) : `frontend/tests/pilot-togo-browser.spec.ts`
(Playwright, Chromium réel) rejoue le dossier dans l'interface réelle
connectée au vrai routeur api-server local (migrations réelles, SQLite
temporaire, CORS origine exacte) ; seuls l'OCR et l'IA sont simulés, aux
frontières providers du harnais Rust test-only
`pilot_togo_browser_server`. Commande : `cd frontend && npm run
test:browser` (une fois : `npx playwright install chromium`). Résultat
local 2026-12-19 : 1 passed. Facture importée depuis l'interface,
aucune écriture comptabilisée avant le clic « Approuver » (seul le
paiement fictif semé est `POSTED`), puis même écriture `POSTED`, audit
`SEND_TO_HITL`/`APPROVE` rendu sur la même tâche. Relevé importé depuis
l'interface : suggestion générée par le produit vers le paiement
fictif de la #126, sans injection ; confirmation dans l'interface →
`MATCHED`, un seul audit `MATCH` (compté en base SQLite, aucun
endpoint API ne l'expose), montant importé -118000 inchangé. Rejeu
réimport + re-confirmation : le réimport reçoit précisément le refus
pour doublon (409, `duplicate document`, `document_id` du relevé
d'origine), compteurs écritures/rapprochements/audits inchangés,
aucun doublon. Ports éphémères et jeton nonce par exécution : les
réponses de démarrage viennent des processus lancés par le test
(silence vérifié avant lancement, jeton étranger refusé 401, module
Vite pointant sur l'origine API du run). Stockage des documents
dans le répertoire temporaire de la base, nettoyé avec elle. Limite honnête :
le binaire de production ne sert pas ce parcours en local (legacy :
entry stage différé, aucune tâche HITL ; Vertex : endpoints Google
codés en dur) — blocage signalé sans modifier le moteur, harnais
test-only sur le vrai routeur. Hors workflows CI, rejeu manuel.

PostgreSQL 17 jetable (#114, suite) : `pg_smoke_pilot_togo_postgres_end_to_end`
(`crates/api-server/tests/pg_smoke.rs`) rejoue le même dossier fictif
sur une base PostgreSQL 17 créée pour le test
(`ohada_pilot_togo_<suffixe>`) puis supprimée dans tous les cas,
échec ou panique inclus (scénario en tâche, nettoyage
inconditionnel après capture du résultat). Vrai routeur, migrations
réelles, seuls l'OCR et l'IA sont simulés (fixtures, frontières
providers, module `test_support` compilé uniquement en test).
Assertions : 0 écriture de facture `POSTED` avant approbation ;
après approbation humaine, 1 écriture équilibrée (débit = crédit =
118 000) et audit `SEND_TO_HITL`/`APPROVE` lié à la même tâche ;
suggestion 1:1 produite par l'application vers le paiement fictif,
confirmation humaine, 1 seul audit `MATCH`, montant importé
-118 000 inchangé ; réimports facture et relevé refusés en doublon
exact (409, `duplicate document`, `document_id` d'origine),
compteurs inchangés ; isolation d'un second tenant fictif
(document et tâche invisibles en 404, approbation et confirmation
de rapprochement refusées sans effet). Le test SQLite reste
inchangé. Rejeu :

```bash
export OHADA_PG_PASSWORD="$(openssl rand -hex 16)"
OHADA_PG_CONTAINER=""
cleanup() {
  if [ -n "$OHADA_PG_CONTAINER" ]; then
    docker rm -f "$OHADA_PG_CONTAINER" >/dev/null 2>&1 || true
  fi
}
trap cleanup EXIT INT TERM
OHADA_PG_CONTAINER="$(docker run --rm -d \
  -e POSTGRES_PASSWORD="$OHADA_PG_PASSWORD" \
  -p 127.0.0.1::5432 pgvector/pgvector:pg17)" || exit 1
OHADA_PG_PORT="$(docker port "$OHADA_PG_CONTAINER" 5432/tcp \
  | sed 's/.*://')" || exit 1
ready=0
for _ in $(seq 1 60); do
  if docker exec "$OHADA_PG_CONTAINER" pg_isready -h 127.0.0.1 -p 5432 -t 2 -U postgres \
      >/dev/null 2>&1; then ready=1; break; fi
  sleep 1
done
[ "$ready" = 1 ] || { echo "PostgreSQL pas prêt après 60 essais" >&2; exit 1; }
TEST_DATABASE_URL="postgres://postgres:${OHADA_PG_PASSWORD}@127.0.0.1:${OHADA_PG_PORT}/postgres" \
  cargo test -p api-server --test pg_smoke \
  pg_smoke_pilot_togo_postgres_end_to_end -- --ignored --nocapture
```

Accès local uniquement (`127.0.0.1`, port éphémère), mot de passe généré. Aucun nom fixe : seul l'identifiant du conteneur créé par ce rejeu est nettoyé par `trap`, même si le test échoue ; si `docker run` échoue, le rejeu abandonne sans rien supprimer, et l'attente de démarrage est bornée à 60 essais (sonde de 2 s max et pause de 1 s par essai, soit environ 3 min au pire). La sonde `pg_isready -h 127.0.0.1 -p 5432 -t 2` passe en TCP avec délai d'expiration : le serveur temporaire d'initialisation, qui n'écoute que sur socket Unix, ne peut pas la satisfaire avant le serveur définitif. Lancé explicitement sans `TEST_DATABASE_URL`, le test échoue avec un message clair au lieu de réussir sans tester PG17. Le stockage temporaire est nettoyé même en erreur ou panique, comme la base jetable.

`TEST_DATABASE_URL` pointe sur une base d'administration (droit
`CREATEDB`) ; en CI, le job `rust-postgres` existant
(pgvector/pg17) l'exécute via `--ignored pg_smoke`, workflows
inchangés. Aucun Cloud SQL, aucune donnée réelle.
Résultat local 2026-12-22 : PostgreSQL 17.5 jetable local
(pgvector installé), test 1 passed ; suite `pg_smoke` complète
7 passed ; base jetable supprimée après succès comme après les
échecs intermédiaires de mise au point (seules les bases par
défaut subsistaient).
Résultat rejeu du bloc complet 2026-12-23 : bloc ci-dessus exécuté
tel quel dans un shell dédié, instance PostgreSQL 17.12 neuve
extraite de l'image `pgvector/pgvector:pg17` tirée pour l'occasion.
Limite honnête : la VM d'exécution bloque les runtimes conteneur
(podman installé et image tirée, mais overlay/fuse absent,
netavark incompatible, crun refusé sur keyctl, runc refusé sur
setns, rootless refusé sur uid_map) ; le bloc a donc tourné contre
un harnais embarqué émulant la surface CLI docker utilisée
(`run`/`port`/`exec`/`rm`/`ps`), avec serveur temporaire
d'initialisation sur socket Unix seul avant le serveur définitif
TCP, comme l'entrypoint de l'image. Sonde TCP passée, migrations
0001 à 0018 appliquées, test pilote 1 passed (1,16 s), sortie du
bloc 0, aucun conteneur/instance restant après le `trap`. Sur un
hôte Docker standard, le même bloc s'exécute sans harnais.
