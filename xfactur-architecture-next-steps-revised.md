# Xfactur / OHADA — Architecture Evolution Plan

**Repository:** [`yawo/ohada`](https://github.com/yawo/ohada)  
**Reviewed branch:** `main`  
**Reviewed tree:** `eeaaf817f49158c9b13e5f4cf80b39f3c594dddf`  
**Date:** 13 December 2026  
**Purpose:** Sequence the smallest safe architecture changes needed to deliver the product capabilities in the country-pack specification while preserving the existing accounting, API, database, and frontend behaviour.

> **Scope note.** I treated the attached *Xfactur Country Pack Spec v1.0* as specification 1 and the repository's `frontend/FRONTEND.md` plus the current `CLAUDE.md` / `specs/*` decisions as specification 2. `frontend/FRONTEND.md` is an adapted frontend/API contract, not a second country-pack definition. If a different second file was intended, reconcile it before implementation. This plan is grounded in the repository snapshot above and the attached country-pack spec; it is not a claim that the current CI pipeline was executed during this review.

---

## 1. Executive assessment

The repository is materially further along than a greenfield implementation. It already has a sound accounting kernel and a useful vertical slice:

- Rust workspace split into `core-accounting`, `ai-pipeline`, and `api-server`.
- XOF integer money (`Xof(i64)`), confidence in basis points, balanced-entry construction, account-catalog validation, posting guards, reversal support, and tenant-scoped persistence.
- SQLite/PostgreSQL migration strategy, tenant isolation, journal and financial-account routing, document ingestion, OCR extraction, extraction schemas, and document deduplication.
- HITL task creation/resolution, correction and rejection flows, audit retrieval, tenant settings, document-file retrieval, and a working React frontend.
- Bank and Mobile Money statement ingestion, statement-line allocation, matching suggestions, manual allocation, fee splitting, and reconciliation UI.
- Tax-rule YAML, HITL policy YAML, SYSCOHADA account catalog, journal codes, golden extraction fixtures, and backend/frontend tests.

The main gap is not a missing framework. It is the distance between the existing invoice/document workflow and a **versioned, data-driven accounting product** that can safely operate across Togo, Senegal, and Côte d'Ivoire.

The key policy decision is how to balance automation with accounting control. The repository already describes a guarded automatic `POSTED` path when confidence and configured policies permit it. Preserve and formalize that capability: **routine, low-risk proposals should be posted automatically when every deterministic and policy gate passes; exceptions and higher-risk cases should be routed to HITL**. This reduces repetitive review without weakening the accounting kernel. The Country Pack v1 wording appears to require human validation before posting; adopting guarded auto-posting is therefore an explicit product-policy choice that must be confirmed with the product owner and a qualified accounting reviewer, and reflected in the accepted specification/ADR.

### 1.1 Target state

Build toward this separation:

```text
                    ┌──────────────────────────────┐
                    │       React application      │
                    │ acquisition · review · VAT   │
                    │ reconciliation · closing     │
                    └──────────────┬───────────────┘
                                   │ API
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
| Tax rules | `tax.rs`, `specs/tax_rules_ci.yaml`, `specs/tax_rules_tg.yaml` | Evolve into a versioned country-pack loader. Avoid more compile-time country branching. |
| Purchase proposals | `proposal.rs` | Reuse as the deterministic proposal builder; broaden it to sales, credit notes, and country-pack rule decisions in separate increments. |
| AI extraction | `ai-pipeline/src/lib.rs`, `prompts/extraction_system.md`, `specs/schemas/extraction.schema.json` | Preserve the structured-output boundary. Version schemas before adding fields. |
| AI account suggestions | `ai-pipeline/src/imputation.rs`, `api-server/src/suggestions.rs` | Keep model output as evidence/suggestions, never as ledger mutation. |
| Document ingestion | `api-server/src/ingestion.rs` | Preserve SHA-256 deduplication, tenant-scoped storage, MIME/size limits, and persisted pipeline errors. |
| HITL and automatic posting | `posting.rs`, API HITL routes, `frontend/src/features/invoices/*` | Preserve approval/correction/rejection and audit history. Formalize the existing policy-driven split between eligible auto-posts and proposals requiring human review. |
| Reconciliation | `reconciliation.rs`, API statement-line routes, `frontend/src/features/reconciliation/*` | Extend matching and statement parsing; do not replace the current allocation model. |
| Tenant settings | `files_settings.rs`, settings UI | Add pack selection/version and new thresholds through additive fields/migrations. |
| Database | `migrations/`, `migrations/pg/`, `migrations/sqlite/` | Add forward-only migrations; retain SQLite/PostgreSQL parity and existing tenant composite keys. |
| API contract | `specs/openapi.json`, `api-server/src/lib.rs` | Treat OpenAPI as a generated/maintained contract; add endpoints without renaming existing routes. |

### 2.2 Important implementation gaps

| Capability in the country-pack specification | Current status observed | Gap |
|---|---|---|
| Three countries: TG, SN, CI | Domain `CountryCode` and tenant creation support CI/TG; tax YAML exists for CI/TG | Senegal is not a supported tenant country yet. |
| Core + Country Pack + Cabinet Pack | Country tax YAML and tenant settings exist | No first-class pack identity/version, cabinet rule layer, precedence resolver, or immutable historical pack versions. |
| Acquisition and extraction | Upload, triage, OCR, invoice and statement schemas exist | Spec-specific fields and document classes are incomplete; email/WhatsApp/API channels are represented but external connectors are not a complete production ingestion service. |
| Country-specific extraction | CI/TG prompts and fixtures exist | Country-pack rules are not yet a unified versioned input to extraction. Senegal schema/rules are missing. |
| Purchase classification | Deterministic purchase proposal path exists | Country examples, tax-account routing, penalties, credit notes, supplier-specific rules, and complete split-line scenarios need systematic coverage. |
| Sales classification | Account model supports sales concepts | A comparable sales-invoice proposal and outbound invoice workflow are not established by the reviewed implementation. |
| VAT period calculation | Tax rule loading and line-level VAT calculation exist | No complete period register/return builder with 4431, 4451–4456 aggregation, prior credit carry-forward, reconciliation, and filing checklist. |
| FNE/RNE | Country spec describes CI workflow | No complete DGI integration lifecycle, idempotency, pending queue, raw response retention, or FNE cost accounting. |
| Bank/Mobile Money | Statement ingestion, matching and allocation exist | Provider-specific parsing and golden dossiers need expansion; cash journal controls are not a complete workflow. |
| Normal vs SMT | No complete mode/threshold workflow observed | Entity accounting regime, jurisdiction-specific thresholds, two-year transition suggestion, and statements by regime are missing. |
| Financial statements | Ledger primitives exist | SYSCOHADA Bilan, SIG/Compte de résultat, TFT, and 35 Notes are not a complete generated product capability. |
| Audit pack / DSF | HITL audit records and supporting documents exist | No complete period-locked export bundle with statement outputs, evidence index, and filing-ready package. |
| Payroll | Explicitly out of v1 in the country spec | Keep out of the v1 critical path; model country-pack extension points only. |

### 2.3 Two conflicts to resolve before coding

1. **Automatic-posting policy:** the Country Pack v1 wording appears to require human validation before posting, while the repository guidance already allows automatic posting when confidence and policies permit it. The desired product behaviour is to retain guarded auto-posting for routine, low-risk cases and require HITL for exceptions. Treat this as a deliberate specification decision: obtain product-owner and CPA/accounting sign-off, record it in an ADR, and update the product specification before implementation. Do not bypass any domain or database posting guard.
2. **Country scope:** the repository currently supports CI/TG while the country-pack specification's rollout starts with TG, then SN, then CI. Add Senegal in a backward-compatible way, but do not enable it for production tenants until its tax pack and CPA validation are ready.

A further policy decision is required: the country-pack spec describes a fixed human-validation gate, while `hitl_policies.yaml` uses confidence and amount thresholds. Confirm the intended meaning and precedence of those thresholds. The recommended behaviour is to use them, together with explicit blocking rules, to decide whether a proposal is eligible for automatic posting or must enter HITL. Thresholds must never override statutory restrictions, invalid accounting data, unresolved duplicates, or other hard-stop policies.

---

## 3. Architecture principles and non-negotiable invariants

1. **No big-bang rewrite.** Add vertical slices around existing modules and endpoints.
2. **Backward-compatible API.** Existing paths, request/response semantics, database columns, and frontend screens remain functional. New capabilities are additive or explicitly versioned.
3. **Forward-only migrations.** Never rewrite a migration already applied in an environment. Add a new numbered migration and its SQLite/PostgreSQL equivalent where engine-specific SQL is required.
4. **Country-neutral core.** Country selection is configuration supplied to domain services. The core must not infer country from account numbers, supplier names, or the AI.
5. **Immutable rule packs.** A pack is identified by country, finance-law year, semantic version, and content hash. Never edit a published pack in place.
6. **Audit every decision.** Persist the exact pack version, rule IDs, prompt/schema versions, model identifiers, extraction, proposal, reviewer, overrides, and final posting result.
7. **AI proposes; deterministic code validates.** The model may extract facts and rank permitted account candidates. It must not choose arbitrary ledger accounts, tax rates, filing rules, or posting status.
8. **Policy-gated posting.** A proposal is not a journal entry until it passes deterministic validation and the posting policy. Eligible low-risk proposals may be posted automatically; all others remain pending for human review. Only the trusted application workflow may invoke posting.
9. **XOF exactness.** Amounts stay integer FCFA (`i64`/`BIGINT`), with checked arithmetic and documented rounding. Do not introduce floating-point amounts.
10. **Tenant isolation at every layer.** Preserve composite tenant foreign keys and enforce tenant identity from the authenticated principal, not a client-supplied tenant ID.
11. **Country-law uncertainty is explicit.** Unverified tax rules must block automatic tax treatment and surface a human review reason. Never turn a `VERIFY` note into a guessed production rule.
12. **No silent data reinterpretation.** Existing records retain their original country, tax rule, schema, and accounting meaning after new packs are introduced.

---

## 4. Recommended implementation sequence

The sequence below is deliberately dependency-driven. Complete each gate before starting the next phase.

### Phase 0 — Baseline, safety net, and specification reconciliation

**Goal:** establish a reproducible baseline and prevent new work from breaking the current product.

**Tasks**

1. Create a protected implementation branch from the reviewed `main` commit.
2. Run and record:
   - `cargo fmt --all -- --check`
   - `cargo clippy --workspace --all-targets -- -D warnings`
   - `cargo test --workspace`
   - `cd frontend && npm ci && npm test && npm run typecheck && npm run build`
   - `make check-migrations`
3. Record current OpenAPI output and representative API responses for tenant creation, settings, document upload/status, HITL list/detail/approve/correct/reject, journal entries, statement lines, allocations, and reconciliation.
4. Create integration fixtures for an existing CI tenant and TG tenant. Include one posted entry, one pending HITL task, one invoice document, and one bank/mobile-money statement.
5. Write an explicit decision record for:
   - policy-gated automatic posting for eligible low-risk proposals, with HITL for exceptions;
   - country rollout TG → SN → CI;
   - canonical account catalog and CPA sign-off;
   - tax-rule verification workflow;
   - whether the Country Pack spec or a later approved revision supersedes conflicting repository instructions.
6. Mark the existing `frontend/FRONTEND.md` as an architectural history/specification where it is stale. Update its “backend reality” section to the current implementation rather than following outdated statements such as “no upload endpoint” or “no frontend code yet”.

**Do not change:** domain behaviour, migrations, API routes, frontend navigation, or tax outcomes.

**Exit gate:** all existing checks pass before any implementation begins, and the baseline is stored in CI or release notes.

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
- CPA validation metadata: reviewer, date, evidence/source references

**Implementation steps**

1. Define Rust structs with strict deserialization (`deny_unknown_fields`) and semantic validation.
2. Implement `CountryPackRepository` / loader as a port. Start with filesystem or embedded pack data for development; keep the interface ready for database/object-storage publication later.
3. Resolve a pack from tenant country + tenant-selected pack ID + document/entry date. Never silently choose “latest”.
4. Persist the resolved `pack_id`, `pack_version`, and `content_hash` on every document extraction and accounting proposal.
5. Add a rule-precedence resolver:
   - Country Pack owns law, tax, filing, statutory document requirements.
   - Cabinet Pack may override presentation, internal mappings, approval thresholds, and internal policy.
   - Country Pack wins for legal/tax conflicts; create an explicit blocking conflict record.
6. Wrap the current `TaxRuleBook::for_country` API with the new resolver. Keep it as a compatibility adapter until all call sites migrate.
7. Copy current CI/TG rules into the new pack format and prove that the existing test cases resolve to the same rule IDs and results.

**Important:** do not make a mutable database row the only source of legal rules. Published packs must be immutable and content-addressed. A tenant can upgrade to a new pack version, but historic documents continue to reference the version used when they were processed.

**Exit gate:** CI/TG behaviour is unchanged under the adapter; pack validation rejects invalid country, overlapping/ambiguous effective dates, missing required files, and unverified rules incorrectly marked as publishable.

### Phase 2 — Country coverage and tenant regime model

**Goal:** enable Senegal and represent Normal/SMT regime explicitly.

**Tasks**

1. Extend `CountryCode` in `core-accounting` and `ai-pipeline`, API DTOs, database constraints, tenant creation validation, OpenAPI, and frontend types to include `SN`.
2. Add additive migration(s) to permit `SN` in tenant country constraints. Preserve existing tenant rows and defaults.
3. Add tenant accounting configuration:
   - `country_pack_id`
   - `accounting_regime` (`SMT` or `NORMAL`)
   - optional regime effective date / CPA confirmation state
4. Resolve the country pack when creating a tenant. If a pack is absent or not published, tenant creation should fail with a clear validation error rather than defaulting to another country.
5. Add `sn-2026-v1` as draft data. Do not mark rates, filing deadlines, or e-invoicing obligations verified until a Senegal CPA has approved the current Finance Law / CGI references.
6. Add country-specific account mappings as pack data, not Rust `match` statements.
7. Implement regime threshold configuration per country and effective period. Use two consecutive completed fiscal years as the transition signal described in the specification; only create a recommendation, never change regime automatically.
8. Expose country, pack, and regime in tenant settings and UI. Make the selected pack visible and auditable.

**Compatibility requirement:** existing CI/TG tenants must be assigned a migration-safe default pack mapping. Do not rewrite historic entries or tax references.

**Exit gate:** create and operate a test tenant for each of TG, SN, and CI; verify that unsupported/unverified rules route to HITL.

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
   - `HT + TVA = TTC` within the specified 5 XOF tolerance;
   - line totals vs invoice totals;
   - date range and future dates;
   - currency XOF only in v1;
   - allowed printed VAT rates for the resolved pack;
   - identifier format checks (only after CPA-approved format rules are available);
   - FNE fields and FNE-vs-OCR amount comparison.
5. Introduce explicit extraction flags and field-level confidence. Keep the existing overall `confidence_bp`; do not remove it.
6. Keep original raw extraction JSON immutable. Store normalized v2 output as a new versioned record or add a new version column/record relation.
7. Add document subtype-specific prompt fragments loaded from the country pack. Keep common OCR instructions in the core prompt.
8. Add document handling for multi-page PDFs (invoice page and payment proof page remain separate logical documents), rotated/blurred photos, utility bills, handwritten-vs-printed amount mismatch, and rescan requests.
9. Add acquisition channel adapters incrementally. The current upload endpoint remains the reliable v1 channel. Email/WhatsApp/API connectors should enqueue the same normalized ingestion command; they must not implement separate accounting logic.

**Exit gate:** all existing v1 extraction fixtures still parse; new golden fixtures cover each required subtype; unreadable values remain null and trigger the expected flags.

### Phase 4 — Proposal workflow: policy-gated posting, HITL exceptions, and idempotency

**Goal:** turn extraction and account suggestions into a deterministic, auditable proposal workflow that automates routine cases while preserving human control over exceptions.

**Posting policy principle**

Use automation by default for predictable, low-risk bookkeeping, not human review by default. The policy evaluator must be deterministic, explainable, versioned, and conservative. It may return only three outcomes: `AUTO_POST` (all gates pass), `REQUIRES_HITL` (a human can resolve the uncertainty), or `BLOCKED` (a hard constraint prevents posting). Confidence is necessary but never sufficient: balanced-entry validation, account postability, tenant scope, duplicate checks, verified tax rules, and legal/cabinet hard stops remain mandatory. A cabinet may tighten the policy; it must not relax statutory or domain invariants.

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
2. Make proposal creation idempotent by `(tenant_id, document_id, extraction_version, pack_id, proposal_version)`.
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
8. **Implement a deterministic posting-policy evaluator** using the existing `hitl_policies.yaml` concepts and current code path. Evaluate confidence, amount, document type, tenant/cabinet settings, country-pack restrictions, duplicate flags, extraction/validation flags, account eligibility, tax-rule verification, and any hard-stop conditions. Return a decision plus reason codes; never let the model make this decision.
9. **Auto-post only when every required condition passes.** Start with a conservative allowlist of routine document types and low-risk scenarios. Require confidence at or above the configured threshold, amount within the configured limit, complete mandatory fields, balanced and postable lines, verified applicable tax rules, no unresolved duplicate, no material extraction warning, and no policy/legal hard stop. Apply stricter or disabled auto-posting defaults for new tenants and newly enabled country packs until validated.
10. **Route all other proposals to HITL.** Low confidence, high amount, ambiguous supplier/customer, unusual tax treatment, split/exception cases, missing evidence, uncertain account mapping, duplicate suspicion, or any hard-stop rule must create a review task. A reviewer can correct, approve, or reject; an override must record the reason and identity.
11. Reuse the current HITL correction and audit mechanisms. Extend the audit record to include original proposal, each field/line correction, reason in French, reviewer identity, timestamp, and pack version.
12. Both automatic posting and human approval must call the same existing balanced-entry validation and posting path inside one transaction. Rejection must preserve the proposal and source document. Correction must create a new proposal revision or explicit corrected snapshot, never overwrite the original AI proposal.
13. Ensure no model callback or untrusted request can directly set `POSTED`. The trusted application workflow must first evaluate the policy and then invoke the posting service; retain tenant authorization, database guards, idempotency, and audit events.

**Important migration strategy:** keep existing `journal_entries` and `hitl_tasks` tables. Add proposal tables and link them to existing records. Add policy decision, policy version, decision reason codes, and posting origin (`AUTO` or `HUMAN`) through additive migrations. Do not retroactively alter existing entries. Preserve current behaviour behind a compatibility adapter until the new evaluator is proven equivalent or intentionally changed.

**Exit gate:** tests prove that an eligible low-risk proposal auto-posts exactly once; proposals failing any one required condition enter HITL or are blocked; changing confidence/amount thresholds changes only the intended cases; a hard-stop can never be overridden by confidence; human approval and automatic posting use the same ledger validation; duplicate requests do not create duplicate ledger entries; correction/rejection and every decision are auditable.

### Phase 5 — Complete country VAT engine and period workflow

**Goal:** provide a deterministic VAT register and draft declaration, with CPA review and filing remaining manual in v1.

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
2. Model the SYSCOHADA VAT accounts separately:
   - input VAT: `4451`, `4452`, `4453`, `4454`;
   - output VAT: `4431`;
   - net payable: `4455`;
   - credit carried forward: `4456`.
3. Do not collapse the 445x accounts into one account or infer the VAT account from a free-form model output.
4. Implement eligibility as a deterministic decision with reason codes: invoice subtype, tax ID, supplier registration, FNE/RNE status, business purpose, excluded expense, and approved exemption evidence.
5. Add country-specific rule sets:
   - TG: standard/reduced/exempt rules and IFU conditions, only after CPA verification;
   - SN: NINEA conditions and applicable 18% / 10% / exempt rules, only after CPA verification;
   - CI: FNE/RNE requirements, 18% / 9% / exempt rules, exemptions, and any approved special cases.
6. Compute VAT per line using integer arithmetic and the agreed rounding policy. Persist the base, rate, tax amount, rule ID, and rounding result used.
7. Build a VAT period aggregate:
   - opening credit from prior period;
   - output VAT by 4431;
   - deductible VAT by 4451–4454;
   - exclusions and pending HITL items;
   - VAT payable 4455 or credit 4456;
   - purchase/sales HT reconciliation;
   - CI FNE totals vs ledger totals;
   - exception list and reviewer checklist.
8. Exclude pending/unapproved proposals from filed-period totals. A CPA may inspect them, but they must not silently affect the declaration.
9. Add period locking/versioning so that a finalized declaration is reproducible. Corrections after lock should create an amended period or adjustment, not mutate the closed snapshot.
10. Expose `GET /tenants/{tenant_id}/vat/periods`, `POST .../vat/periods`, `GET .../vat/periods/{period_id}`, and a CPA-reviewed draft/export endpoint. Keep exact routes aligned with the API naming conventions and OpenAPI.
11. Filing remains manual in v1. Export a country-specific draft/checklist; do not automate portal submission.

**Exit gate:** deterministic unit tests for payable/credit cases, avoirs, excluded VAT, prior credit, rounding tolerance, unverified rules, and ledger-to-return reconciliation for all three country packs.

### Phase 6 — FNE/RNE outbound integration for Côte d'Ivoire

**Goal:** implement FNE certification as a separate outbound workflow, not as a side effect of ledger posting.

**Tasks**

1. Create an `EInvoiceProvider` port in the application layer. The DGI implementation is an adapter; core accounting does not call HTTP.
2. Model outbound invoice lifecycle separately:
   - `DRAFT`
   - `READY_FOR_CERTIFICATION`
   - `PENDING_FNE`
   - `CERTIFIED`
   - `FAILED_REVIEW`
   - `CANCELLED` / `CREDIT_NOTE_REQUIRED` as legally appropriate after CPA validation.
3. Persist an idempotency key and outbound request hash. A retry must not create a second fiscal invoice.
4. Store the complete certification evidence: FNE/RNE reference, NCC, QR-verifiable token, certification timestamp, provider response, response hash, provider request ID, and sticker/credit balance metadata where returned.
5. Use a durable queue and retry policy. On provider outage, leave the invoice `PENDING_FNE`; do not represent it as certified and do not permit delivery.
6. Handle DGI duplicate responses by retrieving the existing certified record where the API supports it. Invalid NIF/NCC must route to HITL; never guess and retry.
7. Track per-invoice FNE cost as a separate charge/expense according to CPA-approved accounting mapping. Do not treat it as VAT.
8. Keep RNE a distinct document type and flow; do not model it as an FNE with a nullable field.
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
5. Add a regime-transition recommendation after the relevant country-specific threshold is crossed for two consecutive years. Require CPA confirmation before changing the regime.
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
8. Export a deterministic archive (PDF/CSV/XLSX as appropriate) with a manifest and checksums. The exact DSF/filing formats remain country-specific and must be CPA-reviewed.
9. Keep full payroll engine, consolidation, multi-currency conversion, and non-specified country filings outside v1.

**Exit gate:** golden closing dossiers reconcile to the trial balance; totals are reproducible from immutable ledger snapshots; every output can be traced to source entries and documents.

### Phase 9 — Cabinet Pack and operational hardening

**Goal:** introduce controlled cabinet-level configuration only after the statutory country pack is stable.

**Tasks**

1. Add a cabinet pack overlay for internal chart preferences, account mappings, provision policy, HAO review policy, approval thresholds, and presentation labels.
2. Define explicit override scope. Cabinet configuration must never override a legal tax rate, filing deadline, or mandatory FNE rule.
3. On conflict, show both values and block the affected tax decision pending review.
4. Add configuration versioning and audit history.
5. Add operational observability: ingestion latency, extraction failures, queue age, pending HITL age, provider errors, FNE backlog, reconciliation backlog, VAT exceptions, and closing status.
6. Introduce tenant-level feature flags for Senegal, CI FNE, VAT period workflow, and closing.
7. Add retention, backup/restore, object storage, secrets, and incident procedures before production onboarding.

---

## 5. Data model evolution

Prefer additive tables and nullable references over reshaping the existing ledger schema.

| New/extended concept | Suggested persistence | Notes |
|---|---|---|
| Country pack | `country_packs` or immutable packaged files + registry | Unique `(country_code, pack_id, content_hash)`. Published versions immutable. |
| Tenant pack assignment | `tenants.country_pack_id` plus regime fields | Backfill CI/TG tenants explicitly. |
| Cabinet pack | `cabinet_packs`, `cabinet_pack_versions` | Overlay only; statutory country rules cannot be overridden. |
| Proposal | `accounting_proposals`, `accounting_proposal_revisions`, `proposal_lines` | Separate from posted journal entries. |
| Proposal rule evidence | `proposal_rule_evidence` | Rule IDs, pack hash, calculation inputs/outputs, reasons. |
| Extraction version | extend extraction metadata or add `extraction_revisions` | Preserve raw v1 payloads. |
| VAT period | `vat_periods`, `vat_period_lines`, `vat_period_snapshots` | Period lock and carry-forward reference. |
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

The current `/hitl/*` API may remain the reviewer-facing workflow while proposal APIs are introduced behind it. Avoid duplicating two independent approval engines. Decide whether `hitl_tasks` are the review-task projection of a proposal or whether the existing task aggregate remains canonical; document that decision before adding parallel tables.

For every new route:
- require the correct scope (`read`, `hitl`, or `admin`);
- derive tenant identity from the authenticated principal and validate path tenant equality;
- validate payloads server-side;
- return stable error codes;
- update `specs/openapi.json`;
- add API contract tests and generated frontend types.

### 6.2 Frontend sequence

Extend the existing React application; do not rebuild it.

1. **Country/tenant settings:** display country, selected pack version, regime, and pack readiness.
2. **Acquisition inbox:** list uploaded documents, processing state, extraction flags, and rescan/error states. Reuse upload and document status APIs.
3. **Proposal review:** show extracted values, source evidence, proposed journal lines, tax eligibility, rule provenance, candidate accounts, and all review reasons.
4. **HITL correction:** keep existing correction UX; add field-level extraction correction and a clear difference between AI proposal and human override.
5. **VAT workspace:** period summary, eligible/excluded invoices, 4431/445x breakdown, prior credit, reconciliation gaps, and CPA checklist.
6. **FNE workspace:** certification state, provider errors, pending queue, certified reference/NCC, and no-delivery warning until certified.
7. **Treasury:** extend current reconciliation page with provider-specific source labels, fees, cash, and closing balances.
8. **Closing workspace:** trial balance, statement previews, notes checklist, exceptions, evidence index, and export.

Use the current API client, React Query patterns, shared money utilities, and component system. Avoid direct database assumptions in the frontend. XOF display remains zero-decimal and must preserve integer precision.

---

## 7. Testing strategy and release gates

Testing is the principal safety mechanism for this migration.

### 7.1 Preserve existing regression suites

Keep all current Rust, SQLite/PostgreSQL guard, frontend, and API smoke tests. Every phase adds tests; none of the existing suites should be deleted or weakened to make a new phase pass.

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
- 100% of AI-created proposals pending HITL in v1.
- 0 unverified tax rules applied as final tax treatment.
- 0 duplicate postings from ingestion retries or provider retries.
- 100% tenant isolation tests pass.
- VAT totals reconcile to approved ledger totals within the agreed 5 XOF tolerance.
- Target at least 90% of HITL fields accepted without correction on the golden dossiers, as the country-pack spec proposes. Track field-level precision by country and document subtype; do not use a single aggregate score to hide a weak subtype.
- No country moves to pilot until its legal/tax pack has local CPA sign-off.

### 7.4 Release sequence

1. **Togo lab:** acquisition, classification, VAT draft, HITL, bank/Mobile Money reconciliation. Three cabinets as a controlled lab.
2. **Senegal pilot:** only after SN pack review; Wave reconciliation and ETAX-ready VAT export.
3. **Côte d'Ivoire pilot:** only after CI pack review; FNE/RNE certification and e-Impots-ready VAT export.
4. **Closing and audit pack:** enable after ledger, VAT, and reconciliation gates pass.
5. **Broader OHADA expansion:** do not add more countries until the first three packs are stable and the product has at least five paying cabinets, as stated in the specification.

---

## 8. Specific code-level recommendations

### 8.1 `core-accounting`

- Keep the crate free of database and HTTP dependencies.
- Keep `model.rs` as the canonical ledger type boundary.
- Extract tax and country-pack logic into explicit services with pack inputs.
- Keep `proposal.rs` pure. It should return a proposal or typed refusals, never persist or post.
- Keep `posting.rs` responsible for deterministic policy evaluation and posting artifact construction. Its application caller must evaluate the versioned posting policy: auto-post only eligible low-risk entries and route exceptions to HITL.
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
- Make ingestion and FNE jobs durable in production. The in-memory Tokio queue is suitable for local development but not for production work that must survive process restart.
- Do not let a client-supplied `country_code`, `pack_id`, `tax_rule_id`, or status override the authenticated tenant's configured context.

### 8.4 Migrations

- Continue numbered migrations; never edit applied files.
- Keep common schema changes in `migrations/` and engine-specific guards/indexes in `migrations/pg/` and `migrations/sqlite/`.
- Every new table is tenant-scoped and covered by cross-tenant negative tests.
- Add uniqueness constraints for proposal idempotency and provider idempotency.
- Keep the schema parity check mandatory in CI.

### 8.5 Frontend

- Keep current pages operational during rollout.
- Add new pages as feature slices, using existing API client and query patterns.
- Never compute VAT eligibility, posting eligibility, or account validity only in the browser.
- Present rule provenance and CPA verification state to reviewers.
- Clearly distinguish: extracted fact, AI suggestion, deterministic validation, human correction, and posted ledger result.

---

## 9. Decisions that need CPA or product-owner confirmation

These are not implementation details to guess.

1. SYSCOHADA account numbers and postability: confirm against the applicable guide d'application and approved account catalogue.
2. Togo reduced VAT scope, VAT registration thresholds, FEC timeline/requirements, withholding bases and filing deadlines.
3. Senegal reduced VAT scope, e-invoicing obligations/timeline, filing deadlines, NINEA format and VAT eligibility.
4. Côte d'Ivoire 9% VAT product list, FNE/RNE exemptions, precise deductibility consequences, NCC/NIF formats, FNE API contract, pricing and retry semantics.
5. SMT thresholds and regime qualification by activity and Finance Law year in each country.
6. VAT deductibility for specific excluded expenses, vehicles, penalties, bank fees, and supplier exemption categories.
7. HAO account usage and exception policy.
8. Cash receipt thresholds and evidence requirements.
9. Exact filing/export formats for OTR, DGID/ETAX, DGI/e-Impots, and financial statements.
10. Whether any cabinet-level policy may increase HITL requirements (yes) and which internal settings may be relaxed (never statutory/legal rules).

A rule remains `unverified` until the source, effective dates, CPA reviewer, and validation date are recorded. An unverified rule may be displayed as a draft but must not be used to calculate a final tax result.

---

## 10. What not to build yet

To protect delivery focus and reduce risk, defer:

- payroll calculation engine and payroll filing;
- automatic tax portal filing;
- unrestricted auto-posting that bypasses confidence thresholds, policy evaluation, deterministic validation, or audit;
- EUR conversion and multi-currency ledger;
- consolidated accounts;
- Benin/e-MECeF, Cameroon, DRC, Guinea, Comoros, or other country packs;
- generalized workflow/agent framework;
- replacing the current database or frontend stack;
- a full rewrite of the AI pipeline;
- a second parallel HITL engine.

These can be revisited after the first three country packs, proposal workflow, VAT period workflow, and reconciliation are stable in production.

---

## 11. First ten engineering tickets

The first implementation batch should be small and reviewable:

1. **ADR: policy-gated automatic posting** — reconcile the Country Pack v1 human-validation wording with the desired fatigue-reducing automation; obtain product/CPA sign-off; align `CLAUDE.md`, `hitl_policies.yaml`, `posting.rs` orchestration, tests, and the accepted specification.
2. **Baseline regression pipeline** — record all current Rust/frontend/migration checks and API contract snapshots.
3. **Country-pack manifest and validation types** — no database change yet.
4. **CI/TG compatibility adapter** — load current YAML through the new pack resolver and prove unchanged results.
5. **Pack provenance persistence** — additive columns/relations for pack ID, version, and content hash on extraction/proposal records.
6. **SN country support** — domain/API/schema/DB/frontend support behind a disabled-by-default feature flag; no unverified SN tax rules enabled.
7. **Extraction schema v2** — add country-pack fields and versioned prompt fragments while retaining v1 parsing.
8. **Proposal aggregate and idempotency** — persist proposal separately from journal entries; link current HITL workflow.
9. **Posting-policy and HITL integration** — eligible proposals auto-post through the existing balanced-entry and audit transaction; ineligible proposals require human approval through that same posting path.
10. **VAT period MVP for TG** — aggregate approved ledger lines and produce a draft with 4431/445x breakdown, exclusions, prior credit, and reconciliation evidence.

Do not start FNE API integration, full statements, or cabinet overlays until these ten tickets are complete and regression gates remain green.

---

## 12. Definition of done

The architecture is ready for the first Togo cabinet pilot when:

- a tenant is bound to an immutable, CPA-reviewed `tg-2026-v1` pack;
- documents can be ingested and extracted using the pack's versioned schema and prompts;
- all amounts and identifiers are validated deterministically;
- the system creates a balanced, traceable proposal and evaluates it against a versioned deterministic posting policy;
- eligible routine proposals are auto-posted exactly once and audited; exceptions require human review, and all human approvals/overrides are audited;
- purchase classification and VAT eligibility use only verified pack rules;
- VAT period totals reconcile to approved ledger entries;
- bank/Mobile Money statements reconcile with separate fees and balance checks;
- source documents, extraction, proposal, review, posting, and VAT calculation are linked end-to-end;
- all existing and new tests pass on SQLite and PostgreSQL;
- no unverified rule can silently become a final tax decision.

The architecture is ready for Senegal and Côte d'Ivoire only when their own pack versions, legal verification, fixtures, and country-specific acceptance gates are complete.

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
- `migrations/`
- `frontend/src/features/invoices/`
- `frontend/src/features/reconciliation/`
- `frontend/src/features/settings/`
- `tests/` and `frontend/tests/`

**Primary product requirements:** attached `Xfactur-Country-Pack-TG-SN-CI.md` (v1.0, 3 December 2026).  
**Repository architecture contract:** `frontend/FRONTEND.md`, reconciled against the current `main` tree rather than its historical “no frontend/no upload endpoint” snapshot.
