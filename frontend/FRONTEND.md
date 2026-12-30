# FRONTEND.md — Architecture & Engineering Specification (ADAPTED)

> **SPEC ONLY — no frontend code yet.** This file is the adapted specification.
> It was saved to the repo first, before any frontend code, so the API contract
> can be built against the real backend instead of the assumptions in the
> original draft. Do not scaffold `frontend/src/*` from this file until
> Phase 1 (Section 8) is done.
>
> - Adapted: 2026-12-10, against `main` at `82c1aeeb` (PR #33 api-server
>   merged, PR #34 FRONTEND.md merged). Updated 2026-12-10 for #47.
> - Original draft: React 19 + Vite accounting / OCR / AI-copilot workspace.
>   Its vision and structure are kept below; every place the backend differs
>   is marked **[ADAPTED]** and explained in Section 0.
> - Merged: PR #33 — tenant-scoped HITL API server (`crates/api-server`,
>   fixes #27) is on `main`. Its merged form is the reference for the
>   HITL endpoints in §7.4. Auth is still minimal (cf. #35).

---

## 0. Backend reality — 2026-12-10

Read this section first. Everything after it is conditional on it.

### 0.1 What actually exists on `main`

| Layer | Actual state (verified 2026-12-10) |
| :--- | :--- |
| Repo | `yawo/ohada`, private, Rust workspace (`Cargo.toml`: `members = ["crates/*"]`) |
| Crates | `core-accounting` (domain rules, no I/O), `ai-pipeline` (Jev + Gemini + BGE-M3), `api-server` (Axum HITL API, PR #33 merged). |
| HTTP server | Axum server exists for HITL only (`crates/api-server`, PR #33 merged): list/count/inspect HITL tasks, approve/correct/reject. No utoipa/OpenAPI yet (cf. #42), no other routes, auth still minimal (cf. #35). |
| Database | PostgreSQL 17 + pgvector (prod), SQLite + sqlite-vec (dev). Migrations in `migrations/` (common `0001`, `0003`, `0007`, `0008` + engine-specific `pg/` and `sqlite/` `0002`, `0004`, `0005`, `0006`, `0007`). Runner: `scripts/migrate.py`, parity check `make check-migrations`. CI: `ci.yml` (fmt, clippy `-D warnings`, `cargo test`), `migrations.yml`, `database-guards.yml` — all green on `main`. |
| Money | `Xof(i64)` — signed integer FCFA, **0 decimals, never float** (`crates/core-accounting/src/model.rs`). DB: `BIGINT`. |
| Confidence | `ConfidenceBp(u16)` — basis points, integer `0..=10000` (`8500` = 0.85). DB: `INTEGER confidence_bp`. No floats anywhere. |
| Tax rates | Basis points in `specs/tax_rules_ci.yaml` / `tax_rules_tg.yaml` (e.g. VAT `1800` = 18%). Rates come from those files via `tax_rule_id`; the LLM never chooses a rate or an account. |
| AI pipeline | Jev triage (`Choice` + `Noul`) → Gemini Flash/Pro extraction (Structured Outputs, `specs/schemas/extraction.schema.json` v1) → BGE-M3 embeddings (1024 dims, `specs/runtime.yaml`) Top-5 candidates → Jev `Choice` + `Score` imputation (`specs/schemas/imputation.schema.json`). Copilot en lecture (#221) : `POST /tenants/{id}/copilot/query`, requête/réponse sans streaming, sept lecteurs fermés exécutés par le serveur, réponses sourcées ou refusées, plafond quotidien par dossier, fermé par défaut. |
| Queue | `JobQueue` trait (`ports.rs`); Tokio mpsc in memory locally, Redis in prod. No job-status endpoint yet. |
| Ingest channels | WhatsApp, Email, Upload, bank statement, Mobile Money statement (`source_documents.channel`). Files are referenced by `storage_uri` + `sha256` dedup; there is **no upload endpoint yet** and no file-serving endpoint. |
| Tenants | `tenants` table (`country_code` `CI`/`TG`, `currency = 'XOF'`, per-tenant `hitl_amount_threshold_xof` default `1_000_000`, `hitl_confidence_threshold_bp` default `8500`, `reconciliation_date_window_days` default `3`). Every domain table carries `tenant_id` with composite foreign keys. **There is no users table, no login, no auth.** Tenant identity must be established by the API server (Phase 1 decision, cf. #35). |
| Journals | `journal_codes` seeded from `specs/journal_codes.yaml` (HA, VE, BQ, CA, OD, AN, MM — source secondary, `verified: false`). Kinds: `PURCHASES`, `SALES`, `BANK`, `CASH`, `MOBILE_MONEY`, `MISC`, `OPENING`. |
| Accounts | `accounts` seeded from `specs/syscohada_accounts.json` (`verified: false` — provisional examples only, expert-comptable validation required before production). Classes 1–9, `is_postable` flag. |

### 0.2 Assumption in the original spec vs. actual backend vs. decision

| # | Original assumption | Actual backend | Decision |
| :--- | :--- | :--- | :--- |
| 1 | Axum + PostgreSQL backend exists | `api-server` crate exists on `main` (PR #33 merged): Axum HITL endpoints only. No utoipa/OpenAPI yet (cf. #42). | **Do not build the frontend API client yet.** Define the contract first (Section 7, Phase 1). Frontend scaffold is Phase 2. |
| 2 | `utoipa` OpenAPI spec exists; generate client with `openapi-typescript` | No OpenAPI spec, no utoipa. | `src/api/` stays a placeholder until #42 ships utoipa. CI gate in §6.2 cannot run until then; add it in Phase 1, not now. |
| 3 | Money as `$540.00`, 2 decimals, `decimal.js` `ROUND_HALF_UP` to 2 dp | `Xof(i64)`, 0 decimals, FCFA. DB `BIGINT`, JSON `xof` = integer. `$` is the wrong currency; 2 dp is the wrong scale. | **XOF, 0 decimals.** `decimal.js` kept, but scale 0; display `54 000 XOF`, never `$540.00`. Formula results must be integers (round to whole XOF). See §4. |
| 4 | Money arrives as JSON strings | `Xof(pub i64)` serializes with serde as a JSON **number**, not a string. | **DECIDED (cf. #42):** api-server DTOs serialize XOF as **string** (`"54000"`) so the frontend parses to `Decimal` without precision risk. The DTO change lands in #42. |
| 5 | Auth / multi-tenant login assumed | Tenant isolation is DB-level only (composite FKs, `tenant_id` everywhere). No users, no auth, no tenant picker. | Frontend must not invent a login screen. Auth + tenant resolution is a Phase 1 decision (see §7.1). Until then, no login UI. |
| 6 | AI chat streams tokens (Vercel AI SDK / SSE) | L'IA d'ingestion est batch : triage → extraction → imputation → décision HITL déterministe. Le Copilot (#221) est un endpoint requête/réponse sourcé, sans SSE ni streaming : le modèle demande au plus 3 lectures parmi 7 lecteurs fermés exécutés par le serveur, deux appels au plus, aucun montant produit par le modèle, plafond quotidien par dossier, fermé par défaut. | **Tranché (#221)** : pas de Vercel AI SDK, pas de SSE. Tiroir Cmd/Ctrl+K ou I (§5.D), lecture seule ; les cartes d'action HITL sont livrées en #222 (§5.D). |
| 7 | OCR viewer highlights `(x, y, w, h)` bounding boxes per field | **No bbox fields anywhere.** `extraction.schema.json` v1 and `statement_extraction.schema.json` carry only values + `confidence_bp` per field/line + `quality.flags`. Gemini is not asked for coordinates. | **DECIDED (cf. #42): bbox deferred to extraction schema v2; viewer stays values-only.** OCR viewer can show the document + extracted values, but **no synchronized bbox highlight** until schema v2 adds coordinates. Do not build the canvas overlay now. |
| 8 | Reconciliation matches ranked by "AI confidence" | Deterministic rules only (`reconciliation.rs`): `SAME_REFERENCE` (10000 bp), `AMOUNT_DATE` (9000 bp), `MOBILE_MONEY_SPLIT` (8000 bp); window 3 days default (tenant-configurable 0–365). Only `POSTED` entries are candidates. Scores are integers, not model probabilities. | Show `rule_applied` + integer score (bp → %). No "AI confidence" label on matches; they are rule scores. |
| 9 | Spreadsheet formulas on any range (`=SUM`, `=IF`, `=ROUND`) | No formula engine in the backend; formulas are a frontend-only convenience. Amounts must still land as integer XOF. | Keep SheetXL formulas (§4) but constrain: results rounded to whole XOF; a formula that yields fractions is invalid for posting. |
| 10 | "Post Journal" as a free user action | Posting is a deterministic backend decision (`posting.rs`): balanced (≥2 lines, amounts >0, known postable accounts, debit == credit), journal-route validation, HITL routing (confidence < threshold **or** any `BLOCKING` reason → `PENDING_HITL`). `POSTED` entries are **immutable** — corrections only via reversal (`reverses_entry_id`), never `UPDATE`/`DELETE` (DB guards). | The frontend never posts directly. It submits a draft; the backend decides `POSTED` vs `PENDING_HITL`. The UI must show that decision and, for `POSTED`, offer "reverse" (extourne), never "edit/delete". |

### 0.3 Domain types the frontend must mirror exactly

From `crates/core-accounting/src/model.rs`, `posting.rs`, `reconciliation.rs`:

| Type | Shape (backend) | Frontend rule |
| :--- | :--- | :--- |
| `Xof` | `i64`, FCFA, 0 decimals | `Decimal`, scale 0. Serialize as string (decided, cf. #42). Never `number` arithmetic, never `float`. |
| `ConfidenceBp` | `u16`, `0..=10000` | Integer bp; display `% = bp / 100`. Threshold default `8500`. Amber below threshold. |
| `EntryStatus` | `DRAFT` \| `PENDING_HITL` \| `POSTED` \| `REJECTED` | Exact enum, `SCREAMING_SNAKE_CASE`. |
| `JournalLine` | `{line_no: u32, account: string, side: DEBIT\|CREDIT, amount: Xof (>0), role: LineRole, third_party_id?, label?, tax_rule_id?}` | One of `debit`/`credit` is >0, the other 0 (DB `CHECK`). `amount` strictly positive; direction lives in `side`. |
| `LineRole` | `PRINCIPAL` \| `VAT_INPUT` \| `VAT_OUTPUT` \| `WITHHOLDING` \| `MOBILE_MONEY_FEE` \| `THIRD_PARTY` \| `OTHER` | Exact enum. MM fee is its own line on `631*` (`6317`), principal on `55x`, never merged. |
| `HitlReasonCode` | `LOW_CONFIDENCE` \| `MISSING_E_INVOICE` \| `SUPPLIER_UNKNOWN_NO_TAX_ID` \| `TAX_ATTESTATION_EXPIRED` \| `AMOUNT_OVER_THRESHOLD` \| `UNVERIFIED_TAX_RULE` \| `ACCOUNT_NOT_IN_CANDIDATES` \| `PROPOSAL_UNBALANCED` \| `MOBILE_MONEY_SPLIT_UNCERTAIN` \| `EXTRACTION_INCONSISTENT` | Exact enum. `severity`: `BLOCKING` \| `WARNING`. A `BLOCKING` reason forces HITL even at 99% confidence. |
| `JournalEntryDraft` | `{id, tenant_id, journal_code, entry_date: "YYYY-MM-DD", description, document_id?, reverses_entry_id?, confidence?, lines: JournalLine[]}` | `entry_date` is a date string, not a timestamp. |
| `CountryCode` | `CI` \| `TG` | Drives tax rules + e-invoice rules (FNE/RNE in CI, FEC in TG). Never free text. |
| `HitlTask` | `{id, tenant_id, entry_id, document_id?, status: OPEN\|APPROVED\|CORRECTED\|REJECTED, assigned_to?, resolved_by?, resolved_at?, resolution_note?}` | `OPEN` ⇔ `resolved_at IS NULL`. |
| `StatementLine` | `{id, financial_account_id, line_no, value_date, label, amount_xof: i64 (signed, ≠0), balance_after_xof?, counterparty?, bank_ref?, is_fee: bool, match_status: UNMATCHED\|SUGGESTED\|MATCHED\|IGNORED, matched_entry_id?}` | Signed amount: `>0` receipt, `<0` payment. `is_fee` lines are separate, never merged into principal. |
| `MatchSuggestion` | `{statement_line_id, candidate_entry_id, score: 0..10000, rule: SAME_REFERENCE\|AMOUNT_DATE\|MOBILE_MONEY_SPLIT}` | Score is a rule score, not AI confidence. |
| `FinancialAccount` | `{id, kind: BANK\|MOBILE_MONEY, label, mm_operator?, external_ref?, ledger_account_code (52x bank / 55x MM), journal_code}` | `kind = MOBILE_MONEY` ⇔ `mm_operator` present. Ledger prefix enforced by DB `CHECK`. |
| `SourceDocument` | `{id, channel: WHATSAPP\|EMAIL\|UPLOAD\|BANK_STATEMENT\|MOBILE_MONEY_STATEMENT, storage_uri, sha256, mime_type, doc_type?, triage_status: RECEIVED\|ACCEPTED\|IGNORED, complexity?: SIMPLE\|COMPLEX, mm_operator?}` | `sha256` dedup per tenant. No file bytes in the API payload — serving is TBD (Phase 1). |
| `Extraction` (v1) | `payload_json` per `extraction.schema.json`: supplier `{name, tax_id, tax_id_kind, confidence_bp}`, document `{number, issue_date, confidence_bp}`, lines `{line_ref, description, amount_ht, vat_rate_printed_pct, vat_amount, amount_ttc, confidence_bp}`, totals `{total_ht, total_vat, total_ttc, arithmetic_consistent}`, `e_invoice {kind: FNE\|RNE\|FEC\|NONE\|UNREADABLE, qr_code_present, ...}`, `tg_tax_attestation {status, expiry_date?}`, `mobile_money {is_mobile_money, operator?, principal_amount?, operator_fee_amount?}`, `quality {overall_confidence_bp, flags[]}` | All amounts integer XOF or `null`. `vat_rate_printed_pct` is information only — the applicable rate comes from the tax engine, never from the printed rate. **No bbox/coordinate fields.** |
| `Imputation` (v1) | `imputation.schema.json`: decisions `{line_ref, selected_account (one of Top-5 or null), candidate_rank 1..5, confidence_bp, rationale ≤400 chars}`, `overall_confidence_bp`, `tax_risk_flags[]`, `needs_human_review` | Selected account must be in the Top-5 (enforced in Rust). `null` ⇒ human review. |
| Tax rules | `specs/tax_rules_{ci,tg}.yaml`, `rate_bp` (e.g. `1800`), `verified: true/false`, `effective_from/to` | Never hard-code a rate in the frontend. Show `tax_rule_id` + `verified` state; unverified rules force HITL (`UNVERIFIED_TAX_RULE`, `BLOCKING`). Several rules are still `[À VÉRIFIER]` (CI reduced VAT 9% product list, TG FEC calendar, TG withholding base). |

### 0.4 Tables the frontend will need (via API, never direct SQL)

`tenants`, `journal_codes`, `accounts`, `third_parties`, `source_documents`,
`extractions`, `journal_entries`, `journal_lines`, `imputation_runs`,
`hitl_tasks`, `hitl_reasons`, `exemption_traces`, `audit_log`,
`financial_accounts`, `statement_lines`, `match_suggestions`.
Full columns: `migrations/0001_ledger.sql`, `migrations/0003_money_routing.sql`,
`migrations/0007_reconciliation.sql`, `migrations/0008_extraction_confidence.sql`
(+ engine guards in `migrations/pg/` and `migrations/sqlite/`).
IDs are `TEXT` (UUIDs generated by the application); dates are `TEXT`
(`YYYY-MM-DD` for entry/value dates, ISO-8601 UTC for timestamps); JSON is
stored as `TEXT`, not JSONB.

### 0.5 What PR #33 (merged) defines

PR #33 "Add tenant-scoped HITL API server" (branch
`copilot/create-api-server-for-hitl-validation`, fixes #27, +2412/−30, 5 files)
adds the first `crates/api-server` (Axum): list/count open HITL tasks, inspect
extraction / imputation / reasons / lines, approve / correct / reject, tenant
isolation + `audit_log` per action, correction of a `POSTED` entry via reversal
+ replacement, and an internal broadcast hook + count endpoint for polling new
pending tasks. **The merged contract is the reference.** Phase 1 starts
from PR #33's merged shape, not from this spec's proposed paths (§7) —
if they differ, PR #33 wins and this file is updated.

### 0.6 Gaps that must close before frontend code (summary)

1. HTTP server exists for HITL only (PR #33, merged); no OpenAPI spec yet (cf. #42).
2. No auth, no users, no tenant resolution (cf. #35).
3. No upload / file-serving endpoints (`storage_uri` is opaque) — ingestion: #36; file-serving + settings: #45.
4. No OCR bounding boxes in extraction schema v1 — deferred to schema v2 (cf. #42).
5. No streaming endpoint for the copilot (request/response only, #221).
6. XOF DTO decision taken: string (cf. #42).
7. Tax catalog + journal codes partly unverified (`verified: false`) — validation dossier: #40.

---

## 1. Overview & Design Philosophy

This frontend is a high-precision, low-friction accounting, OCR verification, and AI copilot workspace designed for **non-technical entrepreneurs and CPAs**.

* **Primary Backend:** Rust (`Axum`) + `PostgreSQL` — **[ADAPTED]** Axum is planned, not built; see §0.1/§0.5. The frontend talks only to the api-server contract in §7, never to the crates or the database directly.
* **Core UX Principles:**
  * **Zero-Friction Data Entry:** Keyboard-first navigation (`Tab`, `Enter`, Arrow keys) mirroring Excel muscle memory.
  * **Financial Accuracy:** Exact integer arithmetic on the client (XOF, 0 decimals — **[ADAPTED]** from "$ / 2 decimals"); strict double-entry validation before server mutation. The server re-validates everything (`BalancedEntry` + DB guards); client validation is UX, not authority.
  * **Contextual AI & OCR:** Side-by-side document inspection and a persistent AI drawer that understands the user's active screen — **[ADAPTED]** le tiroir Copilot en lecture est livré (#221, §0.2 #6, §5.D); the document side shows extracted values, not bbox highlights, until schema v2 (§0.2 #7).

---

## 2. Core Tech Stack

| Layer | Technology | License | Purpose |
| :--- | :--- | :--- | :--- |
| **Framework** | React 19 + TypeScript + Vite | MIT | Fast SPA build, strict static typing, instant HMR. |
| **Styling & UI** | Tailwind CSS + shadcn/ui (Radix) | MIT | Accessible, enterprise-grade components & forms. |
| **Data Grids** | `@tanstack/react-table` + `@tanstack/react-virtual` | MIT | Headless ledger, reconciliation, and journal grids with 60fps row virtualization. |
| **Formula Engine** | `@sheetxl/formulas` + `@sheetxl/primitives` | MIT | TypeScript Excel formula evaluation (`=SUM`, `=IF`, `=ROUND`) on ranges/cells. |
| **Spreadsheet IO** | `@sheetxl/io` | MIT | Client-side CSV/JSON/SXL parsing & export *(Note: `@sheetxl/sdk` is Commercial—see Section 4)*. |
| **Server State** | `@tanstack/react-query` | MIT | Caching, optimistic updates, and background syncing with Axum. |
| **API Client** | `openapi-typescript` + `openapi-fetch` | MIT | Auto-generated type-safe client from Axum `utoipa` OpenAPI specs. **[ADAPTED]** Only after Phase 1 ships utoipa (§7); until then `src/api/` is a hand-written placeholder typed from §0.3. |
| **Forms & Schema** | `react-hook-form` + `zod` | MIT | Client-side accounting rule validation (e.g., Debit == Credit). Zod schemas must mirror §0.3 exactly (XOF integer, bp integer, enums). |
| **Precision Math** | `decimal.js` | MIT | Arbitrary-precision decimal arithmetic (prevents IEEE 754 float drift). **[ADAPTED]** Scale **0** for XOF (§4). |
| **OCR Viewer** | `react-pdf` + HTML5 Canvas overlay | MIT | Rendering PDFs/receipts with interactive OCR bounding-box highlights. **[ADAPTED]** Viewer first, overlay later: no bbox data exists yet (§0.2 #7). Do not build the overlay in Phase 2. |
| **AI Chat** | Requête/réponse typée (`openapi-fetch`), aucun SDK de chat | — | Copilot en lecture (#221) : tiroir Cmd/Ctrl+K ou I, figures et citations rendues par l'interface, refus nommés. Pas de streaming (§0.2 #6). |

---

## 3. Directory Structure

```text
frontend/
├── src/
│   ├── api/                  # Auto-generated OpenAPI types & fetch client (from Axum utoipa)
│   │                         # [ADAPTED] Placeholder until Phase 1: hand-written types from §0.3,
│   │                         # marked TODO(api-server). No generated code yet.
│   ├── components/
│   │   ├── ui/               # shadcn/ui primitives (Button, Dialog, Command, Popover, etc.)
│   │   ├── grid/             # Reusable TanStack Table wrappers, editable cells, formula bar
│   │   ├── ocr/              # Split-screen PDF/image viewer + bounding box highlighter
│   │   │                     # [ADAPTED] Viewer in Phase 2; highlighter only after schema v2.
│   │   └── copilot/          # Collapsible AI drawer, citation pills, action confirmation cards
│   │                         # Copilot en lecture (#221) + cartes d'action HITL (#222).
│   ├── features/
│   │   ├── ledger/           # General Ledger & Journal Entry creation
│   │   ├── reconciliation/   # Split-screen Bank Feed <-> Ledger matching
│   │   └── invoices/         # OCR extraction review & approval workflow
│   ├── lib/
│   │   ├── formulas/         # @sheetxl/formulas adapter, coordinate mapper, dependency tracker
│   │   ├── money.ts          # decimal.js formatting, currency rounding, tax helpers
│   │   │                     # [ADAPTED] XOF, scale 0, integer only (§4).
│   │   └── utils.ts          # Tailwind class mergers & keyboard shortcut helpers
│   └── App.tsx
```

---

## 4. Formula & Spreadsheet Architecture (`@sheetxl/*`)

### Licensing Boundary (Important)
* **Use (`MIT`):** `@sheetxl/formulas`, `@sheetxl/primitives`, and `@sheetxl/io` are permissively licensed under **MIT** and safe for proprietary SaaS without commercial fees.
* **Avoid (`Commercial`):** `@sheetxl/sdk`, `@sheetxl/studio-*`, and `@sheetxl/io-xlsx` require a **Commercial license**. Do **not** import `@sheetxl/sdk` unless a commercial license is procured. Instead, pair `@sheetxl/formulas` directly with **TanStack Table**.

### Dual-Value Cell Architecture — [ADAPTED] XOF, 0 decimals
Every editable numeric cell in TanStack Table maintains two states:
1. `rawInput: string` — What the user typed (e.g., `"=B2 * 1.20"` or `"45000"`).
2. `computedValue: Decimal` — The evaluated, rounded financial figure (`54000` XOF).

**Lifecycle:**
* **On Focus (`Edit Mode`):** Cell renders an `<input>` populated with `rawInput`.
* **On Blur / `Enter` (`View Mode`):**
  * If `rawInput` starts with `=`, evaluate via `@sheetxl/formulas` using `@sheetxl/primitives` `IRange` vectors mapped from TanStack row/column indices.
  * Pass the result through `decimal.js` (`ROUND_HALF_UP`, **0 decimal places for XOF** — a fractional result is invalid for posting and must be flagged, not silently kept).
  * Display formatted currency (`54 000 XOF`); show a subtle corner indicator if the cell contains a formula.
* **Persistence:** Send **both** `computed_amount` (XOF integer, preferably as a string — see §0.2 #4) and optional `formula_expression` (for auditability and re-editing) to Axum. The backend stores the integer; the formula is audit metadata only and is never re-executed server-side.

---

## 5. Core Domain Workflows & UX Patterns

### A. Accounting Grids (General Ledger & Journal Entries)
* **Keyboard Navigation:** Custom `onKeyDown` grid handler supporting `ArrowUp/Down/Left/Right` between cells, `Enter` to commit & move down, `Tab` to move right, and `Escape` to revert edits.
* **Pinned Footer Summary:** Sticky bottom row displaying live `Total Debits`, `Total Credits`, and `Out of Balance` delta — all integer XOF. Disable the "Post Journal" button until `Delta === 0`. **[ADAPTED]** "Post" submits a **draft**; the backend decides `POSTED` vs `PENDING_HITL` (§0.2 #10). The UI must then show the decision, the `HitlReason`s if any, and never offer edit/delete on a `POSTED` entry — only reversal (extourne).
* **Validation before submit (client mirror of `BalancedEntry`):** ≥2 lines, every amount >0 integer XOF, every account in the catalog and `is_postable`, `tax_rule_id` only from the loaded tax rules, debit total == credit total. The server is the authority; client errors must quote the same rule names.
* **Virtualization:** Use `@tanstack/react-virtual` so ledgers with 50,000+ rows scroll smoothly without DOM bloat.

### B. Bank Reconciliation (Split-Screen)
* **Left Pane:** Unreconciled bank feed lines (`statement_lines`: Date, Payee, Amount — signed XOF, `match_status`).
* **Right Pane:** Suggested ledger matches ranked by **rule score** (bp integer, §0.3) with the `rule_applied` shown (`SAME_REFERENCE` 10000 / `AMOUNT_DATE` 9000 / `MOBILE_MONEY_SPLIT` 8000). **[ADAPTED]** Do not label these "AI confidence".
* **Actions:** 1-click **Match**, **Create Rule**, or **Split Transaction** (inline expandable sub-rows powered by TanStack Table's `getSubRows`). A Mobile Money split is always principal (`55x`) + fee (`6317`) as separate lines, never merged. Only `POSTED` entries are match candidates.
* **Window:** Reconciliation window is tenant-configurable (default 3 days, 0–365); surface it in settings, don't hard-code it.

### C. AI-Driven OCR Verification
* **Document + values, no bbox yet:** Show the PDF/image next to the extracted fields from `extraction.schema.json` v1 (supplier, document number/date, lines HT/TVA/TTC, e-invoice evidence, TG attestation, MM principal/fee, quality flags). **[ADAPTED]** Synchronized hover/focus bbox highlighting is **not buildable** — the extraction carries no coordinates (§0.2 #7). Keep the field↔document layout so the overlay can be added when schema v2 lands; do not fake coordinates.
* **Confidence Indicators:** Cells below the tenant threshold (default `8500` bp = 0.85) render with an amber border so CPAs only review uncertain fields. Confidence is per-field `confidence_bp` (integer), plus `quality.overall_confidence_bp` and `quality.flags` (`BLURRY`, `CROPPED`, …). Show the `e_invoice` evidence string and the TG attestation status explicitly — they are `BLOCKING` HITL reasons, not cosmetic metadata.
* **Arithmetic check:** Show `totals.arithmetic_consistent` (recomputed by Rust, which is authoritative). `HT + TVA != TTC` is `EXTRACTION_INCONSISTENT` → HITL.

### D. Copilot en lecture et cartes d'action HITL (#221, #222, #228, #231)
* **Tiroir (`Cmd/Ctrl + K` ou `Cmd/Ctrl + I`) :** jamais de route dédiée, aucune entrée de menu. Échap et clic extérieur ferment, le focus revient au bouton de l'en-tête. Bouton grisé tant que `copilot_enabled` (`GET /me`) est faux ou que `/me` n'a pas répondu.
* **Contexte injecté :** route courante, `entity_type`/`entity_id` quand l'écran en a une, `period` publiée par l'écran à période de travail (#231 : États, TVA, compte de résultat et notes/flux en période libre, bilan en date d'arrêté ; mois complet `YYYY-MM` ou date, intervalle partiel jamais arrondi, mode exercice sans période inventée, purgée au démontage et à la bascule de dossier), `selected_ids` seulement quand l'écran a une sélection — aucun identifiant inventé. Le tenant vient de la session (`/me`), jamais du corps ; le tiroir se ferme et le fil est purgé sur bascule de dossier.
* **Lecture seule, cartes d'action (#222) :** une question, une réponse en une fois (« Lecture du dossier… », bouton Annuler, aucun faux streaming). Le modèle demande au plus 3 lectures parmi 7 lecteurs fermés exécutés par le serveur ; il ne lit jamais la base et n'écrit jamais. Une réponse peut porter **une** carte d'action HITL (`action_proposal` : tâche, lignes/montants/motifs/`policy_id`/seuils lus côté serveur, justification du modèle étiquetée suggestion) ; le front ne comptabilise jamais directement — Approuver/Rejeter appellent les mutations HITL existantes de `/invoices`, Corriger ouvre le formulaire de correction existant prérempli avec les lignes de la tâche (aucune ligne du modèle). Carte inéligible (motif `BLOCKING`, dossier bloqué, tâche résolue) : boutons désactivés, raison affichée. Scope `read` seul : carte annoncée non exécutable, le clic reçoit le 403 de la route HITL affiché en clair. Après succès : carte « fait », invalidation file/compteur HITL, grand livre et états ; erreurs 403/409 affichées telles quelles, jamais un succès supposé.
* **Réponse sourcée :** markdown sans montant libre, `figures` rendues en tableau court (valeur XOF formatée en `Decimal` échelle 0, jamais recalculée côté front), citations en pastilles cliquables vers l'écran et l'entité cités. Refus et erreurs nommés affichés en clair, compteur `used_today / limit_today` visible. Les extraits du dossier partent chez Gemini : écrit en clair sous le champ de saisie.
* **Relance et résumé des lectures (#224, #228, #231) :** une lecture `balance`/`etats` sans bornes est complétée côté serveur depuis la période publiée de l'écran avant validation (audit `params_completed_from_context`) ; si le tour 1 cite une source non fournie sans lire, ou si toutes les lectures demandées sont refusées, le serveur relance une fois (deux appels au plus, `relaunched` additif) et synthétise la réponse sourcée depuis les lectures exécutées ; les formes usuelles de période sont normalisées côté serveur avant validation. Le tiroir affiche sous la réponse ou le refus un résumé discret dépliable des sources (paramètres exécutés) et lectures refusées avec motif et paramètres demandés (ex. « 1 lecture : balance (3 lignes) · 1 lecture refusée : balance (invalid_params) : period=2026-12 »), rien quand les deux listes sont vides.

---

## 6. Critical Engineering Guardrails

1. **Never Use JS `number` for Money:** All monetary values arriving from Axum JSON APIs must be serialized as strings (e.g., `"54000"` — **[ADAPTED]** XOF integer string, decided in §0.2 #4 (cf. #42)), parsed into `Decimal` instances at scale 0, and serialized back to strings on `POST`/`PATCH`. Never `f32`/`f64`, never `number` arithmetic. Confidence and tax rates are integers too (bp), never floats.
2. **End-to-End Type Sync:** Run `cargo test` (or `utoipa` CLI) in CI to regenerate `src/api/schema.d.ts`. Frontend builds must fail if Rust DTOs change without updating frontend consumers. **[ADAPTED]** This gate does not exist yet — no utoipa, no DTOs. Add it in Phase 1 when the first DTOs land; until then the hand-written types in `src/api/` must cite §0.3 and be reviewed against `model.rs` on every backend change.
3. **Optimistic UI with Rollback:** Use TanStack Query `onMutate` for instant cell-edit feedback while rolling back cleanly if Axum rejects an entry due to accounting period locks or tax rules. **[ADAPTED]** Rejections to handle: unbalanced, unknown/non-postable account, invalid `tax_rule_id`, invalid journal route, `POSTED` immutability. Surface the backend's error, don't guess.
4. **Audit Trail Transparency:** Clearly distinguish AI-generated suggestions (sparkle icon + confidence badge, with `confidence_bp` and Top-5 candidate rank) from user-confirmed entries to build trust with CPAs. Every HITL resolution must show its `HitlReason`s, `policy_id`, and the resulting `audit_log` entry. Exemptions (e.g. CI supplier exempt from FNE) are shown as traces (`exemption_traces`), not as silent passes.
5. **[ADAPTED] Immutability:** A `POSTED` entry has no edit/delete affordance anywhere in the UI. Corrections are a new reversal entry (`reverses_entry_id`) + replacement.
6. **[ADAPTED] Never invent tax data:** Rates, thresholds and e-invoice consequences come from `specs/tax_rules_*.yaml` via the API. If a rule is `verified: false`, the UI shows it as unverified and the entry routes to HITL — it never applies the rate silently.

---

## 7. API contract to define first (Phase 1)

**Status: PROPOSED, not existing — except the HITL subset.** The HITL
endpoints (§7.4, marked "in PR #33") exist on `main` (PR #33 merged);
the rest does not exist yet as of 2026-12-10. It must be designed in
Phase 1 and frozen before the frontend scaffold (Phase 2).
Paths are proposals — if PR #33's merged paths differ, PR #33 wins.
All endpoints are tenant-scoped (`tenant_id` on every row) and must return
`403` cross-tenant. Auth scheme: TBD in Phase 1 (PR #33 documents minimal
auth; there is no users table yet).

Conventions (from the backend): IDs `TEXT` UUIDs; `entry_date` / `value_date`
`YYYY-MM-DD`; timestamps ISO-8601 UTC; money XOF integer string (decided, §0.2 #4, cf. #42); confidence/rates/scores integer bp; enums `SCREAMING_SNAKE_CASE`.

### 7.1 Auth & tenant — TBD (blocker)
| Endpoint | Purpose | Source |
| :--- | :--- | :--- |
| `GET /me` | Current actor + tenant(s) | **To design** — no users table |
| `GET /tenants/{tenant_id}/settings` | `hitl_amount_threshold_xof`, `hitl_confidence_threshold_bp`, `reconciliation_date_window_days`, `country_code` | `tenants` table |
| `PATCH /tenants/{tenant_id}/settings` | Update the three thresholds (integers only, `0` disables amount check) | `tenants` table |

### 7.2 Ledger & journal entries
| Endpoint | Purpose | Source |
| :--- | :--- | :--- |
| `GET /tenants/{id}/journal-entries?status&journal_code&from&to` | Ledger list, filter by `EntryStatus`, journal, date | `journal_entries` + `journal_lines` |
| `GET /tenants/{id}/journal-entries/{entry_id}` | Entry + lines + `tax_context_json` + `confidence_bp` | `journal_entries`, `journal_lines` |
| `POST /tenants/{id}/journal-entries` | Submit a `JournalEntryDraft`; backend validates (`BalancedEntry`) and returns `POSTED` or `PENDING_HITL` + reasons | `model.rs`, `posting.rs` |
| `POST /tenants/{id}/journal-entries/{entry_id}/reverse` | Create reversal entry (`reverses_entry_id`); only way to correct a `POSTED` entry | `journal_entries.reverses_entry_id`, DB guards |
| `GET /tenants/{id}/accounts` | SYSCOHADA catalog (`code`, `label`, `class`, `normal_balance`, `is_postable`) | `accounts`, `specs/syscohada_accounts.json` |
| `GET /tenants/{id}/journals` | Journal codes + kinds | `journal_codes` |
| `GET /tenants/{id}/third-parties` | Suppliers/customers (`kind`, `tax_id`) | `third_parties` |
| `GET /tenants/{id}/financial-accounts` | Bank/MM accounts (`kind`, `mm_operator`, `ledger_account_code`, `journal_code`) | `financial_accounts` |

### 7.3 Reconciliation
| Endpoint | Purpose | Source |
| :--- | :--- | :--- |
| `GET /tenants/{id}/financial-accounts/{fa_id}/statement-lines?match_status&from&to` | Feed lines (signed XOF, `is_fee`, `bank_ref`) | `statement_lines` |
| `GET /tenants/{id}/match-suggestions?statement_line_id=` | Ranked suggestions (`score` bp + `rule_applied`) | `match_suggestions`, `reconciliation.rs` |
| `POST /tenants/{id}/statement-lines/{line_id}/match` | Accept a suggestion (`{candidate_entry_id}`) → `MATCHED` | `statement_lines.matched_entry_id` |
| `POST /tenants/{id}/statement-lines/{line_id}/ignore` | `IGNORED` | `statement_lines.match_status` |
| `POST /tenants/{id}/statement-lines/{line_id}/split` | MM split: principal `55x` + fee `6317` as separate lines | `reconciliation.rs` `MobileMoneySplit` |

### 7.4 Invoices, OCR review & HITL
| Endpoint | Purpose | Source |
| :--- | :--- | :--- |
| `POST /tenants/{id}/documents` | Upload a document (`channel: UPLOAD`, …) → triage → extraction (async via `JobQueue`; no sync response with results) | `source_documents`, `ai-pipeline` |
| `GET /tenants/{id}/documents/{doc_id}` | Document + `triage_status`, `complexity`, `storage_uri` | `source_documents` |
| `GET /tenants/{id}/documents/{doc_id}/file` | Serve the file for the viewer | **To design** — `storage_uri` is opaque |
| `GET /tenants/{id}/documents/{doc_id}/extraction` | Latest `extractions.payload_json` (`extraction.schema.json` v1) + `confidence_bp` | `extractions` |
| `GET /tenants/{id}/documents/{doc_id}/imputation` | Top-5 candidates, selected account, `confidence_bp`, `tax_risk_flags` | `imputation_runs`, `imputation.schema.json` |
| `GET /tenants/{id}/hitl/tasks?status=OPEN` | Open HITL queue | `hitl_tasks` — **in PR #33** |
| `GET /tenants/{id}/hitl/tasks/{task_id}` | Task + entry + lines + reasons + extraction + imputation | `hitl_tasks`, `hitl_reasons` — **in PR #33** |
| `GET /tenants/{id}/hitl/count` | Count of open tasks (polling) | **in PR #33** (broadcast hook) |
| `POST /tenants/{id}/hitl/tasks/{task_id}/approve` | Approve → `POSTED`, `audit_log` | **in PR #33** |
| `POST /tenants/{id}/hitl/tasks/{task_id}/correct` | Correct lines then post (example in PR #33: `{note, lines: [{account_code, debit, credit, line_role}]}`); `POSTED` corrections go via reversal | **in PR #33** |
| `POST /tenants/{id}/hitl/tasks/{task_id}/reject` | Reject → `REJECTED`, `audit_log` | **in PR #33** |
| `GET /tenants/{id}/audit-log?entity&entity_id` | Who did what, when | `audit_log` |

### 7.5 Copilot en lecture et cartes d'action (#221, #222) — contrat livré
`POST /tenants/{tenant_id}/copilot/query` (scope `read`, tenant pris
dans le principal) : requête/réponse en une fois, aucun streaming, ni
SSE, ni WebSocket, ni Vercel AI SDK. Corps : `question` (≤ 500
caractères), `history` (3 tours au plus, fil du navigateur, aucun
historique serveur), `context` (`route` validée contre les routes de
l'application, `entity_type`/`entity_id` et `selected_ids` vérifiés
dans le dossier, `period`). Réponse : `query_id`, `answer`
(`answer_markdown`, `figures[]` vérifiées à l'identique dans leur
source, `citations[]` navigables, `unverified_citations`,
`unverified_figures`, `action_proposal` — carte d'action HITL
calculée par le serveur ou `null` — et `action_refusal` nommé ou
`null`) **ou** `refusal { reason, message_fr,
suggested_route }` (`COPILOT_AMOUNT_UNVERIFIED`, `COPILOT_UNCITED`,
`COPILOT_INSUFFICIENT_DATA`), `sources[]`, `reads_refused[]`, `model`,
`elapsed_ms`, `quota { used_today, limit_today }`, `relaunched` additif (#224/#228/#231 : relance unique lecture forcée ou lectures toutes refusées, périodes normalisées, `balance`/`etats` sans bornes complétés depuis `context.period` publiée par l'écran, `reads_refused[].params` bornés, réponse synthétisée serveur, deux appels au plus). Erreurs nommées :
400 `copilot_invalid_context`, 403 `copilot_tenant_mismatch`, 403
`copilot_demo_session`, 429 `copilot_daily_cap`, 502
`copilot_model_failed`, 503 `copilot_not_configured` (flag
`OHADA_COPILOT_ENABLED` fermé par défaut ; `copilot_enabled` additif
dans `GET /me`). Sept lecteurs fermés exécutés par le serveur
(`balance`, `etats`, `tva`, `ecritures`, `hitl`, `tiers`,
`exercices`), deux appels modèle au plus, contexte ≤ 32 Ko, plafond
quotidien par dossier (`OHADA_COPILOT_DAILY_QUESTIONS`, défaut 100).
Détail : `docs/copilot.md`.

---

## 8. Phasing — to avoid rework

| Phase | Work | Exit criteria |
| :--- | :--- | :--- |
| **0 — Adapted spec (this PR)** | Save this file as `frontend/FRONTEND.md`. No code. | This PR merged. Backend-reality table (§0) agreed. |
| **1 — API contract + api-server** | PR #33 (HITL API) merged. Build the rest of §7 via the Phase 1 chain: #35 auth, #36 ingestion, #37 extourne, #38 tenant, #39 déploiement, #42 OpenAPI, #43 ledger, #44 rapprochement, #45 fichiers + réglages — with utoipa OpenAPI, XOF string DTOs (§0.2 #4, cf. #42), and the CI type-sync gate (§6.2). Bbox deferred to schema v2 (cf. #42). | OpenAPI spec published; `src/api/schema.d.ts` generatable; auth + tenant resolution documented; all §7 endpoints exist or are explicitly deferred with a reason. |
| **2 — Frontend scaffold** | Scaffold per §2–§3 against the frozen contract: Vite + React 19 + TS + Tailwind + shadcn, TanStack Table/Query, SheetXL MIT-only, `decimal.js` XOF scale 0, `openapi-typescript` client, zod mirrors of §0.3. OCR viewer without bbox overlay; copilot drawer as a disabled/placeholder shell only. | `npm run typecheck && npm run build` green in CI; no hand-written API types where generated ones exist; no `$`/2-decimal code; no `@sheetxl/sdk` import. |
| **3 — Features** | Ledger grids (§5.A), reconciliation (§5.B), OCR review (§5.C, + bbox overlay only if schema v2 landed), copilot (§5.D, only once its endpoint exists). | Each feature gated by its §7 endpoints; HITL flows covered by integration tests mirroring issue #27's acceptance criteria. |

**Why not scaffold now:** building the full scaffold today would rework the
API client (no OpenAPI yet), money handling (XOF string decided, cf. #42,
DTOs still to land), HITL flows (PR #33 merged, §7 contract still to extend
in Phase 1), OCR overlay (no bbox data, deferred to schema v2), and the copilot
(no endpoint) — i.e. most of the frontend. The spec-first order costs one
PR and saves those rewrites.

---

## 9. Open questions (need a decision, not code)

1. Auth: who is the actor, how is `tenant_id` resolved per request, what token scheme? (Phase 1; PR #33's minimal auth is the starting point.)
2. XOF in JSON: **DECIDED — string `"54000"`** (cf. #42; frontend parses to `Decimal`, scale 0).
3. File serving: how does the viewer fetch `storage_uri` — presigned URL, proxy endpoint, or same-origin static? (Phase 1.)
4. Extraction schema v2: **DECIDED — bbox deferred to schema v2** (cf. #42); the viewer stays values-only (affects §5.C).
5. Copilot : **tranché (#221, #222)** — requête/réponse sans streaming, endpoint en lecture seule ; les cartes d'action se résolvent par les routes HITL existantes, aucune mutation depuis le Copilot.
6. Unverified data: CI reduced-VAT 9% product list, TG FEC calendar, TG withholding base, journal-code list, SYSCOHADA catalog — who validates, and by when? Until validated, the UI must show them as unverified and route to HITL.
