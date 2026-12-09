CREATE TRIGGER trg_match_suggestions_insert
BEFORE INSERT ON match_suggestions
BEGIN
  SELECT RAISE(ABORT, 'ecriture candidate absente ou non POSTED')
    WHERE NOT EXISTS (
      SELECT 1 FROM journal_entries
      WHERE id = NEW.candidate_entry_id
        AND tenant_id = NEW.tenant_id
        AND status = 'POSTED'
    );
END;

CREATE TRIGGER trg_match_suggestions_update
BEFORE UPDATE ON match_suggestions
BEGIN
  SELECT RAISE(ABORT, 'append-only');
END;

CREATE TRIGGER trg_match_suggestions_delete
BEFORE DELETE ON match_suggestions
BEGIN
  SELECT RAISE(ABORT, 'append-only');
END;
