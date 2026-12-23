# Scénario pilote Togo — données fictives (#114)

Scénario reproductible, environnement de test isolé, **données 100 %
fictives**. Aucune donnée réelle, aucun brouillon de TVA, aucune
activation fiscale, aucun déploiement. Les règles et les
workflows ne sont pas modifiés. La suite #114
(rapprochement 1:1) branche le moteur pur existant
`core_accounting::reconcile` à l'import du relevé : suggestion
générée par le produit, confirmation humaine toujours requise.

## Rejouer

```bash
cargo test -p api-server pilot_togo_supplier_invoice_end_to_end -- --nocapture
```

Navigateur réel (#114, suite) — Chromium réel, interface réelle
(Vite dev), vrai routeur api-server local (migrations réelles,
SQLite temporaire), OCR/IA simulés aux frontières providers :

```bash
cd frontend
npx playwright install chromium   # une fois
npm run test:browser
```

Le test (`frontend/tests/pilot-togo-browser.spec.ts`) démarre
lui-même le serveur local (harnais Rust test-only
`pilot_togo_browser_server`, ignoré par défaut) et Vite, importe
facture et relevé depuis l'interface, clique « Approuver » puis
« Rapprocher », et rejoue import + confirmation sans doublon.
Hors `npm test` et hors workflows CI (inchangés) : rejeu manuel.

Environnement : SQLite en mémoire, stockage documentaire temporaire,
providers Jev/Gemini mockés (réponses = fixtures de ce dossier),
tenant Togo de la fixture de test. Aucun appel réseau, aucune clé.

## Données fictives

| Fichier | Contenu |
|---|---|
| `invoice.pdf.txt` | Facture fournisseur fictive `FACT-FICTIVE-TG-114-001`, 2026-01-05, HT 100 000 XOF, TVA 18 % 18 000 XOF, TTC 118 000 XOF |
| `invoice-extraction.json` | Extraction v1 mockée de cette facture, confiance 9999 |
| `statement.pdf.txt` | Relevé bancaire fictif, solde initial 200 000 XOF |
| `statement-extraction.json` | Extraction v1 mockée : une ligne -118 000 XOF le 2026-01-07, solde 82 000 XOF |
| `payment-entry.json` | Écriture de paiement fictive comptabilisée : 401 débit / 521 crédit 118 000 XOF le 2026-01-07 (mouvement -118 000) |

Une seconde facture fictive (`FACT-FICTIVE-TG-114-002`, dérivée en
test) sert au parcours de rejet.

## Étapes rejouées et preuves liées

Chaque étape est assertée dans le test, identifiants reliés de bout
en bout (document → extraction → proposition → tâche HITL → écriture
→ ligne de relevé) :

1. **Import + extraction + proposition** : `POST /documents` →
   document `PENDING_HITL`, proposition `PROPOSED` équilibrée
   (604 débit 100 000, 4452 débit 18 000 `TG_VAT_STANDARD`,
   401 crédit 118 000), confiance 9999.
2. **100 % HITL** : à confiance 9999, zéro écriture `POSTED` avant
   validation humaine ; motif `HUMAN_VALIDATION_REQUIRED`.
3. **Provenance pack** : extraction et proposition portent le même
   pack courant `tg-2026-v1`, version `1.0.0`, empreinte
   `sha256:83146f1294351cff1fe71864817a523a6c88c2d49a4aa1fcdaa482e95c45ad4c`
   (pack brouillon, non activé ; le pack v2 de #111 n'est pas utilisé).
4. **Revue à l'écran** : détail HITL (`GET /hitl/{task_id}`) —
   écriture, motif, proposition et totaux tels que l'écran de
   validation les consomme, rejouée dans l'interface rendue par
   `frontend/tests/pilot-togo-rendered.test.tsx` (composant réel
   `HitlDetail` monté en jsdom, facture en attente affichée, clic
   sur « Approuver », même écriture `POSTED`, audit rendu) et au
   niveau chargeurs/actions par
   `frontend/tests/pilot-togo-review.test.ts`, backend fictif à
   état dans les deux cas. Preuve de la validation humaine avant
   comptabilisation : `evidence-human-validation.md`.
5. **Reprise + second import** : `POST /documents/{id}/resume` rend
   les mêmes identifiants ; ré-upload des mêmes octets → 409.
   Compteurs inchangés : 1 extraction, 1 écriture, 1 tâche, 1 marqueur.
6. **Comptabilisation** : approbation humaine → `POSTED`, audit
   `SEND_TO_HITL` puis `APPROVE` sur la même tâche.
7. **Paiement + relevé + rapprochement 1:1** : écriture de
   paiement fictive comptabilisée (`payment-entry.json`, mouvement
   de trésorerie -118 000 sur 521), import du relevé (1 ligne
   -118 000 XOF) → suggestion **générée par le produit** à l'import
   (ligne `SUGGESTED`, candidate = écriture de paiement, règle
   `AMOUNT_DATE`, score 9000, sans injection ni secours), relance
   d'ingestion et second import sans doublon, confirmation humaine
   → `MATCHED`, montant importé intact, audit `MATCH` unique,
   double confirmation refusée sans second audit. Le montant TTC
   de la facture ne suffit pas : sans mouvement de trésorerie
   exact, aucune suggestion (cas négatifs testés : aucun candidat,
   deux candidats à égalité, candidat non comptabilisé, autre
   tenant, signe opposé, deux lignes correspondant à la même
   écriture — aucune proposition, quel que soit l'ordre du
   fichier). Une écriture n'est proposée qu'à une seule ligne :
   réservation active en base (migration 0018), libérée si la
   ligne est ignorée ; la confirmation revalide la suggestion
   (paiement extourné depuis ou déjà rapproché ailleurs → refus
   sans audit `MATCH`).
8. **Rejet** : seconde facture fictive rejetée → `REJECTED`, zéro
   écriture `POSTED` pour ce document, audit `SEND_TO_HITL`/`REJECT`.

## Écarts constatés (non corrigés ici)

- **Suggestion de rapprochement : écart résolu par la suite #114** :
  au 2026-12-18, le produit ne générait pas de suggestion et le
  scénario l'injectait. La PR dédiée rapprochement 1:1 génère
  désormais la suggestion à l'import via le moteur pur existant,
  uniquement pour un candidat unique sans ambiguïté (écriture de
  paiement `POSTED`, même tenant, sens et montant exacts du
  mouvement de trésorerie, fenêtre de dates du tenant). Limites
  assumées : ni split ni frais, pas de règle `SAME_REFERENCE`
  (aucune référence d'écriture en base), et si un autre compte
  financier actif partage journal et compte de trésorerie, aucune
  suggestion n'est émise (les écritures ne portent pas de compte
  financier, le candidat serait ambigu entre comptes).
- **Navigateur réel contre le vrai routeur, pas le binaire de
  production** : le test Playwright ci-dessus prouve l'interface
  réelle contre le vrai routeur api-server local (handlers,
  migrations, SQLite temporaire), OCR/IA simulés aux frontières
  providers. Le binaire de production ne peut pas servir ce
  parcours en local sans changement produit : en mode legacy son
  entry stage est différé (aucune tâche HITL, donc aucun bouton
  « Approuver »), et en mode Vertex les endpoints Google et
  l'identité metadata sont codés en dur, non simulables. Blocage
  signalé, moteur non modifié ; le harnais test-only réutilise
  l'ingestion du scénario Rust. Le comptage des audits `MATCH`
  relit la base SQLite du test, aucun endpoint API ne les expose.
- **Gate pilote non satisfait par ce scénario** : cabinet et
  expert-comptable local nommés, sign-off écrit, dossier pilote réel
  avec consentement et règles TG validées localement restent hors
  périmètre ; #114 reste ouverte.

## Résultats

Voir le commentaire de résultats sur #114 (commande, compteurs de
tests, CI) joint à la PR qui introduit ce scénario.

PostgreSQL 17 jetable (#114, suite) — même dossier fictif sur une
base créée pour le test puis supprimée même en échec, vrai routeur
et migrations réelles, OCR/IA simulés uniquement ; isolation d'un
second tenant fictif incluse. Le test SQLite ci-dessus reste
inchangé :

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
