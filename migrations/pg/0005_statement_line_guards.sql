ALTER TABLE statement_lines
  ADD COLUMN dedup_key TEXT GENERATED ALWAYS AS (
    value_date || ':' || CAST(amount_xof AS TEXT) || ':' ||
    CAST(length(label) AS TEXT) || ':' || label || ':' || CAST(line_no AS TEXT)
  ) STORED;

CREATE UNIQUE INDEX idx_stmt_dedup_key
  ON statement_lines (financial_account_id, dedup_key)
  WHERE bank_ref IS NULL;

CREATE TABLE statement_line_match_events (
  match_id          BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  statement_line_id TEXT NOT NULL REFERENCES statement_lines(id),
  matched_entry_id  TEXT NOT NULL REFERENCES journal_entries(id),
  matched_at        TEXT NOT NULL
);
INSERT INTO statement_line_match_events (statement_line_id, matched_entry_id, matched_at)
SELECT id, matched_entry_id, created_at
FROM statement_lines
WHERE match_status = 'MATCHED';

CREATE TRIGGER trg_statement_line_match_events
BEFORE UPDATE OR DELETE ON statement_line_match_events
FOR EACH ROW EXECUTE FUNCTION forbid_change();

CREATE TABLE statement_line_unmatch_audits (
  statement_line_id TEXT NOT NULL REFERENCES statement_lines(id),
  audit_log_id      TEXT NOT NULL UNIQUE REFERENCES audit_log(id)
);

CREATE TRIGGER trg_statement_line_unmatch_audits
BEFORE UPDATE OR DELETE ON statement_line_unmatch_audits
FOR EACH ROW EXECUTE FUNCTION forbid_change();

CREATE FUNCTION guard_statement_lines() RETURNS trigger AS $$
DECLARE unmatch_audit_id TEXT;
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
    AND NEW.match_status = 'UNMATCHED' THEN
    SELECT audit_log.id INTO unmatch_audit_id
    FROM audit_log
    WHERE tenant_id = NEW.tenant_id
      AND action = 'UNMATCH_STATEMENT_LINE'
      AND entity = 'statement_lines'
      AND entity_id = OLD.id
      AND at::timestamptz > (
        SELECT matched_at::timestamptz
        FROM statement_line_match_events
        WHERE statement_line_id = OLD.id
        ORDER BY match_id DESC
        LIMIT 1
      )
      AND NOT EXISTS (
        SELECT 1 FROM statement_line_unmatch_audits
        WHERE audit_log_id = audit_log.id
      )
    ORDER BY at DESC, id DESC
    LIMIT 1;

    IF unmatch_audit_id IS NULL THEN
      RAISE EXCEPTION 'retour de rapprochement sans trace d''audit disponible';
    END IF;

    INSERT INTO statement_line_unmatch_audits (statement_line_id, audit_log_id)
    VALUES (OLD.id, unmatch_audit_id);
  END IF;

  RETURN NEW;
END $$ LANGUAGE plpgsql;

CREATE FUNCTION record_statement_line_match() RETURNS trigger AS $$
BEGIN
  IF NEW.match_status = 'MATCHED'
    AND (TG_OP = 'INSERT' OR OLD.match_status <> 'MATCHED') THEN
    INSERT INTO statement_line_match_events (statement_line_id, matched_entry_id, matched_at)
    VALUES (
      NEW.id,
      NEW.matched_entry_id,
      to_char(clock_timestamp() AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"')
    );
  END IF;
  RETURN NEW;
END $$ LANGUAGE plpgsql;

CREATE TRIGGER trg_statement_line_match_insert
AFTER INSERT ON statement_lines
FOR EACH ROW EXECUTE FUNCTION record_statement_line_match();

CREATE TRIGGER trg_statement_line_match_update
AFTER UPDATE OF match_status ON statement_lines
FOR EACH ROW EXECUTE FUNCTION record_statement_line_match();

CREATE TRIGGER trg_statement_lines_guard
BEFORE INSERT OR UPDATE OR DELETE ON statement_lines
FOR EACH ROW EXECUTE FUNCTION guard_statement_lines();
