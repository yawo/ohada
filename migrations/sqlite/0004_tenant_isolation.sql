-- SQLite requires rebuilding tables to add composite foreign keys and tenant columns.
CREATE UNIQUE INDEX uq_source_documents_tenant_id ON source_documents (tenant_id, id);
CREATE UNIQUE INDEX uq_third_parties_tenant_id ON third_parties (tenant_id, id);
CREATE UNIQUE INDEX uq_journal_entries_tenant_id ON journal_entries (tenant_id, id);
CREATE UNIQUE INDEX uq_financial_accounts_tenant_id ON financial_accounts (tenant_id, id);

CREATE TABLE extractions_new (
  id              TEXT PRIMARY KEY,
  document_id     TEXT NOT NULL,
  model           TEXT NOT NULL,
  schema_version  TEXT NOT NULL,
  payload_json    TEXT NOT NULL,
  created_at      TEXT NOT NULL,
  tenant_id       TEXT NOT NULL REFERENCES tenants(id),
  UNIQUE (tenant_id, id),
  FOREIGN KEY (tenant_id, document_id) REFERENCES source_documents(tenant_id, id)
);
INSERT INTO extractions_new (id, document_id, tenant_id, model, schema_version, payload_json, created_at)
SELECT e.id, e.document_id, d.tenant_id, e.model, e.schema_version, e.payload_json, e.created_at
FROM extractions e
LEFT JOIN source_documents d ON d.id = e.document_id;
DROP TABLE extractions;
ALTER TABLE extractions_new RENAME TO extractions;

CREATE TABLE journal_entries_new (
  id                   TEXT PRIMARY KEY,
  tenant_id            TEXT NOT NULL REFERENCES tenants(id),
  journal_code         TEXT NOT NULL,
  entry_date           TEXT NOT NULL,
  description          TEXT NOT NULL,
  status               TEXT NOT NULL DEFAULT 'DRAFT'
                       CHECK (status IN ('DRAFT', 'PENDING_HITL', 'POSTED', 'REJECTED')),
  document_id          TEXT,
  extraction_id        TEXT,
  reverses_entry_id    TEXT,
  confidence_bp        INTEGER CHECK (confidence_bp BETWEEN 0 AND 10000),
  tax_context_json     TEXT,
  created_at           TEXT NOT NULL,
  posted_at            TEXT,
  CHECK ((status = 'POSTED') = (posted_at IS NOT NULL)),
  FOREIGN KEY (tenant_id, journal_code) REFERENCES journal_codes(tenant_id, code),
  FOREIGN KEY (tenant_id, document_id) REFERENCES source_documents(tenant_id, id),
  FOREIGN KEY (tenant_id, extraction_id) REFERENCES extractions(tenant_id, id),
  FOREIGN KEY (tenant_id, reverses_entry_id) REFERENCES journal_entries_new(tenant_id, id),
  UNIQUE (tenant_id, id)
);
INSERT INTO journal_entries_new
SELECT id, tenant_id, journal_code, entry_date, description, status, document_id, extraction_id,
       reverses_entry_id, confidence_bp, tax_context_json, created_at, posted_at
FROM journal_entries;

CREATE TABLE journal_lines_new (
  id              TEXT PRIMARY KEY,
  entry_id        TEXT NOT NULL,
  line_no         INTEGER NOT NULL CHECK (line_no >= 1),
  account_code    TEXT NOT NULL REFERENCES accounts(code),
  debit           BIGINT NOT NULL DEFAULT 0 CHECK (debit >= 0),
  credit          BIGINT NOT NULL DEFAULT 0 CHECK (credit >= 0),
  line_role       TEXT NOT NULL DEFAULT 'OTHER'
                  CHECK (line_role IN ('PRINCIPAL', 'VAT_INPUT', 'VAT_OUTPUT', 'WITHHOLDING', 'MOBILE_MONEY_FEE', 'THIRD_PARTY', 'OTHER')),
  third_party_id  TEXT,
  label           TEXT,
  tax_rule_id     TEXT,
  tenant_id       TEXT NOT NULL REFERENCES tenants(id),
  UNIQUE (entry_id, line_no),
  CHECK ((debit > 0 AND credit = 0) OR (credit > 0 AND debit = 0)),
  FOREIGN KEY (tenant_id, entry_id) REFERENCES journal_entries(tenant_id, id),
  FOREIGN KEY (tenant_id, third_party_id) REFERENCES third_parties(tenant_id, id)
);
INSERT INTO journal_lines_new
  (id, entry_id, line_no, account_code, debit, credit, line_role, third_party_id, label, tax_rule_id, tenant_id)
SELECT l.id, l.entry_id, l.line_no, l.account_code, l.debit, l.credit, l.line_role,
       l.third_party_id, l.label, l.tax_rule_id, e.tenant_id
FROM journal_lines l
LEFT JOIN journal_entries e ON e.id = l.entry_id;

CREATE TABLE imputation_runs_new (
  id               TEXT PRIMARY KEY,
  entry_id         TEXT NOT NULL,
  line_ref         TEXT NOT NULL,
  candidates_json  TEXT NOT NULL,
  selected_code    TEXT,
  confidence_bp    INTEGER CHECK (confidence_bp BETWEEN 0 AND 10000),
  model            TEXT NOT NULL,
  prompt_version   TEXT NOT NULL,
  output_json      TEXT NOT NULL,
  created_at       TEXT NOT NULL,
  tenant_id        TEXT NOT NULL REFERENCES tenants(id),
  FOREIGN KEY (tenant_id, entry_id) REFERENCES journal_entries(tenant_id, id)
);
INSERT INTO imputation_runs_new
  (id, entry_id, line_ref, candidates_json, selected_code, confidence_bp, model,
   prompt_version, output_json, created_at, tenant_id)
SELECT r.id, r.entry_id, r.line_ref, r.candidates_json, r.selected_code,
       r.confidence_bp, r.model, r.prompt_version, r.output_json, r.created_at, e.tenant_id
FROM imputation_runs r
LEFT JOIN journal_entries e ON e.id = r.entry_id;

CREATE TABLE hitl_tasks_new (
  id              TEXT PRIMARY KEY,
  tenant_id       TEXT NOT NULL REFERENCES tenants(id),
  entry_id        TEXT NOT NULL,
  document_id     TEXT,
  status          TEXT NOT NULL DEFAULT 'OPEN' CHECK (status IN ('OPEN', 'APPROVED', 'CORRECTED', 'REJECTED')),
  created_at      TEXT NOT NULL,
  assigned_to     TEXT,
  resolved_by     TEXT,
  resolved_at     TEXT,
  resolution_note TEXT,
  CHECK ((status = 'OPEN') = (resolved_at IS NULL)),
  UNIQUE (tenant_id, id),
  FOREIGN KEY (tenant_id, entry_id) REFERENCES journal_entries(tenant_id, id),
  FOREIGN KEY (tenant_id, document_id) REFERENCES source_documents(tenant_id, id)
);
INSERT INTO hitl_tasks_new
SELECT id, tenant_id, entry_id, document_id, status, created_at, assigned_to, resolved_by, resolved_at, resolution_note
FROM hitl_tasks;

CREATE TABLE hitl_reasons_new (
  id           TEXT PRIMARY KEY,
  task_id      TEXT NOT NULL,
  reason_code  TEXT NOT NULL CHECK (reason_code IN (
                 'LOW_CONFIDENCE',
                 'MISSING_E_INVOICE',
                 'SUPPLIER_UNKNOWN_NO_TAX_ID',
                 'TAX_ATTESTATION_EXPIRED',
                 'AMOUNT_OVER_THRESHOLD',
                 'UNVERIFIED_TAX_RULE',
                 'ACCOUNT_NOT_IN_CANDIDATES',
                 'PROPOSAL_UNBALANCED',
                 'MOBILE_MONEY_SPLIT_UNCERTAIN',
                 'EXTRACTION_INCONSISTENT'
               )),
  severity     TEXT NOT NULL CHECK (severity IN ('BLOCKING', 'WARNING')),
  policy_id    TEXT,
  detail_json  TEXT,
  tenant_id    TEXT NOT NULL REFERENCES tenants(id),
  FOREIGN KEY (tenant_id, task_id) REFERENCES hitl_tasks_new(tenant_id, id)
);
INSERT INTO hitl_reasons_new
  (id, task_id, reason_code, severity, policy_id, detail_json, tenant_id)
SELECT r.id, r.task_id, r.reason_code, r.severity, r.policy_id, r.detail_json, t.tenant_id
FROM hitl_reasons r
LEFT JOIN hitl_tasks t ON t.id = r.task_id;

CREATE TABLE exemption_traces_new (
  id            TEXT PRIMARY KEY,
  entry_id      TEXT NOT NULL,
  exemption     TEXT NOT NULL,
  basis         TEXT,
  created_at    TEXT NOT NULL,
  tenant_id     TEXT NOT NULL REFERENCES tenants(id),
  FOREIGN KEY (tenant_id, entry_id) REFERENCES journal_entries(tenant_id, id)
);
INSERT INTO exemption_traces_new
  (id, entry_id, exemption, basis, created_at, tenant_id)
SELECT x.id, x.entry_id, x.exemption, x.basis, x.created_at, e.tenant_id
FROM exemption_traces x
LEFT JOIN journal_entries e ON e.id = x.entry_id;

CREATE TABLE statement_lines_new (
  id                   TEXT PRIMARY KEY,
  tenant_id            TEXT NOT NULL REFERENCES tenants(id),
  financial_account_id TEXT NOT NULL,
  document_id          TEXT NOT NULL,
  line_no              INTEGER NOT NULL CHECK (line_no >= 1),
  value_date           TEXT NOT NULL,
  label                TEXT NOT NULL,
  amount_xof           BIGINT NOT NULL CHECK (amount_xof <> 0),
  balance_after_xof    BIGINT,
  counterparty         TEXT,
  bank_ref             TEXT,
  is_fee               INTEGER NOT NULL DEFAULT 0 CHECK (is_fee IN (0, 1)),
  match_status         TEXT NOT NULL DEFAULT 'UNMATCHED'
                       CHECK (match_status IN ('UNMATCHED', 'SUGGESTED', 'MATCHED', 'IGNORED')),
  matched_entry_id     TEXT,
  created_at           TEXT NOT NULL,
  UNIQUE (document_id, line_no),
  CHECK ((match_status = 'MATCHED') = (matched_entry_id IS NOT NULL) OR match_status = 'SUGGESTED'),
  FOREIGN KEY (tenant_id, financial_account_id) REFERENCES financial_accounts(tenant_id, id),
  FOREIGN KEY (tenant_id, document_id) REFERENCES source_documents(tenant_id, id),
  FOREIGN KEY (tenant_id, matched_entry_id) REFERENCES journal_entries(tenant_id, id)
);
INSERT INTO statement_lines_new
SELECT id, tenant_id, financial_account_id, document_id, line_no, value_date, label, amount_xof,
       balance_after_xof, counterparty, bank_ref, is_fee, match_status, matched_entry_id, created_at
FROM statement_lines;

DROP TABLE statement_lines;
DROP TABLE exemption_traces;
DROP TABLE hitl_reasons;
DROP TABLE hitl_tasks;
DROP TABLE imputation_runs;
DROP TABLE journal_lines;
DROP TABLE journal_entries;

ALTER TABLE journal_entries_new RENAME TO journal_entries;
ALTER TABLE journal_lines_new RENAME TO journal_lines;
ALTER TABLE imputation_runs_new RENAME TO imputation_runs;
ALTER TABLE hitl_tasks_new RENAME TO hitl_tasks;
ALTER TABLE hitl_reasons_new RENAME TO hitl_reasons;
ALTER TABLE exemption_traces_new RENAME TO exemption_traces;
ALTER TABLE statement_lines_new RENAME TO statement_lines;

CREATE INDEX idx_entries_tenant_date ON journal_entries (tenant_id, entry_date);
CREATE INDEX idx_entries_status ON journal_entries (tenant_id, status);
CREATE UNIQUE INDEX idx_entry_single_reversal
  ON journal_entries (reverses_entry_id) WHERE reverses_entry_id IS NOT NULL;
CREATE INDEX idx_lines_entry ON journal_lines (entry_id);
CREATE INDEX idx_lines_account ON journal_lines (account_code);
CREATE INDEX idx_hitl_open ON hitl_tasks (tenant_id, status);
CREATE INDEX idx_reasons_task ON hitl_reasons (task_id);
CREATE INDEX idx_stmt_account_date ON statement_lines (financial_account_id, value_date);
CREATE INDEX idx_stmt_status ON statement_lines (tenant_id, match_status);
CREATE UNIQUE INDEX idx_stmt_bank_ref ON statement_lines (financial_account_id, bank_ref);

CREATE TRIGGER trg_entry_insert BEFORE INSERT ON journal_entries
BEGIN
  SELECT RAISE(ABORT, 'une ecriture doit naitre DRAFT ou PENDING_HITL')
    WHERE NEW.status = 'POSTED';
  SELECT RAISE(ABORT, 'extourne cible absente, non POSTED ou d''un autre tenant')
    WHERE NEW.reverses_entry_id IS NOT NULL AND NOT EXISTS (
      SELECT 1 FROM journal_entries
      WHERE id = NEW.reverses_entry_id AND tenant_id = NEW.tenant_id AND status = 'POSTED'
    );
END;
CREATE TRIGGER trg_entry_update BEFORE UPDATE ON journal_entries
BEGIN
  SELECT RAISE(ABORT, 'ecriture POSTED: modification interdite, passer par une extourne') WHERE OLD.status = 'POSTED';
  SELECT RAISE(ABORT, 'extourne cible absente, non POSTED ou d''un autre tenant')
    WHERE NEW.reverses_entry_id IS NOT NULL AND NOT EXISTS (
      SELECT 1 FROM journal_entries
      WHERE id = NEW.reverses_entry_id AND tenant_id = NEW.tenant_id AND status = 'POSTED'
    );
  SELECT RAISE(ABORT, 'ecriture non equilibree ou moins de 2 lignes')
    WHERE NEW.status = 'POSTED' AND (
      (SELECT COUNT(*) FROM journal_lines WHERE entry_id = NEW.id) < 2
      OR (SELECT COALESCE(SUM(debit),0) FROM journal_lines WHERE entry_id = NEW.id)
         <> (SELECT COALESCE(SUM(credit),0) FROM journal_lines WHERE entry_id = NEW.id));
  SELECT RAISE(ABORT, 'montant de l''extourne different de l''ecriture cible')
    WHERE NEW.status = 'POSTED' AND NEW.reverses_entry_id IS NOT NULL AND (
      (SELECT COALESCE(SUM(debit),0) FROM journal_lines WHERE entry_id = NEW.id)
        <> (SELECT COALESCE(SUM(credit),0) FROM journal_lines WHERE entry_id = NEW.reverses_entry_id)
      OR (SELECT COALESCE(SUM(credit),0) FROM journal_lines WHERE entry_id = NEW.id)
        <> (SELECT COALESCE(SUM(debit),0) FROM journal_lines WHERE entry_id = NEW.reverses_entry_id)
    );
  SELECT RAISE(ABORT, 'tache HITL ouverte pour cette ecriture')
    WHERE NEW.status = 'POSTED' AND EXISTS (SELECT 1 FROM hitl_tasks WHERE entry_id = NEW.id AND status = 'OPEN');
END;
CREATE TRIGGER trg_entry_delete BEFORE DELETE ON journal_entries
BEGIN SELECT RAISE(ABORT, 'ecriture POSTED: suppression interdite') WHERE OLD.status = 'POSTED'; END;

CREATE TRIGGER trg_lines_insert BEFORE INSERT ON journal_lines
BEGIN
  SELECT RAISE(ABORT, 'compte non postable') WHERE (SELECT is_postable FROM accounts WHERE code = NEW.account_code) = 0;
  SELECT RAISE(ABORT, 'lignes d''une ecriture POSTED: immuables')
    WHERE (SELECT status FROM journal_entries WHERE id = NEW.entry_id) = 'POSTED';
END;
CREATE TRIGGER trg_lines_update BEFORE UPDATE ON journal_lines
BEGIN
  SELECT RAISE(ABORT, 'compte non postable') WHERE (SELECT is_postable FROM accounts WHERE code = NEW.account_code) = 0;
  SELECT RAISE(ABORT, 'lignes d''une ecriture POSTED: immuables')
    WHERE (SELECT status FROM journal_entries WHERE id = OLD.entry_id) = 'POSTED';
END;
CREATE TRIGGER trg_lines_delete BEFORE DELETE ON journal_lines
BEGIN SELECT RAISE(ABORT, 'lignes d''une ecriture POSTED: immuables')
  WHERE (SELECT status FROM journal_entries WHERE id = OLD.entry_id) = 'POSTED'; END;

CREATE TRIGGER trg_hitl_tasks_update BEFORE UPDATE ON hitl_tasks
BEGIN
  SELECT RAISE(ABORT, 'tache HITL d''une ecriture POSTED: modification interdite')
    WHERE EXISTS (SELECT 1 FROM journal_entries WHERE id = OLD.entry_id AND status = 'POSTED')
       OR EXISTS (SELECT 1 FROM journal_entries WHERE id = NEW.entry_id AND status = 'POSTED');
END;
CREATE TRIGGER trg_hitl_tasks_delete BEFORE DELETE ON hitl_tasks
BEGIN
  SELECT RAISE(ABORT, 'tache HITL d''une ecriture POSTED: suppression interdite')
    WHERE EXISTS (SELECT 1 FROM journal_entries WHERE id = OLD.entry_id AND status = 'POSTED');
END;
CREATE TRIGGER trg_ro_extractions_u BEFORE UPDATE ON extractions BEGIN SELECT RAISE(ABORT, 'append-only'); END;
CREATE TRIGGER trg_ro_extractions_d BEFORE DELETE ON extractions BEGIN SELECT RAISE(ABORT, 'append-only'); END;
CREATE TRIGGER trg_ro_imputation_u BEFORE UPDATE ON imputation_runs BEGIN SELECT RAISE(ABORT, 'append-only'); END;
CREATE TRIGGER trg_ro_imputation_d BEFORE DELETE ON imputation_runs BEGIN SELECT RAISE(ABORT, 'append-only'); END;
CREATE TRIGGER trg_ro_exemptions_u BEFORE UPDATE ON exemption_traces BEGIN SELECT RAISE(ABORT, 'append-only'); END;
CREATE TRIGGER trg_ro_exemptions_d BEFORE DELETE ON exemption_traces BEGIN SELECT RAISE(ABORT, 'append-only'); END;
CREATE TRIGGER trg_ro_reasons_u BEFORE UPDATE ON hitl_reasons BEGIN SELECT RAISE(ABORT, 'append-only'); END;
CREATE TRIGGER trg_ro_reasons_d BEFORE DELETE ON hitl_reasons BEGIN SELECT RAISE(ABORT, 'append-only'); END;
