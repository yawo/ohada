# Scénario pilote Togo — données fictives (#114)

Scénario reproductible, environnement de test isolé, **données 100 %
fictives**. Aucune donnée réelle, aucun brouillon de TVA, aucune
activation fiscale, aucun déploiement. Le moteur, les règles et les
workflows ne sont pas modifiés : ce dossier et le test associé sont
les seuls ajouts (plus un paramétrage pays du mock de suggestion
existant, code de test uniquement).

## Rejouer

```bash
cargo test -p api-server pilot_togo_supplier_invoice_end_to_end -- --nocapture
```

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
7. **Relevé + rapprochement** : import du relevé (1 ligne
   -118 000 XOF `UNMATCHED`), rapprochement 1:1 → `MATCHED` vers
   l'écriture approuvée, montant importé intact, audit `MATCH`.
8. **Rejet** : seconde facture fictive rejetée → `REJECTED`, zéro
   écriture `POSTED` pour ce document, audit `SEND_TO_HITL`/`REJECT`.

## Écarts constatés (non corrigés ici)

- **Suggestion de rapprochement injectée, non générée** : au
  2026-12-18, le produit ne génère pas de suggestion pour la ligne
  de relevé pourtant exactement égale à l'écriture `POSTED` ; la
  suggestion utilisée par le scénario est injectée par le test, ce
  n'est pas un résultat du produit. Constat gardé dans ce compte
  rendu ; le test n'impose pas l'absence de suggestion et utilisera
  celle du moteur si elle apparaît. Tant que la génération
  n'existe pas, la chaîne automatique relevé → suggestion →
  rapprochement n'est pas prouvée.
- **Revue rendue en jsdom, pas en navigateur réel** : le composant
  `HitlDetail` est rendu et cliqué en jsdom (Testing Library)
  contre un backend fictif à état ; pas de capture navigateur ni
  d'appel au vrai api-server depuis l'interface. Le parcours moteur
  réel est prouvé côté Rust.
- **Gate pilote non satisfait par ce scénario** : cabinet et
  expert-comptable local nommés, sign-off écrit, dossier pilote réel
  avec consentement et règles TG validées localement restent hors
  périmètre ; #114 reste ouverte.

## Résultats

Voir le commentaire de résultats sur #114 (commande, compteurs de
tests, CI) joint à la PR qui introduit ce scénario.
