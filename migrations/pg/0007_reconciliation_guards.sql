CREATE FUNCTION guard_match_suggestion_insert() RETURNS trigger AS $$
BEGIN
  IF NOT EXISTS (
    SELECT 1 FROM journal_entries
    WHERE id = NEW.candidate_entry_id
      AND tenant_id = NEW.tenant_id
      AND status = 'POSTED'
  ) THEN
    RAISE EXCEPTION 'ecriture candidate absente ou non POSTED';
  END IF;
  RETURN NEW;
END $$ LANGUAGE plpgsql;

CREATE TRIGGER trg_match_suggestions_insert
BEFORE INSERT ON match_suggestions
FOR EACH ROW EXECUTE FUNCTION guard_match_suggestion_insert();

CREATE TRIGGER trg_match_suggestions_update_delete
BEFORE UPDATE OR DELETE ON match_suggestions
FOR EACH ROW EXECUTE FUNCTION forbid_change();
