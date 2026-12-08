-- 0001_ledger.sql : grand livre SYSCOHADA + routage HITL
-- SQL standard, compatible SQLite (dev) et PostgreSQL 17 (prod), cf. CLAUDE.md section 2.
-- Regles : montants en BIGINT (XOF entier, jamais de decimales), identifiants TEXT (UUID genere par l'application),
-- dates/horodatages TEXT ISO-8601 UTC, JSON stocke en TEXT (pas de JSONB ici : portabilite).
-- Les garde-fous d'immutabilite et d'equilibre sont dans migrations/pg/ et migrations/sqlite/ (SQL specifique au moteur).
-- Aucun taux ni seuil fiscal dans ce fichier : ils vivent dans specs/tax_rules_*.yaml (CLAUDE.md section 4).

CREATE TABLE tenants (
  id            TEXT PRIMARY KEY,
  name          TEXT NOT NULL,
  country_code  TEXT NOT NULL CHECK (country_code IN ('CI', 'TG')),
  currency      TEXT NOT NULL DEFAULT 'XOF' CHECK (currency = 'XOF'),
  -- Reglages HITL par tenant (cabinet comptable), modifiables par l'utilisateur. Entiers uniquement.
  -- Seuil de montant TTC (XOF) au-dessus duquel une ecriture passe en HITL. 0 = desactive.
  -- Valeur par defaut PROVISOIRE (1 000 000 XOF) a faire valider par un cabinet pilote.
  hitl_amount_threshold_xof  BIGINT  NOT NULL DEFAULT 1000000 CHECK (hitl_amount_threshold_xof >= 0),
  -- Seuil de confiance en points de base (0.85 = 8500), CLAUDE.md section 5.4.
  hitl_confidence_threshold_bp INTEGER NOT NULL DEFAULT 8500 CHECK (hitl_confidence_threshold_bp BETWEEN 0 AND 10000),
  created_at    TEXT NOT NULL
);

-- Codes journaux, configurables par tenant. Valeurs par defaut: specs/journal_codes.yaml (source secondaire, a valider).
CREATE TABLE journal_codes (
  tenant_id   TEXT NOT NULL REFERENCES tenants(id),
  code        TEXT NOT NULL,
  label       TEXT NOT NULL,
  kind        TEXT NOT NULL CHECK (kind IN ('PURCHASES', 'SALES', 'BANK', 'CASH', 'MOBILE_MONEY', 'MISC', 'OPENING')),
  is_active   INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0, 1)),
  PRIMARY KEY (tenant_id, code)
);

-- Plan comptable : charge depuis specs/syscohada_accounts.json (guide d'application SYSCOHADA).
CREATE TABLE accounts (
  code            TEXT PRIMARY KEY,
  label           TEXT NOT NULL,
  class           INTEGER NOT NULL CHECK (class BETWEEN 1 AND 9),
  normal_balance  TEXT NOT NULL CHECK (normal_balance IN ('DEBIT', 'CREDIT')),
  system          TEXT NOT NULL DEFAULT 'NORMAL' CHECK (system IN ('NORMAL', 'SMT')),
  is_postable     INTEGER NOT NULL DEFAULT 1 CHECK (is_postable IN (0, 1)),
  CHECK (CAST(SUBSTR(code, 1, 1) AS INTEGER) = class)
);

CREATE TABLE third_parties (
  id            TEXT PRIMARY KEY,
  tenant_id     TEXT NOT NULL REFERENCES tenants(id),
  kind          TEXT NOT NULL CHECK (kind IN ('SUPPLIER', 'CUSTOMER', 'OTHER')),
  name          TEXT NOT NULL,
  tax_id        TEXT,                -- NIF / NCC [À VÉRIFIER : format par pays]
  is_resident   INTEGER CHECK (is_resident IN (0, 1)),
  created_at    TEXT NOT NULL
);

CREATE TABLE source_documents (
  id             TEXT PRIMARY KEY,
  tenant_id      TEXT NOT NULL REFERENCES tenants(id),
  channel        TEXT NOT NULL CHECK (channel IN ('WHATSAPP', 'EMAIL', 'UPLOAD', 'BANK_STATEMENT', 'MOBILE_MONEY_STATEMENT')),
  storage_uri    TEXT NOT NULL,
  sha256         TEXT NOT NULL,
  mime_type      TEXT NOT NULL,
  received_at    TEXT NOT NULL,
  doc_type       TEXT CHECK (doc_type IN ('PURCHASE_INVOICE', 'SALES_INVOICE', 'BANK_STATEMENT', 'MOBILE_MONEY_STATEMENT')),
  triage_status  TEXT NOT NULL DEFAULT 'RECEIVED' CHECK (triage_status IN ('RECEIVED', 'ACCEPTED', 'IGNORED')),
  complexity     TEXT CHECK (complexity IN ('SIMPLE', 'COMPLEX')),
  -- Pour un releve Mobile Money: operateur (Moov Money CI inclus). Pour un releve bancaire classique: NULL.
  mm_operator    TEXT CHECK (mm_operator IN ('WAVE', 'ORANGE_MONEY', 'MTN_MOMO', 'MIXX_BY_YAS', 'FLOOZ', 'MOOV_MONEY', 'OTHER')),
  UNIQUE (tenant_id, sha256)
);

-- Sortie brute de l'extraction (Gemini Flash/Pro). Append-only : une re-extraction cree une nouvelle ligne.
CREATE TABLE extractions (
  id              TEXT PRIMARY KEY,
  document_id     TEXT NOT NULL REFERENCES source_documents(id),
  model           TEXT NOT NULL,
  schema_version  TEXT NOT NULL,
  payload_json    TEXT NOT NULL,     -- conforme a specs/schemas/extraction.schema.json
  created_at      TEXT NOT NULL
);

CREATE TABLE journal_entries (
  id                   TEXT PRIMARY KEY,
  tenant_id            TEXT NOT NULL REFERENCES tenants(id),
  journal_code         TEXT NOT NULL,                 -- reference journal_codes(tenant_id, code), voir specs/journal_codes.yaml
  entry_date           TEXT NOT NULL,                 -- YYYY-MM-DD
  description          TEXT NOT NULL,
  status               TEXT NOT NULL DEFAULT 'DRAFT'
                       CHECK (status IN ('DRAFT', 'PENDING_HITL', 'POSTED', 'REJECTED')),
  document_id          TEXT REFERENCES source_documents(id),
  extraction_id        TEXT REFERENCES extractions(id),
  reverses_entry_id    TEXT REFERENCES journal_entries(id),  -- extourne (contre-passation) : jamais de UPDATE/DELETE d'une ecriture POSTED
  confidence_bp        INTEGER CHECK (confidence_bp BETWEEN 0 AND 10000),  -- 0.85 = 8500, entier pour eviter les flottants
  tax_context_json     TEXT,                          -- ids de regles appliquees, date d'effet, source (specs/tax_rules_*.yaml)
  created_at           TEXT NOT NULL,
  posted_at            TEXT,
  CHECK ((status = 'POSTED') = (posted_at IS NOT NULL)),
  FOREIGN KEY (tenant_id, journal_code) REFERENCES journal_codes(tenant_id, code)
);
CREATE INDEX idx_entries_tenant_date ON journal_entries (tenant_id, entry_date);
CREATE INDEX idx_entries_status ON journal_entries (tenant_id, status);

CREATE TABLE journal_lines (
  id              TEXT PRIMARY KEY,
  entry_id        TEXT NOT NULL REFERENCES journal_entries(id),
  line_no         INTEGER NOT NULL CHECK (line_no >= 1),
  account_code    TEXT NOT NULL REFERENCES accounts(code),
  debit           BIGINT NOT NULL DEFAULT 0 CHECK (debit >= 0),
  credit          BIGINT NOT NULL DEFAULT 0 CHECK (credit >= 0),
  line_role       TEXT NOT NULL DEFAULT 'OTHER'
                  CHECK (line_role IN ('PRINCIPAL', 'VAT_INPUT', 'VAT_OUTPUT', 'WITHHOLDING', 'MOBILE_MONEY_FEE', 'THIRD_PARTY', 'OTHER')),
  third_party_id  TEXT REFERENCES third_parties(id),
  label           TEXT,
  tax_rule_id     TEXT,                               -- reference a la regle de specs/tax_rules_*.yaml, jamais un taux libre
  UNIQUE (entry_id, line_no),
  CHECK ((debit > 0 AND credit = 0) OR (credit > 0 AND debit = 0))
);
CREATE INDEX idx_lines_entry ON journal_lines (entry_id);
CREATE INDEX idx_lines_account ON journal_lines (account_code);

-- Imputation : candidats Top-5 (recherche vectorielle + historique fournisseur) et choix du LLM, pour audit.
CREATE TABLE imputation_runs (
  id               TEXT PRIMARY KEY,
  entry_id         TEXT NOT NULL REFERENCES journal_entries(id),
  line_ref         TEXT NOT NULL,
  candidates_json  TEXT NOT NULL,     -- [{"code","label","score"}] x5
  selected_code    TEXT,
  confidence_bp    INTEGER CHECK (confidence_bp BETWEEN 0 AND 10000),
  model            TEXT NOT NULL,
  prompt_version   TEXT NOT NULL,
  output_json      TEXT NOT NULL,     -- conforme a specs/schemas/imputation.schema.json
  created_at       TEXT NOT NULL
);

-- Routage HITL : une tache par ecriture mise en PENDING_HITL, avec une ou plusieurs raisons.
CREATE TABLE hitl_tasks (
  id            TEXT PRIMARY KEY,
  tenant_id     TEXT NOT NULL REFERENCES tenants(id),
  entry_id      TEXT NOT NULL REFERENCES journal_entries(id),
  document_id   TEXT REFERENCES source_documents(id),
  status        TEXT NOT NULL DEFAULT 'OPEN' CHECK (status IN ('OPEN', 'APPROVED', 'CORRECTED', 'REJECTED')),
  created_at    TEXT NOT NULL,
  assigned_to   TEXT,
  resolved_by   TEXT,
  resolved_at   TEXT,
  resolution_note TEXT,
  CHECK ((status = 'OPEN') = (resolved_at IS NULL))
);
CREATE INDEX idx_hitl_open ON hitl_tasks (tenant_id, status);

CREATE TABLE hitl_reasons (
  id           TEXT PRIMARY KEY,
  task_id      TEXT NOT NULL REFERENCES hitl_tasks(id),
  reason_code  TEXT NOT NULL CHECK (reason_code IN (
                 'LOW_CONFIDENCE',            -- confiance < seuil (0.85 = 8500 bp, CLAUDE.md section 5)
                 'MISSING_E_INVOICE',         -- CI : ni FNE ni RNE, fournisseur non dispense
                 'SUPPLIER_UNKNOWN_NO_TAX_ID',-- TG : fournisseur inconnu sans NIF
                 'TAX_ATTESTATION_EXPIRED',   -- TG : attestation de regularite fiscale perimee
                 'AMOUNT_OVER_THRESHOLD',     -- TTC > tenants.hitl_amount_threshold_xof
                 'UNVERIFIED_TAX_RULE',       -- la regle applicable est marquee [À VÉRIFIER]
                 'ACCOUNT_NOT_IN_CANDIDATES', -- compte propose hors Top-5
                 'PROPOSAL_UNBALANCED',
                 'MOBILE_MONEY_SPLIT_UNCERTAIN',
                 'EXTRACTION_INCONSISTENT'    -- HT + TVA != TTC, etc.
               )),
  severity     TEXT NOT NULL CHECK (severity IN ('BLOCKING', 'WARNING')),
  policy_id    TEXT,                          -- id dans specs/hitl_policies.yaml
  detail_json  TEXT
);
CREATE INDEX idx_reasons_task ON hitl_reasons (task_id);

-- Dispenses tracees (ex. CI : fournisseur dispense de FNE) : on ne bloque pas, mais on garde la trace.
CREATE TABLE exemption_traces (
  id            TEXT PRIMARY KEY,
  entry_id      TEXT NOT NULL REFERENCES journal_entries(id),
  exemption     TEXT NOT NULL,
  basis         TEXT,
  created_at    TEXT NOT NULL
);

CREATE TABLE audit_log (
  id          TEXT PRIMARY KEY,
  tenant_id   TEXT NOT NULL REFERENCES tenants(id),
  actor       TEXT NOT NULL,
  action      TEXT NOT NULL,
  entity      TEXT NOT NULL,
  entity_id   TEXT NOT NULL,
  detail_json TEXT,
  at          TEXT NOT NULL
);

