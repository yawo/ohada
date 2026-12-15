# Xfactur / OHADA — Architecture Evolution Plan

**Repository:** [`yawo/ohada`](https://github.com/yawo/ohada)  
**Reviewed branch:** `main`  
**Reviewed tree:** `0bd694c103d0477c937e1850e325a83b1986cb92`  
**Date:** 14 December 2026 (rev. 2; first version 13 December 2026, reviewed tree `eeaaf817f49158c9b13e5f4cf80b39f3c594dddf`)  
**Purpose:** Sequence the smallest safe architecture changes needed to deliver the product capabilities in the country-pack specification while preserving the existing accounting, API, database, and frontend behaviour.

> **Scope note.** I treated the attached *Xfactur Country Pack Spec v1.0* as specification 1 and the repository's `frontend/FRONTEND.md` plus the current `CLAUDE.md` / `specs/*` decisions as specification 2. `frontend/FRONTEND.md` is an adapted frontend/API contract, not a second country-pack definition. The Country Pack Spec v1.0 file is **not present in `main`**; its exact wording and priorities must be linked into the repository (or an approved successor) before the phases that depend on it are coded. If a different second file was intended, reconcile it before implementation. This plan is grounded in the repository snapshot above and the country-pack spec; it is not a claim that the current CI pipeline was executed during this review.

> **Revision 2 changes (14 December 2026).** Rebased on `main` at `0bd694c` after the merge of PR [#100](https://github.com/yawo/ohada/pull/100) (valid AI purchase proposals go to mandatory human review regardless of confidence, persisted atomically with their HITL task; migration [`0014_proposal_hitl_uniqueness.sql`](https://github.com/yawo/ohada/blob/main/migrations/0014_proposal_hitl_uniqueness.sql) deduplicates by tenant/extraction without blocking reversals or replacement entries), PR [#102](https://github.com/yawo/ohada/pull/102) (invoice review/validation screen, issue #93), and PR [#103](https://github.com/yawo/ohada/pull/103) (frontend `dist/` served by the API service, SPA fallback, same-origin API default, Docker packaging). Resolved the internal contradiction between automatic posting (old Phase 4 / pilot DoD) and 100% HITL (§7.3): **the first pilot runs 100% HITL for AI purchase proposals**; guarded automatic posting becomes an explicit, opt-in, post-pilot capability gated by an ADR, shadow mode, and accountant sign-off. Corrected the SYSCOHADA VAT regularization accounts (**4441** TVA due / **4449** credit to carry forward, not 4455/4456) pending local accountant validation. Moved operational readiness (durable ingestion resume, backup/restore and PostgreSQL migration rehearsal, storage semantics, monitoring) from the old Phase 9 to Phase 0 / pilot gate. Made the country sequence a rollout choice rather than a dependency waterfall: one Togo vertical slice first, Senegal draft work allowed in parallel behind a flag, no SN production enablement until reviewed. Corrected the ingestion description (the upload request currently awaits OCR/extraction after persisting `RECEIVED`; there is no separate in-memory Tokio queue to preserve).

---

## 1. Executive assessment

The repository is materially further along than a greenfield implementation. It already has a sound accounting kernel and a useful vertical slice:

- Rust workspace split into `core-accounting`, `ai-pipeline`, and `api-server`.
- XOF integer money (`Xof(i64)`), confidence in basis points, balanced-entry construction, account-catalog validation, posting guards, reversal support, and tenant-scoped persistence.
- SQLite/PostgreSQL migration strategy, tenant isolation, journal and financial-account routing, document ingestion, OCR extraction, extraction schemas, and document deduplication.
- HITL task creation/resolution, correction and rejection flows, audit retrieval, tenant settings, document-file retrieval, and a working React frontend.
- **Shipped since the first revision:** valid Vertex purchase proposals are routed to mandatory human review regardless of confidence, with the initial proposal and its HITL task persisted atomically (#100, #92); an invoice review/validation screen with extraction values, top-5 account suggestions, balanced proposed entry, and a correction form that blocks unbalanced submissions (#102, #93); the frontend packaged into the API image and served same-origin with SPA fallback and correct asset caching (#103).
- Bank and Mobile Money statement ingestion, statement-line allocation, matching suggestions, manual allocation, fee splitting, and reconciliation UI.
- Tax-rule YAML, HITL policy YAML, SYSCOHADA account catalog, journal codes, golden extraction fixtures, and backend/frontend tests (181 Rust tests and 59 frontend tests green at the #103 merge).

The main gap is not a missing framework. It is the distance between the existing invoice/document workflow and a **versioned, data-driven accounting product** that can safely operate across Togo, Senegal, and Côte d'Ivoire.

The key policy decision is how to balance automation with accounting control. The repository describes guarded automatic `POSTED` paths, and **some non-AI entry routes do post automatically today**; the purchase-proposal flow merged in #100 now routes every valid AI proposal to mandatory human review. This plan fixes the product policy for the first pilot and defers the rest explicitly:

- **Pilot policy: 100% HITL for AI-originated purchase proposals.** No AI proposal posts automatically during the first pilot, whatever the confidence. This matches the Country Pack v1 wording that appears to require human validation before posting, and it matches §7.3.
- **Automatic posting is a later, opt-in capability**, not a default to preserve. Before any automation: (1) an ADR approved by the product owner and a qualified local accountant; (2) an audit of every code path that can produce an automatic `POSTED` today, so the ADR covers reality and not only the AI flow; (3) a shadow mode run on consented pilot data, where the policy evaluator records what it *would* have auto-posted without posting; (4) an explicit opt-in allowlist by tenant and document type; (5) a published metric and a kill switch.
- Thresholds from `hitl_policies.yaml` must never override statutory restrictions, invalid accounting data, unresolved duplicates, or other hard-stop policies. Recorded in [ADR 001](docs/adr/ADR-001-politique-comptabilisation-pilote-100-hitl.md) (issue #105), which inventories every code path that can reach `POSTED` today.

### 1.1 Target state

Build toward this separation:

```text
                    ┌──────────────────────────────┐
                    │       React application      │
                    │ acquisition · review · VAT   │
                    │ reconciliation · closing     │
                    └──────────────┬───────────────┘
                                   │ API (same origin since #103)
                    ┌──────────────▼───────────────┐
                    │       api-server             │
                    │ auth · tenant scope · jobs   │
                    │ workflows · audit · exports  │
                    └──────────────┬───────────────┘
                                   │
          ┌────────────────────────▼────────────────────────┐
          │                  Application layer              │
          │ document workflow · proposal orchestration      │
          │ HITL · reconciliation · VAT periods · closing   │
          └───────────────┬───────────────────┬─────────────┘
                          │                   │
              ┌───────────▼────────┐  ┌───────▼─────────────┐
              │  core-accounting   │  │   country packs     │
              │ chart-agnostic     │  │ rules · mappings    │
              │ ledger · posting   │  │ calendars · schemas │
              │ tax calculations   │  │ effective versions  │
              └───────────┬────────┘  └─────────────────────┘
                          │
                    ┌─────▼──────┐
                    │ PostgreSQL │
                    │ / SQLite   │
                    └────────────┘
```

The core should know accounting concepts and enforce invariants. It should not contain `if country == CI` business logic. Country-specific rules should be loaded as immutable, versioned configuration and passed into pure domain services.

---

## 2. Current-state map

### 2.1 Existing building blocks to preserve

| Area | Existing implementation | Architectural decision |
|---|---|---|
| Accounting types | `crates/core-accounting/src/model.rs` | Preserve `Xof(i64)`, `AccountCode`, `BalancedEntry`, `ConfidenceBp`, and the current domain enums. Extend compatibly. |
| Ledger validation | `model.rs`, `posting.rs`, DB guards | Keep validation in the domain and database. Do not bypass it for AI or imports. |
| Tax rules | `tax.rs`, `specs/tax_rules_ci.yaml`, `specs/tax_rules_tg.yaml` | Evolve into a versioned country-pack loader. Avoid more compile-time country branching. The 6 TG and 7 CI YAML rules remain marked **unverified** and must route to HITL until a local accountant validates them (see `docs/fiscal-validation.md`). |
| Purchase proposals | `proposal.rs` | Reuse as the deterministic proposal builder; broaden it to sales, credit notes, and country-pack rule decisions in separate increments. |
| AI extraction | `ai-pipeline/src/lib.rs`, `prompts/extraction_system.md`, `specs/schemas/extraction.schema.json` | Preserve the structured-output boundary. Version schemas before adding fields. |
| AI account suggestions | `ai-pipeline/src/imputation.rs`, `api-server/src/suggestions.rs` | Keep model output as evidence/suggestions, never as ledger mutation. |
| Document ingestion | `api-server/src/ingestion.rs` | Preserve SHA-256 deduplication by tenant, tenant-scoped storage, MIME/size limits, and persisted pipeline errors. Note: the upload request currently **awaits OCR/extraction inline** after persisting `RECEIVED`; durable resume/retry is a Phase 0 deliverable (Phase 0 task 4). |
| HITL and proposal review | `posting.rs`, API HITL routes, `frontend/src/features/invoices/*`, #100, #102 | Preserve approval/correction/rejection and audit history. AI purchase proposals are 100% human-reviewed in the pilot; the policy-driven split between eligible auto-posts and human review is a post-pilot, ADR-gated capability (see §2.3 and Phase 4). |
| Frontend packaging | #103: API serves `dist/`, SPA fallback, same-origin default | Preserve: hashed `/assets/` immutable cache, `no-cache` for `index.html`, reserved API prefixes returning real 404 JSON. A stored non-empty API URL in Settings overrides same-origin; clearing it restores the default. |
| Reconciliation | `reconciliation.rs`, API statement-line routes, `frontend/src/features/reconciliation/*` | Extend matching and statement parsing; do not replace the current allocation model. |
| Tenant settings | `files_settings.rs`, settings UI | Add pack selection/version and new thresholds through additive fields/migrations. |
| Database | `migrations/`, `migrations/pg/`, `migrations/sqlite/` | Add forward-only migrations; retain SQLite/PostgreSQL parity and existing tenant composite keys. Migration 0014 (proposal/HITL uniqueness by tenant/extraction) is already applied; do not rewrite it. |
| API contract | `specs/openapi.json`, `api-server/src/lib.rs` | Treat OpenAPI as a generated/maintained contract; add endpoints without renaming existing routes. |

### 2.2 Important implementation gaps

| Capability in the country-pack specification | Current status observed | Gap |
|---|---|---|
| Three countries: TG, SN, CI | Domain `CountryCode` and tenant creation support CI/TG; tax YAML exists for CI/TG | Senegal is not a supported tenant country yet. |
| Core + Country Pack + Cabinet Pack | Country tax YAML and tenant settings exist | No first-class pack identity/version, cabinet rule layer, precedence resolver, or immutable historical pack versions. |
| Acquisition and extraction | Upload, triage, OCR, invoice and statement schemas exist | Spec-specific fields and document classes are incomplete; email/WhatsApp/API channels are represented but external connectors are not a complete production ingestion service. The pipeline is not resumable: an interrupted upload request can lose in-flight OCR/extraction work (retry is safe against duplicates via tenant/hash dedupe, but there is no durable stage resume). |
| Country-specific extraction | CI/TG prompts and fixtures exist | Country-pack rules are not yet a unified versioned input to extraction. Senegal schema/rules are missing. |
| Purchase classification | Deterministic purchase proposal path exists; AI proposal → mandatory HITL since #100 | Country examples, tax-account routing, penalties, credit notes, supplier-specific rules, and complete split-line scenarios need systematic coverage. |
| Sales classification | Account model supports sales concepts | A comparable sales-invoice proposal and outbound invoice workflow are not established by the reviewed implementation. |
| VAT period calculation | Tax rule loading and line-level VAT calculation exist | No complete period register/return builder with the correct SYSCOHADA VAT accounts (4441/4449; see Phase 5), prior credit carry-forward, reconciliation, and filing checklist. |
| FNE/RNE | Country spec describes CI workflow | No complete DGI integration lifecycle, idempotency, pending queue, raw response retention, or FNE cost accounting. The CI DGI distinguishes FNE (API certification) from TERNE-issued RNE; scope them separately (see Phase 6 and [DGI FAQ](https://www.fne.dgi.gouv.ci/faq.php)). No provider contract or authorization is assumed. |
| Bank/Mobile Money | Statement ingestion, matching and allocation exist | Provider-specific parsing and golden dossiers need expansion; cash journal controls are not a complete workflow. |
| Normal vs SMT | No complete mode/threshold workflow observed | Entity accounting regime, jurisdiction-specific thresholds, two-year transition suggestion, and statements by regime are missing. |
| Financial statements | Ledger primitives exist | SYSCOHADA Bilan, SIG/Compte de résultat, TFT, and 35 Notes are not a complete generated product capability. |
| Audit pack / DSF | HITL audit records and supporting documents exist | No complete period-locked export bundle with statement outputs, evidence index, and filing-ready package. |
| Operational readiness | Manual Cloud Run deploy workflow exists; run [#9](https://github.com/yawo/ohada/actions/runs/49186427984) deployed `0bd694c` with its smoke step green (the workflow tolerates a 403 as an inconclusive health smoke, so job success alone does not prove end-to-end readiness) | No scripted backup/restore drill, no PostgreSQL upgrade rehearsal with historical entries, no verified multi-instance storage semantics (the deployment mounts GCS buckets; do not assume POSIX locking or local-disk equivalence — see [Cloud Run volume mounts](https://docs.cloud.google.com/run/docs/configuring/services/cloud-storage-volume-mounts)), no monitoring/alerting baseline. |
| Payroll | Explicitly out of v1 in the country spec | Keep out of the v1 critical path; model country-pack extension points only. |

### 2.3 Conflicts resolved by this revision

1. **Automatic-posting policy — resolved for the pilot.** Old text required auto-post in Phase 4 and the pilot DoD while §7.3 required 100% HITL. **Decision recorded here: the first pilot runs 100% HITL for AI-originated purchase proposals.** Guarded auto-posting for routine, low-risk cases remains the desired post-pilot behaviour and is gated by: product-owner and local-accountant sign-off recorded in an ADR; an audit of every existing path that can set `POSTED` automatically (not only the AI flow); shadow mode on consented pilot data; an opt-in allowlist by tenant and document type; a published metric and a kill switch. Never bypass any domain or database posting guard.
2. **`BLOCKED` semantics — clarified.** A proposal whose evaluation returns `BLOCKED` may be visible in the review queue for triage, but it must never be approvable: the hard stop must be remedied (data, rule, or evidence fixed at the source) and the evaluation rerun before the proposal can re-enter the normal flow. Old Phase 4 step 10 implied a hard stop could be routed to HITL like any exception; that reading is removed.
3. **Country scope — rollout choice, not waterfall.** The repository currently supports CI/TG while the country-pack specification's rollout starts with TG, then SN, then CI. Plan: one Togo vertical slice first (conditional on a pilot cabinet and a named local accountant); keep existing CI/TG behaviour under compatibility fixtures; Senegal draft work may proceed in parallel behind a disabled-by-default flag, but SN is not enabled for production tenants until its tax pack has local CPA validation. Full sales, FNE, SN implementation, cabinet overlays, and closing are **not** prerequisites for a useful TG pilot.
4. **HITL threshold semantics.** `hitl_policies.yaml` confidence/amount thresholds decide eligibility only inside the policy evaluator; during the pilot the evaluator returns `REQUIRES_HITL` for every AI purchase proposal. Thresholds must never override statutory restrictions, invalid accounting data, unresolved duplicates, or other hard-stop policies.

---

## 3. Architecture principles and non-negotiable invariants

1. **No big-bang rewrite.** Add vertical slices around existing modules and endpoints.
2. **Backward-compatible API.** Existing paths, request/response semantics, database columns, and frontend screens remain functional. New capabilities are additive or explicitly versioned.
3. **Forward-only migrations.** Never rewrite a migration already applied in an environment. Add a new numbered migration and its SQLite/PostgreSQL equivalent where engine-specific SQL is required.
4. **Country-neutral core.** Country selection is configuration supplied to domain services. The core must not infer country from account numbers, supplier names, or the AI.
5. **Immutable rule packs.** A pack is identified by country, finance-law year, semantic version, and content hash. Never edit a published pack in place.
6. **Audit every decision.** Persist the exact pack version, rule IDs, prompt/schema versions, model identifiers, extraction, proposal, reviewer, overrides, and final posting result.
7. **AI proposes; deterministic code validates.** The model may extract facts and rank permitted account candidates. It must not choose arbitrary ledger accounts, tax rates, filing rules, or posting status.
8. **Policy-gated posting.** A proposal is not a journal entry until it passes deterministic validation and the posting policy. During the pilot the policy routes every AI proposal to human review; post-pilot, eligible low-risk proposals may post automatically only under the ADR-gated capability of §2.3. Only the trusted application workflow may invoke posting. A `BLOCKED` evaluation is never approvable: remedy the hard stop and rerun the evaluation.
9. **XOF exactness.** Amounts stay integer FCFA (`i64`/`BIGINT`), with checked arithmetic and documented rounding. Do not introduce floating-point amounts. The 5 XOF tolerance is an **OCR/extraction cross-check** on printed totals (`HT + TVA = TTC`); it is never a tolerated ledger imbalance and never a generic return drift: every posted entry remains exactly balanced.
10. **Tenant isolation at every layer.** Preserve composite tenant foreign keys and enforce tenant identity from the authenticated principal, not a client-supplied tenant ID.
11. **Country-law uncertainty is explicit.** Unverified tax rules must block automatic tax treatment and surface a human review reason. Never turn a `VERIFY` note into a guessed production rule. The 6 TG and 7 CI rules currently in YAML stay `unverified` until a local accountant signs off.
12. **No silent data reinterpretation.** Existing records retain their original country, tax rule, schema, and accounting meaning after new packs are introduced.

---

## 4. Recommended implementation sequence

The sequence below is dependency-driven at the phase level, but the country rollout is a product choice (§2.3): complete each gate before starting the work that depends on it, and do not treat Senegal, FNE, or closing as blockers for the Togo pilot.

### Phase 0 — Baseline, safety net, operational readiness, and specification reconciliation

**Goal:** establish a reproducible baseline, make the pipeline safe to interrupt, and prove the deployment can be restored — before any new capability work.

**Tasks**

1. Create a protected implementation branch from the reviewed `main` commit (`0bd694c`).
2. Run and record:
   - `cargo fmt --all -- --check`
   - `cargo clippy --workspace --all-targets -- -D warnings`
   - `cargo test --workspace` (181 tests green at the #103 merge)
   - `cd frontend && npm ci && npm test && npm run typecheck && npm run build` (59 tests green)
   - `make check-migrations`
3. Record current OpenAPI output and representative API responses for tenant creation, settings, document upload/status, HITL list/detail/approve/correct/reject, journal entries, statement lines, allocations, and reconciliation.
4. **Durable ingestion resume/retry.** The upload request currently awaits OCR/extraction inline after persisting `RECEIVED` and deduplicates by tenant/hash. Make each pipeline stage a persisted, idempotent transition so that a retry, a duplicate upload, or a process restart never produces duplicate extractions, proposals, or ledger entries, and an interrupted document can resume without re-upload. Audit every transition. This must land before scaling usage or adding acquisition channels (email/WhatsApp/API connectors enqueue the same normalized ingestion command; they implement no separate accounting logic).
5. **Backup/restore and migration rehearsal.** Script a backup/restore drill and run it; rehearse a PostgreSQL upgrade with historical entries (including pre-0014 data, reversals, and replacement entries) and verify tenant isolation end to end after restore. The existing CI PostgreSQL 17 smoke test is not a substitute. Verify multi-instance behaviour against the GCS-mounted storage actually used by the deployment (no POSIX locking or local-disk equivalence assumptions). Make the deploy smoke conclusive: today the workflow tolerates a 403 as inconclusive, so a green job does not prove readiness.
6. Create integration fixtures for an existing CI tenant and TG tenant. Include one posted entry, one pending HITL task, one invoice document, and one bank/mobile-money statement.
7. Write an explicit decision record (ADR) for:
   - 100% HITL for AI purchase proposals during the pilot, with the shadow-mode-first path for any later automation (§2.3);
   - the audit of every existing code path that can set `POSTED` automatically;
   - country rollout: Togo first, Senegal draft in parallel, no SN production enablement until reviewed;
   - canonical account catalog and local-accountant sign-off workflow;
   - tax-rule verification workflow (source, effective dates, reviewer, validation date);
   - whether the Country Pack spec or a later approved revision supersedes conflicting repository instructions — the spec file itself must be linked into the repo first.
8. Mark the existing `frontend/FRONTEND.md` as an architectural history/specification where it is stale. Update its "backend reality" section to the current implementation rather than following outdated statements such as "no upload endpoint" or "no frontend code yet".

**Do not change:** domain behaviour, migrations, API routes, frontend navigation, or tax outcomes.

**Exit gate:** all existing checks pass; the baseline is stored in CI or release notes; interruption/retry/duplicate tests prove no duplicate ledger effects; a restore drill has been executed and its evidence recorded; the ADR is merged.

### Phase 1 — Introduce a versioned Country Pack boundary

**Goal:** make the current CI/TG YAML rules the first implementations of a generic pack contract, without changing their current results.

**Suggested new module/files**

```text
crates/core-accounting/src/country_pack/
  mod.rs
  manifest.rs
  loader.rs
  resolver.rs
  validation.rs

country-packs/
  tg/tg-2026-v1/manifest.yaml
  tg/tg-2026-v1/tax_rules.yaml
  tg/tg-2026-v1/hitl_policies.yaml
  tg/tg-2026-v1/journal_codes.yaml
  ci/ci-2026-v1/...
  sn/sn-2026-v1/...
```

The precise directory may differ, but keep the pack as deployable data rather than scattering country conditionals across Rust modules.

**Pack manifest minimum**

- `country_code`
- `pack_id` (for example `tg-2026-v1`)
- `pack_version`
- `finance_law_year`
- `effective_from`, `effective_to`
- `status`: `draft`, `reviewed`, `published`, `retired`
- `content_hash`
- `currency`: `XOF`
- supported accounting regimes: `SMT`, `NORMAL`
- schema versions and references to tax rules, HITL policies, journal mappings, chart overrides, filing calendars, and prompt/rule text
- local-accountant validation metadata: reviewer, date, evidence/source references

**Implementation steps**

1. Define Rust structs with strict deserialization (`deny_unknown_fields`) and semantic validation.
2. Implement `CountryPackRepository` / loader as a port. Start with filesystem or embedded pack data for development; keep the interface ready for database/object-storage publication later.
3. Resolve a pack from tenant country + tenant-selected pack ID + document/entry date. Never silently choose "latest". An explicit effective date and tax event are required; no historical reinterpretation.
4. Persist the resolved `pack_id`, `pack_version`, and `content_hash` on every document extraction and accounting proposal.
5. Add a rule-precedence resolver:
   - Country Pack owns law, tax, filing, statutory document requirements.
   - Cabinet Pack may override presentation, internal mappings, approval thresholds, and internal policy.
   - Country Pack wins for legal/tax conflicts; create an explicit blocking conflict record.
6. Wrap the current `TaxRuleBook::for_country` API with the new resolver. Keep it as a compatibility adapter until all call sites migrate.
7. Copy current CI/TG rules into the new pack format and prove that the existing test cases resolve to the same rule IDs and results. Keep the rules' `unverified` status until local-accountant sign-off.

**Important:** do not make a mutable database row the only source of legal rules. Published packs must be immutable and content-addressed. A tenant can upgrade to a new pack version, but historic documents continue to reference the version used when they were processed.

**Exit gate:** CI/TG behaviour is unchanged under the adapter; pack validation rejects invalid country, overlapping/ambiguous effective dates, missing required files, and unverified rules incorrectly marked as publishable.

### Phase 2 — Country coverage and tenant regime model

**Goal:** enable Senegal (draft only) and represent Normal/SMT regime explicitly. The pilot country remains Togo; this phase is parallel-safe groundwork, not a pilot blocker.

**Tasks**

1. Extend `CountryCode` in `core-accounting` and `ai-pipeline`, API DTOs, database constraints, tenant creation validation, OpenAPI, and frontend types to include `SN`, behind a disabled-by-default feature flag.
2. Add additive migration(s) to permit `SN` in tenant country constraints. Preserve existing tenant rows and defaults.
3. Add tenant accounting configuration:
   - `country_pack_id`
   - `accounting_regime` (`SMT` or `NORMAL`)
   - optional regime effective date / accountant confirmation state
4. Resolve the country pack when creating a tenant. If a pack is absent or not published, tenant creation should fail with a clear validation error rather than defaulting to another country.
5. Add `sn-2026-v1` as **draft** data. Do not mark rates, filing deadlines, or e-invoicing obligations verified until a Senegal accountant has approved the current Finance Law / CGI references.
6. Add country-specific account mappings as pack data, not Rust `match` statements.
7. Implement regime threshold configuration per country and effective period. Use two consecutive completed fiscal years as the transition signal described in the specification; only create a recommendation, never change regime automatically.
8. Expose country, pack, and regime in tenant settings and UI. Make the selected pack visible and auditable.

**Compatibility requirement:** existing CI/TG tenants must be assigned a migration-safe default pack mapping. Do not rewrite historic entries or tax references.

**Exit gate:** create and operate a test tenant for each of TG, SN, and CI (SN behind the flag); verify that unsupported/unverified rules route to HITL; no SN production tenant can be created while the flag is off.

### Phase 3 — Extraction schema v2 and acquisition hardening

**Goal:** align extraction output with the country-pack fields while retaining schema v1 compatibility.

**Tasks**

1. Create `extraction.schema.v2.json`; do not mutate v1 in place.
2. Add structured fields for:
   - supplier/client legal identity and country-specific tax identifier (`IFU`, `NINEA`, `NIF`, `NCC`);
   - RCCM, address, phone;
   - document subtype (`invoice`, `simplified_receipt`, `cash_receipt`, `credit_note`, `FNE`, `RNE`, `non_FNE_invoice`, `bank_statement`, `mobile_money_proof`);
   - invoice and original-invoice references;
   - currency, HT, tax rate, VAT amount, TTC, due date, payment mode;
   - line items with quantity, unit price, HT, tax rate, and line total;
   - FNE/RNE reference, NCC, QR token text, certification timestamp, and source evidence where present;
   - supplier tax-registration / exemption evidence and Togo tax-attestation expiry where applicable;
   - document-specific service periods, utility meter/customer references, and penalties as separate amounts.
3. Add schema-level `null` semantics for unreadable/missing values. The model must never fabricate identifiers, QR tokens, tax IDs, or totals.
4. Add deterministic post-extraction validation for:
   - `HT + TVA = TTC` within the specified 5 XOF tolerance (extraction cross-check only — see invariant 9);
   - line totals vs invoice totals;
   - date range and future dates;
   - currency XOF only in v1;
   - allowed printed VAT rates for the resolved pack;
   - identifier format checks (only after accountant-approved format rules are available);
   - FNE fields and FNE-vs-OCR amount comparison.
5. Introduce explicit extraction flags and field-level confidence. Keep the existing overall `confidence_bp`; do not remove it.
6. Keep original raw extraction JSON immutable. Store normalized v2 output as a new versioned record or add a new version column/record relation.
7. Add document subtype-specific prompt fragments loaded from the country pack. Keep common OCR instructions in the core prompt.
8. Add document handling for multi-page PDFs (invoice page and payment proof page remain separate logical documents), rotated/blurred photos, utility bills, handwritten-vs-printed amount mismatch, and rescan requests.
9. Add acquisition channel adapters incrementally, only after Phase 0 task 4 (durable resume) lands. The current upload endpoint remains the reliable v1 channel. Email/WhatsApp/API connectors should enqueue the same normalized ingestion command; they must not implement separate accounting logic.

**Exit gate:** all existing v1 extraction fixtures still parse; new golden fixtures cover each required subtype; unreadable values remain null and trigger the expected flags.

### Phase 4 — Proposal workflow: HITL by default, policy-gated posting as a gated capability, and idempotency

**Goal:** turn extraction and account suggestions into a deterministic, auditable proposal workflow. During the pilot, every AI proposal is human-reviewed; the deterministic policy evaluator is introduced first as the single decision point, with automation disabled.

**Posting policy principle**

The policy evaluator must be deterministic, explainable, versioned, and conservative. It may return only three outcomes: `AUTO_POST` (all gates pass), `REQUIRES_HITL` (a human can resolve the uncertainty), or `BLOCKED` (a hard constraint prevents posting). Confidence is necessary but never sufficient: balanced-entry validation, account postability, tenant scope, duplicate checks, verified tax rules, and legal/cabinet hard stops remain mandatory. A cabinet may tighten the policy; it must not relax statutory or domain invariants. **In the pilot configuration the evaluator never returns `AUTO_POST`** for AI-originated proposals; `BLOCKED` proposals are visible for triage but never approvable until the hard stop is remedied at the source and the evaluation is rerun.

**Tasks**

1. Introduce an explicit `AccountingProposal` aggregate separate from `JournalEntry`:
   - source document and extraction IDs;
   - country-pack ID/version/hash;
   - proposal schema version;
   - proposed journal code and balanced lines;
   - tax rule IDs and calculation evidence;
   - account candidate evidence and model metadata;
   - confidence and flags;
   - status: `PROPOSED`, `PENDING_HITL`, `APPROVED`, `POSTED`, `REJECTED`, `SUPERSEDED`;
   - posting decision: `AUTO_POST`, `REQUIRES_HITL`, `BLOCKED`, with machine-readable reason codes and policy version.
2. Make proposal creation idempotent by `(tenant_id, document_id, extraction_version, pack_id, proposal_version)`. Migration 0014 already enforces proposal/HITL uniqueness by tenant/extraction; build on it, do not rewrite it.
3. Reuse `propose_purchase_entry` for purchase invoice arithmetic and account validation. Extend it only through separate functions/services:
   - purchase invoice;
   - supplier credit note / avoir;
   - sales invoice;
   - customer credit note;
   - simplified purchase voucher / no-invoice evidence.
4. Do not let AI choose an account outside the candidate list or override `is_postable`. Keep the account catalogue authoritative.
5. Implement country-pack classification examples as structured mappings/rules. Start with Togo examples, then Senegal, then CI. Supplier-specific hints (CEET, TdE, SENELEC, SEN'EAU, CIE, SODECI, telcos) are retrieval/context, not hardcoded account decisions.
6. Split utility penalties, bank fees, Mobile Money fees, phone/device purchases, and ordinary expenses into separate proposal lines where the document supports it.
7. Add duplicate detection:
   - invoice: normalized supplier identity + document number + date/amount;
   - CI FNE: FNE reference;
   - credit note: original invoice/FNE reference;
   - statement transaction: provider reference plus amount/date/counterparty, with fallback matching when references are truncated.
   Duplicate detection must produce a reviewable flag, not silently discard source evidence.
8. **Implement the deterministic posting-policy evaluator** using the existing `hitl_policies.yaml` concepts and current code path. Evaluate confidence, amount, document type, tenant/cabinet settings, country-pack restrictions, duplicate flags, extraction/validation flags, account eligibility, tax-rule verification, and any hard-stop conditions. Return a decision plus reason codes; never let the model make this decision. Ship it first with automation disabled (pilot configuration) so its `REQUIRES_HITL`/`BLOCKED` reasons are observable on real pilot data.
9. **Auto-post only when every required condition passes — and only after the §2.3 gate.** When automation is later enabled, start with a conservative allowlist of routine document types and low-risk scenarios; apply stricter or disabled auto-posting defaults for new tenants and newly enabled country packs until validated. Before enabling, run the evaluator in **shadow mode** on consented pilot data (record what it would have auto-posted, post nothing), review the divergence with the cabinet and the local accountant, and keep a kill switch.
10. **Route all non-eligible proposals to HITL.** Low confidence, high amount, ambiguous supplier/customer, unusual tax treatment, split/exception cases, missing evidence, uncertain account mapping, or duplicate suspicion must create a review task. A reviewer can correct, approve, or reject; an override must record the reason and identity. `BLOCKED` is not a review outcome a human can approve: remedy the hard stop and rerun.
11. Reuse the current HITL correction and audit mechanisms (#100, #102). Extend the audit record to include original proposal, each field/line correction, reason in French, reviewer identity, timestamp, and pack version.
12. Both (future) automatic posting and human approval must call the same existing balanced-entry validation and posting path inside one transaction. Rejection must preserve the proposal and source document. Correction must create a new proposal revision or explicit corrected snapshot, never overwrite the original AI proposal.
13. Ensure no model callback or untrusted request can directly set `POSTED`. The trusted application workflow must first evaluate the policy and then invoke the posting service; retain tenant authorization, database guards, idempotency, and audit events.

**Important migration strategy:** keep existing `journal_entries` and `hitl_tasks` tables. Add proposal tables and link them to existing records. Add policy decision, policy version, decision reason codes, and posting origin (`AUTO` or `HUMAN`) through additive migrations. Do not retroactively alter existing entries. Preserve current behaviour behind a compatibility adapter until the new evaluator is proven equivalent or intentionally changed.

**Exit gate:** tests prove that a `BLOCKED` proposal can never be approved; every AI proposal enters HITL in the pilot configuration; changing confidence/amount thresholds changes only the intended cases; a hard stop can never be overridden by confidence; human approval (and later, automatic posting) uses the same ledger validation; duplicate requests do not create duplicate ledger entries; correction/rejection and every decision are auditable.

### Phase 5 — Complete country VAT engine and period workflow

**Goal:** provide a deterministic VAT register and draft declaration, with accountant review and filing remaining manual in v1.

**Suggested modules**

```text
crates/core-accounting/src/vat/
  mod.rs
  eligibility.rs
  calculation.rs
  period.rs
  reconciliation.rs
  declaration.rs
```

**Tasks**

1. Define a country-neutral VAT input model that consumes posted ledger lines plus approved tax decisions. Country packs provide eligibility rules, rates, VAT account mappings, filing calendars, and declaration labels.
2. Model the SYSCOHADA VAT accounts per the current SYSCOHADA plan and the repository catalogue ([`specs/syscohada_accounts.json`](https://github.com/yawo/ohada/blob/main/specs/syscohada_accounts.json), cross-checked against the administration-hosted [SYSCOHADA plan comptable](https://dgd.gov.gn/wp-content/uploads/2023/10/Ohada_syscohada_plan_comptable.pdf)):
   - deductible/input VAT: `4451`, `4452`, `4453`, `4454` (recoverable VAT by nature);
   - collected/output VAT on sales: `4431` (confirm scope per tax event with the local accountant; do not aggregate every sale blindly);
   - **VAT due (net payable): `4441`**;
   - **VAT credit to carry forward: `4449`**.
   The first revision of this plan used 4455/4456 for the regularization accounts; that was wrong against the current plan and catalogue and is corrected here. All mappings, and the relevant tax event for each, must be validated by the local accountant before they drive a declaration; keep them pack data, never hardcoded.
3. Do not collapse the 445x/444x accounts into one account or infer the VAT account from a free-form model output. Do not hardcode assumed rates.
4. Implement eligibility as a deterministic decision with reason codes: invoice subtype, tax ID, supplier registration, FNE/RNE status, business purpose, excluded expense, and approved exemption evidence.
5. Add country-specific rule sets:
   - TG: standard/reduced/exempt rules and IFU conditions, only after local validation;
   - SN: NINEA conditions and applicable 18% / 10% / exempt rules, only after local validation;
   - CI: FNE/RNE requirements, 18% / 9% / exempt rules, exemptions, and any approved special cases.
6. Compute VAT per line using integer arithmetic and the agreed rounding policy. Persist the base, rate, tax amount, rule ID, and rounding result used. The 5 XOF extraction tolerance never authorizes an unbalanced entry (invariant 9).
7. Build a VAT period aggregate:
   - opening credit from prior period (4449);
   - output VAT by 4431;
   - deductible VAT by 4451–4454;
   - exclusions and pending HITL items;
   - VAT payable 4441 or credit 4449;
   - purchase/sales HT reconciliation;
   - CI FNE totals vs ledger totals;
   - exception list and reviewer checklist.
8. Exclude pending/unapproved proposals from filed-period totals. An accountant may inspect them, but they must not silently affect the declaration.
9. Add period locking/versioning so that a finalized declaration is reproducible. Corrections after lock should create an amended period or adjustment, not mutate the closed snapshot.
10. Expose `GET /tenants/{tenant_id}/vat/periods`, `POST .../vat/periods`, `GET .../vat/periods/{period_id}`, and an accountant-reviewed draft/export endpoint. Keep exact routes aligned with the API naming conventions and OpenAPI.
11. Filing remains manual in v1. Export a country-specific draft/checklist; do not automate portal submission.

**Exit gate:** deterministic unit tests for payable/credit cases, avoirs, excluded VAT, prior credit, rounding, unverified rules, and ledger-to-return reconciliation for the enabled country packs; VAT totals reconcile exactly to approved ledger totals.

### Phase 6 — FNE/RNE outbound integration for Côte d'Ivoire

**Goal:** implement FNE certification as a separate outbound workflow, not as a side effect of ledger posting. Post-pilot; requires its own launch gate.

**Tasks**

1. Create an `EInvoiceProvider` port in the application layer. The DGI implementation is an adapter; core accounting does not call HTTP.
2. Scope FNE and RNE as distinct flows: the DGI distinguishes FNE (API-based certification) from TERNE-issued RNE (see the [DGI FAQ](https://www.fne.dgi.gouv.ci/faq.php)). Do not model RNE as an FNE with a nullable field. No provider contract, pricing, or authorization is assumed until documented.
3. Model outbound invoice lifecycle separately:
   - `DRAFT`
   - `READY_FOR_CERTIFICATION`
   - `PENDING_FNE`
   - `CERTIFIED`
   - `FAILED_REVIEW`
   - `CANCELLED` / `CREDIT_NOTE_REQUIRED` as legally appropriate after local validation.
4. Persist an idempotency key and outbound request hash. A retry must not create a second fiscal invoice.
5. Store the complete certification evidence: FNE/RNE reference, NCC, QR-verifiable token, certification timestamp, provider response, response hash, provider request ID, and sticker/credit balance metadata where returned.
6. Use a durable queue and retry policy. On provider outage, leave the invoice `PENDING_FNE`; do not represent it as certified and do not permit delivery.
7. Handle DGI duplicate responses by retrieving the existing certified record where the API supports it. Invalid NIF/NCC must route to HITL; never guess and retry.
8. Track per-invoice FNE cost as a separate charge/expense according to an accountant-approved accounting mapping. Do not treat it as VAT.
9. Implement a sandbox contract test suite before enabling production credentials.
10. Keep the feature behind a tenant/country feature flag. Togo and Senegal must not call the CI adapter.

**Exit gate:** provider contract tests, idempotent retry tests, duplicate response tests, outage/pending tests, and an audit export proving the exact DGI response used.

### Phase 7 — Reconciliation and treasury completion

**Goal:** finish the practical bank, Mobile Money, and cash workflows described in the country packs.

**Tasks**

1. Preserve the current `statement_lines` and allocation model. Add provider parser adapters that emit the same canonical statement-line model.
2. Expand golden statement fixtures for:
   - Togo: T-Money, Moov Money, Mixx by Yas, bank PDFs;
   - Senegal: Wave, Orange Money, Free Money, Mixx by Yas, bank PDFs;
   - CI: Wave, Orange Money, MTN MoMo, Moov Money, bank PDFs.
3. Normalize counterparties, references, value dates, signed amounts, balances, and fees. Keep principal and fee movements separate.
4. Verify opening balance + signed movements = closing balance. Reject or flag incoherent statements; do not silently repair them.
5. Improve match ranking using reference, amount, date window, counterparty name, and provider metadata. Preserve the current human allocation path for ambiguous matches.
6. Ensure fees are separate expense lines (account mapping from the approved pack; the current domain has a 6317-specific Mobile Money fee guard).
7. Add cash journal support around account 571, daily Z reports, receipt evidence, and configurable review thresholds.
8. Make matching idempotent and prevent the same statement line from being allocated twice or allocated beyond its signed amount.
9. Add reconciliation reports by financial account and period, including unmatched, suggested, matched, ignored, and fee totals.

**Exit gate:** golden statement suites reconcile balances and fee splits; duplicate and ambiguous movements remain safe and reviewable.

### Phase 8 — Normal/SMT closing, statements, and audit pack

**Goal:** generate SYSCOHADA outputs from approved, posted ledger data.

This is a larger domain capability and should begin only after country packs, proposal workflow, and VAT period aggregation are stable.

**Tasks**

1. Define the accounting regime as a first-class tenant/company setting with effective dates. Do not infer regime from turnover in the current year alone.
2. Implement a chart-agnostic trial balance and period ledger snapshot first.
3. Implement Normal System statements:
   - SYSCOHADA Bilan (Actif / Passif);
   - Compte de résultat and SIG cascade;
   - TFT classified operating/investing/financing;
   - 35 Notes, including explicit `Néant` values where required.
4. Implement SMT outputs separately. Do not render Normal statements with a few columns hidden; SMT has different reporting rules.
5. Add a regime-transition recommendation after the relevant country-specific threshold is crossed for two consecutive years. Require accountant confirmation before changing the regime.
6. Build a closing checklist: bank and Mobile Money reconciliation, third-party balances, VAT period, fixed assets/depreciation, inventory where applicable, accruals/provisions, suspense accounts, and reviewer sign-off.
7. Generate an immutable closing snapshot containing:
   - trial balance;
   - statement outputs;
   - VAT declaration snapshot;
   - journal listing;
   - supporting-document index;
   - unresolved exceptions;
   - country-pack version and rule provenance;
   - HITL and override audit trail.
8. Export a deterministic archive (PDF/CSV/XLSX as appropriate) with a manifest and checksums. The exact DSF/filing formats remain country-specific and must be accountant-reviewed.
9. Keep full payroll engine, consolidation, multi-currency conversion, and non-specified country filings outside v1.

**Exit gate:** golden closing dossiers reconcile to the trial balance; totals are reproducible from immutable ledger snapshots; every output can be traced to source entries and documents.

### Phase 9 — Cabinet Pack

**Goal:** introduce controlled cabinet-level configuration only after the statutory country pack is stable. (Operational hardening moved to Phase 0 in this revision.)

**Tasks**

1. Add a cabinet pack overlay for internal chart preferences, account mappings, provision policy, HAO review policy, approval thresholds, and presentation labels.
2. Define explicit override scope. Cabinet configuration must never override a legal tax rate, filing deadline, or mandatory FNE rule.
3. On conflict, show both values and block the affected tax decision pending review.
4. Add configuration versioning and audit history.
5. Add tenant-level feature flags for Senegal, CI FNE, VAT period workflow, and closing (flags introduced in earlier phases are centralized here).

---

## 5. Data model evolution

Prefer additive tables and nullable references over reshaping the existing ledger schema.

| New/extended concept | Suggested persistence | Notes |
|---|---|---|
| Country pack | `country_packs` or immutable packaged files + registry | Unique `(country_code, pack_id, content_hash)`. Published versions immutable. |
| Tenant pack assignment | `tenants.country_pack_id` plus regime fields | Backfill CI/TG tenants explicitly. |
| Cabinet pack | `cabinet_packs`, `cabinet_pack_versions` | Overlay only; statutory country rules cannot be overridden. |
| Proposal | `accounting_proposals`, `accounting_proposal_revisions`, `proposal_lines` | Separate from posted journal entries. Builds on migration 0014 uniqueness; do not rewrite it. |
| Proposal rule evidence | `proposal_rule_evidence` | Rule IDs, pack hash, calculation inputs/outputs, reasons. |
| Extraction version | extend extraction metadata or add `extraction_revisions` | Preserve raw v1 payloads. |
| Ingestion stage state | persisted stage/transition records on the document pipeline | Enables resume/retry without duplicates (Phase 0 task 4). |
| VAT period | `vat_periods`, `vat_period_lines`, `vat_period_snapshots` | Period lock and carry-forward reference (4449). |
| E-invoice lifecycle | `einvoices`, `einvoice_events`, `einvoice_provider_responses` | FNE/RNE evidence and idempotency. |
| Closing | `closing_periods`, `closing_snapshots`, `closing_artifacts` | Immutable outputs and checksums. |
| Exemption evidence | `supplier_exemption_evidence` or proposal-linked evidence | Effective dates and source documents required. |
| Audit | extend existing audit log with entity/version references | Keep current HITL audit endpoint stable. |

**Database rules**

- Every tenant-owned table includes `tenant_id`.
- Use composite foreign keys to prevent cross-tenant references.
- Store money in `BIGINT`; basis-point rates and confidence in integer columns.
- Keep provider payloads as JSON text/JSONB according to the existing SQLite/PostgreSQL compatibility strategy.
- Index common access paths: `(tenant_id, status, created_at)`, `(tenant_id, period_start, period_end)`, provider references, document hashes, and proposal idempotency keys.
- Use uniqueness constraints for idempotency, not application checks alone.
- Add equivalent SQLite and PostgreSQL migration behaviour and retain `make check-migrations`.

---

## 6. API and frontend evolution

### 6.1 API strategy

Keep current endpoints stable. Add new routes under the existing tenant-scoped convention.

Candidate route families:

```text
/tenants/{tenant_id}/country-pack
/tenants/{tenant_id}/accounting-regime
/tenants/{tenant_id}/proposals
/tenants/{tenant_id}/proposals/{proposal_id}
/tenants/{tenant_id}/proposals/{proposal_id}/approve
/tenants/{tenant_id}/proposals/{proposal_id}/correct
/tenants/{tenant_id}/proposals/{proposal_id}/reject
/tenants/{tenant_id}/vat/periods
/tenants/{tenant_id}/vat/periods/{period_id}
/tenants/{tenant_id}/vat/periods/{period_id}/draft
/tenants/{tenant_id}/einvoices
/tenants/{tenant_id}/einvoices/{einvoice_id}
/tenants/{tenant_id}/closings
/tenants/{tenant_id}/closings/{closing_id}
```

The current `/hitl/*` API remains the reviewer-facing workflow while proposal APIs are introduced behind it. Avoid duplicating two independent approval engines. Decide whether `hitl_tasks` are the review-task projection of a proposal or whether the existing task aggregate remains canonical; document that decision before adding parallel tables.

For every new route:
- require the correct scope (`read`, `hitl`, or `admin`);
- derive tenant identity from the authenticated principal and validate path tenant equality;
- validate payloads server-side;
- return stable error codes;
- update `specs/openapi.json`;
- add API contract tests and generated frontend types.

### 6.2 Frontend sequence

Extend the existing React application; do not rebuild it. The app is served same-origin by the API since #103; keep the `no-cache`/`immutable` caching split intact when adding bundles.

1. **Country/tenant settings:** display country, selected pack version, regime, and pack readiness.
2. **Acquisition inbox:** list uploaded documents, processing state (including resumable/retryable stage states from Phase 0), extraction flags, and rescan/error states. Reuse upload and document status APIs.
3. **Proposal review:** extend the #102 review screen: source evidence, tax eligibility, rule provenance, candidate accounts, and all review reasons, on top of the existing extracted values, suggestions, and balanced-entry display.
4. **HITL correction:** keep existing correction UX (unbalanced submission stays blocked); add field-level extraction correction and a clear difference between AI proposal and human override.
5. **VAT workspace:** period summary, eligible/excluded invoices, 4431/445x/444x breakdown, prior credit, reconciliation gaps, and accountant checklist.
6. **FNE workspace:** certification state, provider errors, pending queue, certified reference/NCC, and no-delivery warning until certified.
7. **Treasury:** extend current reconciliation page with provider-specific source labels, fees, cash, and closing balances.
8. **Closing workspace:** trial balance, statement previews, notes checklist, exceptions, evidence index, and export.

Use the current API client, React Query patterns, shared money utilities, and component system. Avoid direct database assumptions in the frontend. XOF display remains zero-decimal and must preserve integer precision.

---

## 7. Testing strategy and release gates

Testing is the principal safety mechanism for this migration.

### 7.1 Preserve existing regression suites

Keep all current Rust, SQLite/PostgreSQL guard, frontend, and API smoke tests. Every phase adds tests; none of the existing suites should be deleted or weakened to make a new phase pass. Reference point at `0bd694c`: 181 Rust tests, 59 frontend tests.

### 7.2 Golden dossier coverage

The country-pack specification calls for three dossiers per country. Build these progressively, starting with Togo:

| Country | Dossier | Must cover |
|---|---|---|
| TG | Small trader / SMT | Cash, T-Money, market receipts, missing IFU, no VAT deduction without evidence, cash review threshold. |
| TG | Services / Normal | CEET/TdE bills, penalties split, telco, professional fees, VAT accounts, bank statement. |
| TG | Importer | EUR invoice flagged as foreign currency; no silent conversion or posting. |
| SN | Small trader / SMT | Wave, market receipts, NINEA absence, cash, simplified voucher. |
| SN | Services / Normal | SENELEC/SEN'EAU, SONATEL, penalties, Wave and bank reconciliation. |
| SN | Exporter | zero-rated/exempt treatment with supporting evidence and mandatory review. |
| CI | Small trader / SMT | Wave, RNE, no-FNE cases, receipts and cash. |
| CI | Services / Normal | FNE invoices, CIE/SODECI, telco, supplier exemption evidence. |
| CI | FNE exception | FNE outage / `PENDING_FNE`, duplicate response, Avoir FNE and reversal. |

Each full dossier should include the spec's target volumes: 20 invoices, 5 bank movements, 5 Mobile Money movements, 1 payroll file (fixture only in v1), 1 VAT period, and 1 closing. Payroll processing remains out of scope; the fixture can validate that unsupported payroll inputs are not misclassified as supplier invoices.

### 7.3 Quality thresholds

- 100% of ledger entries balanced and account-valid.
- **100% of AI-created purchase proposals reviewed by a human in the pilot** (no automatic posting of AI proposals; automation is the §2.3 gated capability).
- 0 unverified tax rules applied as final tax treatment.
- 0 duplicate postings from ingestion retries or provider retries.
- 0 `BLOCKED` proposals approved without the hard stop being remedied and the evaluation rerun.
- 100% tenant isolation tests pass.
- VAT totals reconcile exactly to approved ledger totals; the 5 XOF tolerance applies only to the OCR extraction cross-check, never to ledger balance.
- Target at least 90% of HITL fields accepted without correction on the golden dossiers, as the country-pack spec proposes. Track field-level precision by country and document subtype; do not use a single aggregate score to hide a weak subtype.
- No country moves to pilot until its legal/tax pack has local accountant sign-off.
- A deployment is only "ready" when a conclusive health check passes; the current workflow's tolerated-403 smoke does not prove end-to-end readiness (Phase 0 task 5).

### 7.4 Release sequence

1. **Phase 0 gate:** baseline, durable ingestion, restore rehearsal, ADR.
2. **Togo pilot:** one cabinet, one supplier dossier end to end — acquisition, review (#102 screen), posted ledger, bank/Mobile Money reconciliation, VAT draft **only if** the TG rules are locally validated. Cabinet and local accountant named and signed off.
3. **Senegal pilot:** only after SN pack review; Wave reconciliation and ETAX-ready VAT export.
4. **Côte d'Ivoire pilot:** only after CI pack review; FNE/RNE certification and e-Impots-ready VAT export.
5. **Closing and audit pack:** enable after ledger, VAT, and reconciliation gates pass.
6. **Post-pilot automation:** shadow mode, then opt-in guarded auto-posting under the ADR.
7. **Broader OHADA expansion:** do not add more countries until the first three packs are stable and the product has at least five paying cabinets, as stated in the specification.

---

## 8. Specific code-level recommendations

### 8.1 `core-accounting`

- Keep the crate free of database and HTTP dependencies.
- Keep `model.rs` as the canonical ledger type boundary.
- Extract tax and country-pack logic into explicit services with pack inputs.
- Keep `proposal.rs` pure. It should return a proposal or typed refusals, never persist or post.
- Keep `posting.rs` responsible for deterministic policy evaluation and posting artifact construction. Its application caller must evaluate the versioned posting policy: in the pilot configuration, every AI proposal routes to HITL; automation is the gated capability of §2.3.
- Add VAT period calculation and closing calculation as pure functions over approved ledger snapshots.
- Extend `CountryCode` only after all serializers, DB constraints, schemas, tests, and frontend types are included in the same release slice.

### 8.2 `ai-pipeline`

- Separate extraction from classification and proposal generation.
- Version every schema and prompt. Persist the version with each result.
- Add pack-specific prompt fragments, but keep legal decisions deterministic and outside the LLM.
- Keep account embeddings as retrieval assistance. The canonical account catalogue and postability checks remain authoritative.
- Do not use tenant supplier history until identity matching and tenant access controls are verified.
- Keep model/provider adapters behind traits. A provider outage should produce a persisted retryable state, not a fake successful extraction.

### 8.3 `api-server`

- Keep route handlers thin: authentication, request validation, application-service call, response mapping.
- Move multi-step workflows into application services rather than extending the already large `lib.rs` handler module.
- Use transactions for proposal approval, ledger posting, audit events, and status transitions.
- **Make ingestion durable.** The upload request currently awaits OCR/extraction inline after persisting `RECEIVED`; persist each stage transition so retries and restarts resume without duplicates (Phase 0 task 4). The same durability rule applies to future FNE jobs.
- Do not let a client-supplied `country_code`, `pack_id`, `tax_rule_id`, or status override the authenticated tenant's configured context.

### 8.4 Migrations

- Continue numbered migrations; never edit applied files (0014 included).
- Keep common schema changes in `migrations/` and engine-specific guards/indexes in `migrations/pg/` and `migrations/sqlite/`.
- Every new table is tenant-scoped and covered by cross-tenant negative tests.
- Add uniqueness constraints for proposal idempotency and provider idempotency.
- Keep the schema parity check mandatory in CI.

### 8.5 Frontend

- Keep current pages operational during rollout.
- Add new pages as feature slices, using existing API client and query patterns.
- Never compute VAT eligibility, posting eligibility, or account validity only in the browser.
- Present rule provenance and accountant-verification state to reviewers.
- Clearly distinguish: extracted fact, AI suggestion, deterministic validation, human correction, and posted ledger result.

---

## 9. Decisions that need accountant or product-owner confirmation

These are not implementation details to guess.

1. SYSCOHADA account numbers and postability: confirm against the applicable guide d'application and approved account catalogue — including the VAT regularization accounts 4441 (TVA due) and 4449 (crédit à reporter) and the exact scope of 4431 per tax event.
2. Togo reduced VAT scope, VAT registration thresholds, FEC timeline/requirements, withholding bases and filing deadlines.
3. Senegal reduced VAT scope, e-invoicing obligations/timeline, filing deadlines, NINEA format and VAT eligibility.
4. Côte d'Ivoire 9% VAT product list, FNE/RNE exemptions, precise deductibility consequences, NCC/NIF formats, FNE API contract, pricing and retry semantics, and the FNE-vs-TERNE/RNE boundary.
5. SMT thresholds and regime qualification by activity and Finance Law year in each country.
6. VAT deductibility for specific excluded expenses, vehicles, penalties, bank fees, and supplier exemption categories.
7. HAO account usage and exception policy.
8. Cash receipt thresholds and evidence requirements.
9. Exact filing/export formats for OTR, DGID/ETAX, DGI/e-Impots, and financial statements.
10. Whether any cabinet-level policy may increase HITL requirements (yes) and which internal settings may be relaxed (never statutory/legal rules).
11. Pilot operating decisions for WhatsApp: confirm Togo as the first pilot country with a named cabinet and local accountant, and confirm 100% HITL (no automatic posting) during the first pilot.

A rule remains `unverified` until the source, effective dates, accountant reviewer, and validation date are recorded. An unverified rule may be displayed as a draft but must not be used to calculate a final tax result.

---

## 10. What not to build yet

To protect delivery focus and reduce risk, defer:

- payroll calculation engine and payroll filing;
- automatic tax portal filing;
- automatic posting of AI proposals (pilot runs 100% HITL; any later automation follows the §2.3 gate — shadow mode first, opt-in, kill switch);
- EUR conversion and multi-currency ledger;
- consolidated accounts;
- Benin/e-MECeF, Cameroon, DRC, Guinea, Comoros, or other country packs;
- generalized workflow/agent framework;
- replacing the current database or frontend stack;
- a full rewrite of the AI pipeline;
- a second parallel HITL engine;
- Senegal production enablement (draft work behind the flag is allowed).

These can be revisited after the first Togo pilot, the three country packs, proposal workflow, VAT period workflow, and reconciliation are stable in production.

---

## 11. First engineering tickets

The first implementation batch is small and reviewable. Ordered first wave (details in the GitHub issues created from this plan):

1. **ADR: pilot posting policy** — record 100% HITL for AI purchase proposals during the pilot; audit every existing path that can set `POSTED` automatically; define the shadow-mode-first gate for any later automation; align `CLAUDE.md`, `hitl_policies.yaml`, and the specification.
2. **Baseline regression pipeline** — record all current Rust/frontend/migration checks and API contract snapshots; CI/TG integration fixtures.
3. **Durable ingestion resume** — persisted stage transitions, idempotent retry, no duplicate extraction/proposal on retry or restart; audit events.
4. **Backup/restore and PostgreSQL migration rehearsal** — scripted drill, upgrade with historical entries, multi-instance storage semantics, conclusive deploy smoke.
5. **Country-pack manifest and validation types** — no database change yet.
6. **CI/TG compatibility adapter** — load current YAML through the new pack resolver and prove unchanged results; persist pack provenance (additive migration).
7. **VAT account mapping correction and validation workflow** — 4441/4449 regularization accounts, mappings as pack data, local-accountant sign-off recorded; unverified TG/CI rules keep routing to HITL.
8. **SN country support behind a feature flag** — domain/API/schema/DB/frontend support, draft pack only, no production enablement.
9. **Extraction schema v2** — add country-pack fields and versioned prompt fragments while retaining v1 parsing.
10. **Togo pilot dossier** — one supplier dossier end to end behind the Phase 0 gate: upload → review → posted ledger → reconciliation → VAT draft if verified; cabinet and accountant sign-off.

Do not start the proposal-aggregate rebuild (Phase 4 tables), FNE API integration, full statements, or cabinet overlays until the first wave is complete and regression gates remain green. The Phase 4 policy evaluator ships with automation disabled when scheduled.

---

## 12. Definition of done

The architecture is ready for the first Togo cabinet pilot when:

- the Phase 0 exit gate has passed: baseline recorded, durable ingestion resume proven by interruption/retry/duplicate tests, restore drill executed, ADR merged;
- a tenant is bound to an immutable, locally reviewed `tg-2026-v1` pack;
- documents can be ingested and extracted using the pack's versioned schema and prompts;
- all amounts and identifiers are validated deterministically;
- the system creates a balanced, traceable proposal and every AI proposal is reviewed by a human through the #100/#102 flow;
- purchase classification and VAT eligibility use only verified pack rules;
- VAT period totals reconcile exactly to approved ledger entries, using 4441/4449 regularization accounts as validated by the local accountant;
- bank/Mobile Money statements reconcile with separate fees and balance checks;
- source documents, extraction, proposal, review, posting, and VAT calculation are linked end-to-end;
- all existing and new tests pass on SQLite and PostgreSQL;
- a backup/restore and PostgreSQL migration rehearsal with historical entries has succeeded;
- no unverified rule can silently become a final tax decision.

The architecture is ready for Senegal and Côte d'Ivoire only when their own pack versions, legal verification, fixtures, and country-specific acceptance gates are complete. Automatic posting becomes discussable only after the pilot, through the §2.3 gate.

---

## 13. Repository references reviewed

- `README.md`
- `CLAUDE.md`
- `docs/expert-comptable.md`
- `docs/fiscal-validation.md`
- `frontend/FRONTEND.md`
- `specs/DIVERGENCES_GEMINI_VS_CLAUDE_MD.md`
- `specs/runtime.yaml`
- `specs/hitl_policies.yaml`
- `specs/tax_rules_tg.yaml`
- `specs/tax_rules_ci.yaml`
- `specs/schemas/extraction.schema.json`
- `specs/schemas/imputation.schema.json`
- `specs/syscohada_accounts.json`
- `crates/core-accounting/src/model.rs`
- `crates/core-accounting/src/tax.rs`
- `crates/core-accounting/src/proposal.rs`
- `crates/core-accounting/src/posting.rs`
- `crates/core-accounting/src/reconciliation.rs`
- `crates/ai-pipeline/src/lib.rs`
- `crates/api-server/src/ingestion.rs`
- `crates/api-server/src/suggestions.rs`
- `crates/api-server/src/lib.rs`
- `migrations/` (including `0014_proposal_hitl_uniqueness.sql`)
- `.github/workflows/ci.yml`, `.github/workflows/deploy.yml` (manual Cloud Run deploy; run [#9](https://github.com/yawo/ohada/actions/runs/49186427984) on `0bd694c`)
- `frontend/src/features/invoices/`
- `frontend/src/features/reconciliation/`
- `frontend/src/features/settings/`
- `tests/` and `frontend/tests/`
- Merged since the first revision: PR [#100](https://github.com/yawo/ohada/pull/100) (mandatory HITL for AI purchase proposals), PR [#102](https://github.com/yawo/ohada/pull/102) (invoice review screen), PR [#103](https://github.com/yawo/ohada/pull/103) (same-origin frontend packaging)
- External: [SYSCOHADA plan comptable (administration-hosted PDF)](https://dgd.gov.gn/wp-content/uploads/2023/10/Ohada_syscohada_plan_comptable.pdf), [CI DGI FNE FAQ](https://www.fne.dgi.gouv.ci/faq.php), [Cloud Run Cloud Storage volume mounts](https://docs.cloud.google.com/run/docs/configuring/services/cloud-storage-volume-mounts)

**Primary product requirements:** attached `Xfactur-Country-Pack-TG-SN-CI.md` (v1.0, 3 December 2026) — **not yet present in the repository; link or import it before implementation phases that cite it.**  
**Repository architecture contract:** `frontend/FRONTEND.md`, reconciled against the current `main` tree rather than its historical "no frontend/no upload endpoint" snapshot.
