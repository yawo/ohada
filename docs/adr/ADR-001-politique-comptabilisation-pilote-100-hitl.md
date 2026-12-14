# ADR 001 — Politique de comptabilisation au pilote : 100 % HITL et audit des voies d'auto-post

- **Statut :** proposition (à relire par le product owner — critère d'acceptation de l'issue #105). Cet ADR reste une proposition tant qu'il n'est pas approuvé ; il n'autorise aucune comptabilisation automatique.
- **Date :** 2026-12-14
- **Références :** issue #105 ; plan d'architecture rev. 2 (`xfactur-architecture-next-steps-revised.md`, PR #104) ; PR #100 (issue #92, envoi des propositions d'achat en validation humaine) ; PR #102 (issue #93, écran de validation)
- **Portée :** documentaire. Aucune règle métier, migration, route API ni comportement de production n'est modifié (gate de rollout de l'issue #105). Seul ajout code : un test de la voie 8, rendue `#[cfg(test)]` (accessible uniquement en test, absente du binaire de production).

## Contexte

La revue d'architecture a relevé une contradiction : l'ancien plan exigeait à la fois de l'auto-post (phase 4, DoD pilote) et 100 % de validation humaine (§7.3). La révision 2 a tranché ; cet ADR fixe la décision et recense, dans le code tel qu'il est sur `main` (`dfa3114`), **toutes les voies qui peuvent aboutir à un `POSTED`**, pas seulement le flux IA.

## Décision

### 1. Pilote : 100 % HITL pour les propositions d'achat IA

Aucun achat proposé par l'IA n'est comptabilisé automatiquement pendant le premier pilote, quelle que soit la confiance. Toute proposition d'achat IA valide part en validation humaine obligatoire (`PENDING_HITL` + exactement une tâche HITL, raison `HUMAN_VALIDATION_REQUIRED`) ; seule une approbation ou une correction humaine la comptabilise (`POSTED`), un rejet la clôt sans comptabilisation (`REJECTED`).

État du code : conforme pour le flux Vertex (voir inventaire, voie 1). Une voie d'auto-post subsiste hors flux IA (voie 3) : elle est recensée ci-dessous et ne doit pas être utilisée pour comptabiliser une proposition d'achat IA pendant le pilote.

### 2. Marche vers toute automatisation future

L'auto-post est une capacité post-pilote, opt-in, jamais un défaut. Avant toute activation, dans cet ordre :

1. **Shadow mode** sur données pilote consenties : l'évaluateur de politique enregistre ce qu'il *aurait* auto-posté, sans rien comptabiliser ; divergence relue avec le cabinet.
2. **Accord explicite** du responsable produit, du cabinet et de l'expert-comptable local, consigné. Les trois accords sont requis avant toute future comptabilisation automatique ; aucun ne peut être présumé.
3. **Allowlist opt-in** par tenant et par type de document ; défauts plus stricts (ou désactivés) pour tout nouveau tenant et tout nouveau country pack.
4. **Métrique publiée** (taux d'auto-post, taux de correction après auto-post) et **kill switch** permettant de revenir à 100 % HITL immédiatement.

Aucun seuil (confiance, montant) ne peut passer outre une restriction légale, une donnée comptable invalide, un doublon non résolu ou une politique bloquante. Un cabinet peut durcir la politique, jamais relâcher un invariant légal ou de domaine.

État du code : rien de tout cela n'existe encore (ni shadow mode, ni allowlist, ni métrique, ni kill switch). C'est attendu : ce sont les gates de la phase 4, pas du pilote.

### 3. Sémantique `BLOCKED`

Une proposition dont l'évaluation retourne `BLOCKED` :

- peut être **visible en file de revue pour tri** ;
- n'est **jamais approuvable** : aucun humain ne peut la valider en l'état ;
- ne réentre dans le flux normal qu'après **correction du blocage dur à la source** (donnée, règle ou pièce) **et rejeu de l'évaluation**.

`BLOCKED` n'est pas une exception HITL comme les autres : router un blocage dur vers une approbation humaine est explicitement exclu.

État du code : **non implémenté**. Il n'existe ni statut ni résultat d'évaluation `BLOCKED` dans le code actuel. Le cas le plus proche est la proposition refusée (`build_entry_proposal` → refus motivé) : elle ne crée ni écriture ni tâche HITL et n'est visible que dans le détail du document (`entry_proposal` refusé avec motifs), pas en file de revue. L'écart est assumé et documenté ici ; l'implémentation relève de la phase 4 (évaluateur de politique), pas de cet ADR.

## Inventaire des voies aboutissant à `POSTED`

Audit réalisé par lecture du code sur `main` `dfa3114`. « Auto-post » = passage à `POSTED` sans décision humaine sur cette écriture.

| # | Voie | Fichier / fonction | Conditions | Auto-post ? | Tests existants |
|---|------|--------------------|------------|-------------|-----------------|
| 1 | Proposition d'achat IA (Vertex) → HITL | `crates/api-server/src/suggestions.rs` `SuggestionStage::process` → `crates/api-server/src/ingestion.rs` `send_proposal_to_hitl` | `OHADA_AI_PROVIDER=vertex`, document `PURCHASE_INVOICE`, proposition valide. Écriture née `PENDING_HITL`, 1 tâche, raison `HUMAN_VALIDATION_REQUIRED`, quelle que soit la confiance ; proposition refusée → ni écriture ni tâche ; ventes non routées | Non — conforme pilote | `upload_proposal_lands_in_hitl_even_at_high_confidence`, `proposal_double_submission_creates_one_task_and_refusal_creates_none`, `proposal_hitl_on_real_sqlite_migrations` (`crates/api-server/src/lib.rs`) — l'envoi obligatoire en validation humaine est testé sur SQLite (migrations réelles) ; le smoke PostgreSQL (`crates/api-server/tests/pg_smoke.rs`) part d'une écriture déjà `PENDING_HITL` seedée et teste la suite (approbation, rejet, correction, extourne), pas l'envoi |
| 2 | Ingestion legacy (Jev/Gemini Developer API) | `crates/api-server/src/ingestion.rs` `DeferredEntryStage::process`, `Ingestion::from_env` | Mode par défaut ou `OHADA_AI_PROVIDER=legacy` : l'étape écriture est différée, aucune écriture créée (`IMPUTATION_UNAVAILABLE`) | Non (aucune écriture) | `derive_status_prefers_error_then_entry_then_extraction` (`ingestion.rs`) |
| 3 | Soumission directe d'un brouillon via l'API | `crates/api-server/src/lib.rs` `submit_journal_entry` (`POST /tenants/:tenant_id/journal-entries`, scope `hitl`) → `crates/core-accounting/src/posting.rs` `generate_entry` → `crates/core-accounting/src/model.rs` `route` | Journaux HA/VE/BQ/MM. `confidence_bp` **fourni par le client** ≥ seuil du tenant — **0,85 (8500 bp) est le seuil par défaut du tenant** (`DEFAULT_CONFIDENCE_THRESHOLD_BP`, colonne `hitl_confidence_threshold_bp` par défaut à 8500, réglable par tenant) et aucune raison bloquante (politiques `specs/hitl_policies.yaml`, montant, règle fiscale non vérifiée) → `Routing::AutoPost` → `POSTED` direct, sans tâche HITL. Confiance absente ou < seuil, ou raison bloquante → `PENDING_HITL` | **Oui — seule voie d'auto-post active** | `submit_balanced_sales_draft_posts_and_audits`, `submit_ci_exempt_supplier_posts_with_trace`, `submit_bank_and_mobile_money_statements_route_to_financial_journals`, `submit_ci_purchase_without_e_invoice_goes_to_hitl` (`lib.rs`) ; `confidence_threshold_is_strict`, `amount_threshold_is_strict_and_zero_disables_it`, `missing_confidence_is_always_sent_to_hitl`, `unverified_tax_rule_always_routes_to_hitl` (`posting.rs`) |
| 4 | Approbation HITL | `crates/api-server/src/lib.rs` `approve_task` (`POST /hitl/:task_id/approve`, scope `hitl`) | Tâche `OPEN`, écriture `PENDING_HITL`, même tenant → `POSTED`, audit `APPROVE` | Non (décision humaine) | `proposal_hitl_flow_approve_posts_via_existing_endpoints` (`lib.rs`) ; smoke PostgreSQL |
| 5 | Correction HITL d'une écriture en attente | `crates/api-server/src/lib.rs` `correct_task` (`POST /hitl/:task_id/correct`, scope `hitl`) | Tâche `OPEN`, écriture `PENDING_HITL`, lignes équilibrées validées → lignes remplacées, `POSTED`, audit `CORRECT` | Non (décision humaine) | `correction_posts_and_records_audit`, `proposal_hitl_correct_posts_balanced_lines_and_reject_posts_nothing` (`lib.rs`) |
| 6 | Correction d'une écriture déjà `POSTED` | `crates/api-server/src/lib.rs` `correct_task` → `create_posted_correction` | Tâche `APPROVED`/`CORRECTED`, écriture `POSTED` → extourne + écriture de remplacement, toutes deux nées `POSTED`, audit `CORRECT_POSTED_VIA_REVERSAL` ; originale jamais modifiée | Non (décision humaine, déterministe) | `posted_correction_creates_a_reversal_without_editing_original`, `proposal_extourne_and_correction_not_blocked_on_real_sqlite_migrations` (`lib.rs`) |
| 7 | Extourne directe | `crates/api-server/src/lib.rs` `reverse_entry` (`POST /entries/:id/reverse`, scope `hitl`) → `create_reversal` | Originale `POSTED` du même tenant, pas déjà extournée, pas une extourne → extourne née `POSTED` sans tâche HITL, audit `REVERSE` | Non (décision humaine, inversion exacte) | `reverse_posted_entry_creates_linked_posted_reversal_and_audits`, `reverse_entry_rejects_pending_cross_tenant_read_only_and_unknown` (`lib.rs`) |
| 8 | Persistance d'une génération d'écriture (test uniquement) | `crates/api-server/src/ingestion.rs` `persist_entry_generation` (`#[cfg(test)]`) | Aucun appelant en production ; fonction non compilée dans le binaire de production, accessible uniquement en test. En test, un `generate_entry` en `AutoPost` (confiance au seuil par défaut du tenant, 0,85) y persiste un `POSTED` direct, sans tâche HITL | Non en production — test uniquement | `persist_entry_generation_persists_posted_at_default_tenant_threshold` (`crates/api-server/src/lib.rs`), en plus des tests de `generate_entry` (voie 3) |
| 9 | Rapprochement banque / Mobile Money | `match_statement_line`, `allocate_statement_line`, `split_statement_line` (`crates/api-server/src/lib.rs`) | Ne créent aucune écriture : rapprochent des lignes importées avec des écritures déjà `POSTED` | Non (aucune écriture) | Tests de rapprochement et de split dans `lib.rs` (ex. `allocate_with_wave_fee_rejects_invalid_fees`) |

Hors périmètre : seeds de test, fixtures et migrations (insertions `POSTED` uniquement dans les tests et le smoke PostgreSQL).

### Lecture de l'inventaire

- **Le flux IA d'achat est conforme au pilote** (voie 1) : 100 % HITL, même à confiance maximale. L'envoi obligatoire en validation humaine est testé sur SQLite (migrations réelles) ; PostgreSQL teste la suite à partir d'une écriture déjà en attente (`PENDING_HITL` seedée : approbation, rejet, correction, extourne), pas l'envoi lui-même.
- **La voie 3 est l'écart à surveiller.** `POST /tenants/:tenant_id/journal-entries` auto-poste dès que le client déclare une confiance suffisante et qu'aucune politique bloquante ne s'applique — y compris sur le journal des achats (HA). Elle est authentifiée (scope `hitl`) et auditée (`JOURNAL_ENTRY_SUBMIT`), mais rien n'empêche techniquement un client de l'utiliser pour comptabiliser un achat proposé par l'IA sans revue humaine. Pendant le pilote, cette voie est réservée à la saisie humaine outillée ; son durcissement éventuel (ex. refuser `AutoPost` sur HA, ou ignorer la confiance déclarée par le client) est une décision produit séparée, hors de cet ADR documentaire.
- **La voie 8 est fermée en production** : `persist_entry_generation` sait persister un `POSTED` issu de `generate_entry` (prouvé par test), mais elle est `#[cfg(test)]` — accessible uniquement en test, absente du binaire de production, sans changement de comportement en production. Tout futur branchement d'un `EntryStage` de production devra router les propositions d'achat IA vers `send_proposal_to_hitl` (voie 1), jamais vers cette persistance directe, et repasser par les gates du §2.
- Les voies 4 à 7 sont des décisions humaines explicites, authentifiées et auditées ; les extournes et remplacements naissent `POSTED` parce qu'ils sont l'inversion ou la correction déterministe d'une écriture déjà validée, pas une nouvelle proposition.

## Conséquences

- `CLAUDE.md` §5.4, les commentaires de périmètre de `specs/hitl_policies.yaml` et le plan d'architecture sont alignés sur cette décision (même PR).
- Les seuils de confiance/montant de `specs/hitl_policies.yaml` ne décident que de l'éligibilité dans `generate_entry`/`route` (voie 3) ; 0,85 est le seuil de confiance par défaut du tenant, réglable par tenant. Ils ne s'appliquent pas aux propositions d'achat IA du pilote, toujours en HITL.
- Tout travail d'automatisation futur commence par le shadow mode et les gates du §2, dont l'accord explicite du responsable produit, du cabinet et de l'expert-comptable local ; aucun `AUTO_POST` pour une proposition IA avant. Cet ADR reste une proposition.
- L'implémentation de `BLOCKED` (visibilité en file, non-approuvabilité, rejeu) reste à faire en phase 4 ; d'ici là, une proposition refusée reste hors file, visible dans le détail du document.
