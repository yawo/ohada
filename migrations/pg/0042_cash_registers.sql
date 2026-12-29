-- 0042_cash_registers.sql (#210, PostgreSQL) : une caisse est un compte
-- financier de kind CASH (compte 57x, journal CA), cahier porté par
-- statement_lines, arrêtés immuables dans cash_counts.
-- Remplacement des contraintes de financial_accounts ; aucune ligne
-- BANK ou MOBILE_MONEY modifiée.

DO $$
DECLARE constraint_name TEXT;
BEGIN
  FOR constraint_name IN
    SELECT conname FROM pg_constraint
    WHERE conrelid = 'financial_accounts'::regclass AND contype = 'c'
      AND (pg_get_constraintdef(oid) LIKE '%kind%'
           OR pg_get_constraintdef(oid) LIKE '%mm_operator%'
           OR pg_get_constraintdef(oid) LIKE '%ledger_account_code%')
  LOOP
    EXECUTE format('ALTER TABLE financial_accounts DROP CONSTRAINT %I', constraint_name);
  END LOOP;
END $$;
ALTER TABLE financial_accounts
  ADD COLUMN cash_shortage_account_code TEXT REFERENCES accounts(code),
  ADD COLUMN cash_overage_account_code TEXT REFERENCES accounts(code);
ALTER TABLE financial_accounts
  ADD CONSTRAINT financial_accounts_kind_check
    CHECK (kind IN ('BANK', 'MOBILE_MONEY', 'CASH')),
  ADD CONSTRAINT financial_accounts_mm_operator_check
    CHECK (mm_operator IN ('WAVE', 'ORANGE_MONEY', 'MTN_MOMO', 'MIXX_BY_YAS', 'FLOOZ', 'MOOV_MONEY', 'OTHER')),
  ADD CONSTRAINT financial_accounts_operator_presence_check
    CHECK ((kind = 'MOBILE_MONEY') = (mm_operator IS NOT NULL)),
  ADD CONSTRAINT financial_accounts_ledger_prefix_check
    CHECK ((kind = 'BANK'         AND SUBSTR(ledger_account_code, 1, 2) = '52')
        OR (kind = 'MOBILE_MONEY' AND SUBSTR(ledger_account_code, 1, 2) = '55')
        OR (kind = 'CASH'         AND SUBSTR(ledger_account_code, 1, 2) = '57')),
  ADD CONSTRAINT financial_accounts_cash_variance_accounts_check
    CHECK (kind = 'CASH' OR (cash_shortage_account_code IS NULL AND cash_overage_account_code IS NULL)),
  ADD CONSTRAINT financial_accounts_shortage_not_ledger_check
    CHECK (cash_shortage_account_code IS NULL OR cash_shortage_account_code <> ledger_account_code),
  ADD CONSTRAINT financial_accounts_overage_not_ledger_check
    CHECK (cash_overage_account_code IS NULL OR cash_overage_account_code <> ledger_account_code);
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
CREATE FUNCTION guard_cash_counts() RETURNS trigger AS $$
BEGIN
  IF TG_OP = 'DELETE' THEN
    RAISE EXCEPTION 'append-only';
  END IF;
  IF NEW.id <> OLD.id OR NEW.tenant_id <> OLD.tenant_id
     OR NEW.financial_account_id <> OLD.financial_account_id
     OR NEW.count_date <> OLD.count_date
     OR NEW.counted_xof <> OLD.counted_xof
     OR NEW.theoretical_xof <> OLD.theoretical_xof
     OR NEW.variance_xof <> OLD.variance_xof
     OR COALESCE(NEW.note, '') <> COALESCE(OLD.note, '')
     OR NEW.created_at <> OLD.created_at
     OR NEW.created_by <> OLD.created_by
     OR NEW.created_note_json <> OLD.created_note_json THEN
    RAISE EXCEPTION 'arrêté de caisse immuable';
  END IF;
  IF OLD.variance_entry_id IS NOT NULL
     AND COALESCE(NEW.variance_entry_id, '') <> OLD.variance_entry_id THEN
    RAISE EXCEPTION 'régularisation déjà posée';
  END IF;
  IF OLD.variance_posted_at IS NOT NULL
     AND COALESCE(NEW.variance_posted_at, '') <> OLD.variance_posted_at THEN
    RAISE EXCEPTION 'régularisation déjà comptabilisée';
  END IF;
  IF NEW.variance_posted_at IS NOT NULL AND NEW.variance_entry_id IS NULL THEN
    RAISE EXCEPTION 'comptabilisation sans brouillon';
  END IF;
  RETURN NEW;
END $$ LANGUAGE plpgsql;
CREATE TRIGGER trg_cash_counts_guard
  BEFORE UPDATE OR DELETE ON cash_counts
  FOR EACH ROW EXECUTE FUNCTION guard_cash_counts();

CREATE FUNCTION guard_cash_count_documents() RETURNS trigger AS $$
BEGIN
  RAISE EXCEPTION 'append-only';
END $$ LANGUAGE plpgsql;
CREATE TRIGGER trg_cash_count_documents_guard
  BEFORE UPDATE OR DELETE ON cash_count_documents
  FOR EACH ROW EXECUTE FUNCTION guard_cash_count_documents();
