ALTER TABLE statement_lines
  ADD COLUMN dedup_key TEXT GENERATED ALWAYS AS (
    value_date || ':' || CAST(amount_xof AS TEXT) || ':' ||
    CAST(length(label) AS TEXT) || ':' || label || ':' || CAST(line_no AS TEXT)
  ) VIRTUAL;

CREATE UNIQUE INDEX idx_stmt_dedup_key
  ON statement_lines (financial_account_id, dedup_key)
  WHERE bank_ref IS NULL;

CREATE TABLE statement_line_match_events (
  match_id         INTEGER PRIMARY KEY AUTOINCREMENT,
  statement_line_id TEXT NOT NULL REFERENCES statement_lines(id),
  matched_entry_id TEXT NOT NULL REFERENCES journal_entries(id),
  matched_at       TEXT NOT NULL
);
INSERT INTO statement_line_match_events (statement_line_id, matched_entry_id, matched_at)
SELECT id, matched_entry_id, created_at
FROM statement_lines
WHERE match_status = 'MATCHED';

CREATE TRIGGER trg_statement_line_match_events_update
BEFORE UPDATE ON statement_line_match_events
BEGIN
  SELECT RAISE(ABORT, 'append-only');
END;

CREATE TRIGGER trg_statement_line_match_events_delete
BEFORE DELETE ON statement_line_match_events
BEGIN
  SELECT RAISE(ABORT, 'append-only');
END;

CREATE TABLE statement_line_unmatch_audits (
  statement_line_id TEXT NOT NULL REFERENCES statement_lines(id),
  audit_log_id      TEXT NOT NULL UNIQUE REFERENCES audit_log(id)
);

CREATE TRIGGER trg_statement_line_unmatch_audits_update
BEFORE UPDATE ON statement_line_unmatch_audits
BEGIN
  SELECT RAISE(ABORT, 'append-only');
END;

CREATE TRIGGER trg_statement_line_unmatch_audits_delete
BEFORE DELETE ON statement_line_unmatch_audits
BEGIN
  SELECT RAISE(ABORT, 'append-only');
END;

CREATE TRIGGER trg_statement_lines_insert
BEFORE INSERT ON statement_lines
BEGIN
  SELECT RAISE(ABORT, 'ecriture cible absente, non POSTED ou d''un autre tenant')
    WHERE NEW.matched_entry_id IS NOT NULL AND NOT EXISTS (
      SELECT 1 FROM journal_entries
      WHERE id = NEW.matched_entry_id
        AND tenant_id = NEW.tenant_id
        AND status = 'POSTED'
    );
END;

CREATE TRIGGER trg_statement_lines_update
BEFORE UPDATE ON statement_lines
BEGIN
  SELECT RAISE(ABORT, 'donnees importees d''une ligne de releve immuables')
    WHERE NEW.id IS NOT OLD.id
       OR NEW.tenant_id IS NOT OLD.tenant_id
       OR NEW.financial_account_id IS NOT OLD.financial_account_id
       OR NEW.document_id IS NOT OLD.document_id
       OR NEW.line_no IS NOT OLD.line_no
       OR NEW.value_date IS NOT OLD.value_date
       OR NEW.label IS NOT OLD.label
       OR NEW.amount_xof IS NOT OLD.amount_xof
       OR NEW.balance_after_xof IS NOT OLD.balance_after_xof
       OR NEW.counterparty IS NOT OLD.counterparty
       OR NEW.bank_ref IS NOT OLD.bank_ref
       OR NEW.is_fee IS NOT OLD.is_fee
       OR NEW.created_at IS NOT OLD.created_at;
  SELECT RAISE(ABORT, 'transition de rapprochement invalide')
    WHERE NOT (
      NEW.match_status = OLD.match_status
      OR (OLD.match_status = 'UNMATCHED' AND NEW.match_status IN ('SUGGESTED', 'IGNORED'))
      OR (OLD.match_status = 'SUGGESTED' AND NEW.match_status IN ('UNMATCHED', 'MATCHED', 'IGNORED'))
      OR (OLD.match_status = 'IGNORED' AND NEW.match_status = 'UNMATCHED')
      OR (OLD.match_status = 'MATCHED' AND NEW.match_status = 'UNMATCHED')
    );
  SELECT RAISE(ABORT, 'ecriture cible absente, non POSTED ou d''un autre tenant')
    WHERE NEW.matched_entry_id IS NOT NULL AND NOT EXISTS (
      SELECT 1 FROM journal_entries
      WHERE id = NEW.matched_entry_id
        AND tenant_id = NEW.tenant_id
        AND status = 'POSTED'
    );
  SELECT RAISE(ABORT, 'ligne MATCHED liee a une ecriture immuable')
    WHERE OLD.match_status = 'MATCHED'
      AND NEW.match_status = 'MATCHED'
      AND NEW.matched_entry_id IS NOT OLD.matched_entry_id;
  SELECT RAISE(ABORT, 'retour de rapprochement sans trace d''audit')
    WHERE OLD.match_status = 'MATCHED'
      AND NEW.match_status = 'UNMATCHED'
      AND NOT EXISTS (
        SELECT 1 FROM audit_log
        WHERE tenant_id = NEW.tenant_id
          AND action = 'UNMATCH_STATEMENT_LINE'
          AND entity = 'statement_lines'
          AND entity_id = OLD.id
          AND julianday(at) > (
            SELECT julianday(matched_at)
            FROM statement_line_match_events
            WHERE statement_line_id = OLD.id
            ORDER BY match_id DESC
            LIMIT 1
          )
          AND NOT EXISTS (
            SELECT 1 FROM statement_line_unmatch_audits
            WHERE audit_log_id = audit_log.id
          )
      );
  INSERT INTO statement_line_unmatch_audits (statement_line_id, audit_log_id)
    SELECT OLD.id, audit_log.id
    FROM audit_log
    WHERE OLD.match_status = 'MATCHED'
      AND NEW.match_status = 'UNMATCHED'
      AND tenant_id = NEW.tenant_id
      AND action = 'UNMATCH_STATEMENT_LINE'
      AND entity = 'statement_lines'
      AND entity_id = OLD.id
      AND julianday(at) > (
        SELECT julianday(matched_at)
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
END;

CREATE TRIGGER trg_statement_line_match_insert
AFTER INSERT ON statement_lines
WHEN NEW.match_status = 'MATCHED'
BEGIN
  INSERT INTO statement_line_match_events (statement_line_id, matched_entry_id, matched_at)
  VALUES (NEW.id, NEW.matched_entry_id, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'));
END;

CREATE TRIGGER trg_statement_line_match_update
AFTER UPDATE OF match_status ON statement_lines
WHEN OLD.match_status <> 'MATCHED' AND NEW.match_status = 'MATCHED'
BEGIN
  INSERT INTO statement_line_match_events (statement_line_id, matched_entry_id, matched_at)
  VALUES (NEW.id, NEW.matched_entry_id, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'));
END;

CREATE TRIGGER trg_statement_lines_delete
BEFORE DELETE ON statement_lines
BEGIN
  SELECT RAISE(ABORT, 'suppression d''une ligne de releve interdite');
END;
