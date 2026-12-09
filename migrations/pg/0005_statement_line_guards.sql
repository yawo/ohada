ALTER TABLE statement_lines
  ADD COLUMN dedup_key TEXT GENERATED ALWAYS AS (
    value_date || ':' || CAST(amount_xof AS TEXT) || ':' ||
    CAST(length(label) AS TEXT) || ':' || label || ':' || CAST(line_no AS TEXT)
  ) STORED;

CREATE UNIQUE INDEX idx_stmt_dedup_key
  ON statement_lines (financial_account_id, dedup_key)
  WHERE bank_ref IS NULL;

CREATE FUNCTION guard_statement_lines() RETURNS trigger AS $$
BEGIN
  IF TG_OP = 'DELETE' THEN
    RAISE EXCEPTION 'suppression d''une ligne de releve interdite';
  END IF;

  IF TG_OP = 'UPDATE' AND (
       NEW.id IS DISTINCT FROM OLD.id
    OR NEW.tenant_id IS DISTINCT FROM OLD.tenant_id
    OR NEW.financial_account_id IS DISTINCT FROM OLD.financial_account_id
    OR NEW.document_id IS DISTINCT FROM OLD.document_id
    OR NEW.line_no IS DISTINCT FROM OLD.line_no
    OR NEW.value_date IS DISTINCT FROM OLD.value_date
    OR NEW.label IS DISTINCT FROM OLD.label
    OR NEW.amount_xof IS DISTINCT FROM OLD.amount_xof
    OR NEW.balance_after_xof IS DISTINCT FROM OLD.balance_after_xof
    OR NEW.counterparty IS DISTINCT FROM OLD.counterparty
    OR NEW.bank_ref IS DISTINCT FROM OLD.bank_ref
    OR NEW.is_fee IS DISTINCT FROM OLD.is_fee
    OR NEW.created_at IS DISTINCT FROM OLD.created_at
  ) THEN
    RAISE EXCEPTION 'donnees importees d''une ligne de releve immuables';
  END IF;

  IF TG_OP = 'UPDATE' AND NOT (
       NEW.match_status = OLD.match_status
    OR (OLD.match_status = 'UNMATCHED' AND NEW.match_status IN ('SUGGESTED', 'IGNORED'))
    OR (OLD.match_status = 'SUGGESTED' AND NEW.match_status IN ('UNMATCHED', 'MATCHED', 'IGNORED'))
    OR (OLD.match_status = 'IGNORED' AND NEW.match_status = 'UNMATCHED')
    OR (OLD.match_status = 'MATCHED' AND NEW.match_status = 'UNMATCHED')
  ) THEN
    RAISE EXCEPTION 'transition de rapprochement invalide';
  END IF;

  IF NEW.matched_entry_id IS NOT NULL AND NOT EXISTS (
    SELECT 1 FROM journal_entries
    WHERE id = NEW.matched_entry_id
      AND tenant_id = NEW.tenant_id
      AND status = 'POSTED'
  ) THEN
    RAISE EXCEPTION 'ecriture cible absente, non POSTED ou d''un autre tenant';
  END IF;

  IF TG_OP = 'UPDATE'
    AND OLD.match_status = 'MATCHED'
    AND NEW.match_status = 'MATCHED'
    AND NEW.matched_entry_id IS DISTINCT FROM OLD.matched_entry_id THEN
    RAISE EXCEPTION 'ligne MATCHED liee a une ecriture immuable';
  END IF;

  IF TG_OP = 'UPDATE'
    AND OLD.match_status = 'MATCHED'
    AND NEW.match_status = 'UNMATCHED'
    AND NOT EXISTS (
      SELECT 1 FROM audit_log
      WHERE tenant_id = NEW.tenant_id
        AND action = 'UNMATCH_STATEMENT_LINE'
        AND entity = 'statement_lines'
        AND entity_id = OLD.id
    ) THEN
    RAISE EXCEPTION 'retour de rapprochement sans trace d''audit';
  END IF;

  RETURN NEW;
END $$ LANGUAGE plpgsql;

CREATE TRIGGER trg_statement_lines_guard
BEFORE INSERT OR UPDATE OR DELETE ON statement_lines
FOR EACH ROW EXECUTE FUNCTION guard_statement_lines();
