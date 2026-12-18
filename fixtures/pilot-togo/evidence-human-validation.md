# Preuve — validation humaine avant comptabilisation (#114)

Dossier 100 % fictif : facture fournisseur togolaise
`FACT-FICTIVE-TG-114-001` (2026-01-05, HT 100 000 XOF, TVA 18 %
18 000 XOF, TTC 118 000 XOF), pack `tg-2026-v1` version `1.0.0`,
empreinte `sha256:83146f1294351cff1fe71864817a523a6c88c2d49a4aa1fcdaa482e95c45ad4c`
(brouillon, non activé). Confiance IA 9999.

## Niveau de rejeu interface

Le frontend n'a pas de jsdom : les composants React ne sont pas
rendus en test. La revue est rejouée au niveau des chargeurs et
actions réels de l'écran de validation facture
(`frontend/src/features/invoices/hitl.ts`, ceux que `HitlDetail`
consomme) contre un backend fictif à état, dans
`frontend/tests/pilot-togo-review.test.ts`. Le parcours moteur réel
(import → extraction → proposition → approbation → POSTED →
rapprochement) est rejoué dans
`pilot_togo_supplier_invoice_end_to_end`
(`crates/api-server/src/lib.rs`).

Rejouer :

```bash
cargo test -p api-server pilot_togo_supplier_invoice_end_to_end -- --nocapture
cd frontend && npm test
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

## Rapprochement — constat

La suggestion de rapprochement utilisée dans le scénario a été
**injectée par le test** : au 2026-12-18, le produit ne l'a pas
générée pour la ligne de relevé fictive (-118 000 XOF) pourtant
exactement égale à l'écriture `POSTED`. Ce constat est gardé dans ce
compte rendu ; le test n'impose plus l'absence de suggestion — si le
moteur la génère un jour, le scénario l'utilisera telle quelle. Le
moteur n'est pas modifié dans cette PR.
