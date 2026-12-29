-- 0042_cash_registers.sql (#210, SQLite) : une caisse est un compte
-- financier de kind CASH (compte 57x, journal CA), cahier porté par
-- statement_lines, arrêtés immuables dans cash_counts.
-- Reconstruction de financial_accounts (modèle 0015) : lignes BANK et
-- MOBILE_MONEY recopiées à l'identique, index et clé journal recréés.

CREATE TABLE financial_accounts_new (
  id                          TEXT PRIMARY KEY,
  tenant_id                   TEXT NOT NULL REFERENCES tenants(id),
  kind                        TEXT NOT NULL CHECK (kind IN ('BANK', 'MOBILE_MONEY', 'CASH')),
  label                       TEXT NOT NULL,
  mm_operator                 TEXT CHECK (mm_operator IN ('WAVE', 'ORANGE_MONEY', 'MTN_MOMO', 'MIXX_BY_YAS', 'FLOOZ', 'MOOV_MONEY', 'OTHER')),
  external_ref                TEXT,
  ledger_account_code         TEXT NOT NULL REFERENCES accounts(code),
  journal_code                TEXT NOT NULL,
  is_active                   INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0, 1)),
  created_at                  TEXT NOT NULL,
  cash_shortage_account_code  TEXT REFERENCES accounts(code),
  cash_overage_account_code   TEXT REFERENCES accounts(code),
  CHECK ((kind = 'MOBILE_MONEY') = (mm_operator IS NOT NULL)),
  CHECK ((kind = 'BANK'         AND SUBSTR(ledger_account_code, 1, 2) = '52')
      OR (kind = 'MOBILE_MONEY' AND SUBSTR(ledger_account_code, 1, 2) = '55')
      OR (kind = 'CASH'         AND SUBSTR(ledger_account_code, 1, 2) = '57')),
  CHECK (kind = 'CASH' OR (cash_shortage_account_code IS NULL AND cash_overage_account_code IS NULL)),
  CHECK (cash_shortage_account_code IS NULL OR cash_shortage_account_code <> ledger_account_code),
  CHECK (cash_overage_account_code IS NULL OR cash_overage_account_code <> ledger_account_code),
  FOREIGN KEY (tenant_id, journal_code) REFERENCES journal_codes(tenant_id, code)
);
INSERT INTO financial_accounts_new
  (id, tenant_id, kind, label, mm_operator, external_ref,
   ledger_account_code, journal_code, is_active, created_at,
   cash_shortage_account_code, cash_overage_account_code)
SELECT id, tenant_id, kind, label, mm_operator, external_ref,
       ledger_account_code, journal_code, is_active, created_at, NULL, NULL
FROM financial_accounts;
DROP TABLE financial_accounts;
ALTER TABLE financial_accounts_new RENAME TO financial_accounts;
CREATE INDEX idx_fin_accounts_tenant ON financial_accounts (tenant_id, kind);
CREATE UNIQUE INDEX uq_financial_accounts_tenant_id ON financial_accounts (tenant_id, id);
-- Un seul registre de caisse par compte 57x et par dossier.
CREATE UNIQUE INDEX uq_cash_register_ledger
  ON financial_accounts (tenant_id, ledger_account_code) WHERE kind = 'CASH';

CREATE TABLE cash_counts (
  id                  TEXT PRIMARY KEY,
  tenant_id           TEXT NOT NULL REFERENCES tenants(id),
  financial_account_id TEXT NOT NULL,
  count_date          TEXT NOT NULL,
  counted_xof         BIGINT NOT NULL CHECK (counted_xof >= 0),
  theoretical_xof     BIGINT NOT NULL,
  variance_xof        BIGINT NOT NULL CHECK (variance_xof = counted_xof - theoretical_xof),
  note                TEXT,
  variance_entry_id   TEXT REFERENCES journal_entries(id),
  variance_posted_at  TEXT,
  created_at          TEXT NOT NULL,
  created_by          TEXT NOT NULL,
  created_note_json   TEXT NOT NULL DEFAULT '{}',
  FOREIGN KEY (tenant_id, financial_account_id) REFERENCES financial_accounts(tenant_id, id)
);
CREATE INDEX idx_cash_counts_register_date
  ON cash_counts (tenant_id, financial_account_id, count_date, created_at);

CREATE TABLE cash_count_documents (
  count_id    TEXT NOT NULL REFERENCES cash_counts(id),
  document_id TEXT NOT NULL REFERENCES source_documents(id),
  position    INTEGER NOT NULL CHECK (position >= 1),
  PRIMARY KEY (count_id, document_id)
);

-- Arrêté immuable : pas de DELETE, colonnes factuelles figées, seule
-- la régularisation (variance_entry_id puis variance_posted_at) se pose,
-- une seule fois chacune.
CREATE TRIGGER trg_cash_counts_delete BEFORE DELETE ON cash_counts
BEGIN SELECT RAISE(ABORT, 'append-only'); END;
CREATE TRIGGER trg_cash_counts_update BEFORE UPDATE ON cash_counts
BEGIN
  SELECT RAISE(ABORT, 'arrêté de caisse immuable')
    WHERE NEW.id <> OLD.id OR NEW.tenant_id <> OLD.tenant_id
       OR NEW.financial_account_id <> OLD.financial_account_id
       OR NEW.count_date <> OLD.count_date
       OR NEW.counted_xof <> OLD.counted_xof
       OR NEW.theoretical_xof <> OLD.theoretical_xof
       OR NEW.variance_xof <> OLD.variance_xof
       OR COALESCE(NEW.note, '') <> COALESCE(OLD.note, '')
       OR NEW.created_at <> OLD.created_at
       OR NEW.created_by <> OLD.created_by
       OR NEW.created_note_json <> OLD.created_note_json;
  SELECT RAISE(ABORT, 'régularisation déjà posée')
    WHERE OLD.variance_entry_id IS NOT NULL
      AND COALESCE(NEW.variance_entry_id, '') <> OLD.variance_entry_id;
  SELECT RAISE(ABORT, 'régularisation déjà comptabilisée')
    WHERE OLD.variance_posted_at IS NOT NULL
      AND COALESCE(NEW.variance_posted_at, '') <> OLD.variance_posted_at;
  SELECT RAISE(ABORT, 'comptabilisation sans brouillon')
    WHERE NEW.variance_posted_at IS NOT NULL AND NEW.variance_entry_id IS NULL;
END;
CREATE TRIGGER trg_cash_count_documents_update BEFORE UPDATE ON cash_count_documents
BEGIN SELECT RAISE(ABORT, 'append-only'); END;
CREATE TRIGGER trg_cash_count_documents_delete BEFORE DELETE ON cash_count_documents
BEGIN SELECT RAISE(ABORT, 'append-only'); END;
