-- 0002_guards_pg.sql : intangibilite et equilibre (PostgreSQL). Equivalent SQLite : migrations/sqlite/0002_guards_sqlite.sql
-- Le noyau Rust valide deja ces regles ; ces triggers sont la derniere ligne de defense.

CREATE FUNCTION guard_entry_update() RETURNS trigger AS $$
DECLARE d BIGINT; c BIGINT; n BIGINT;
BEGIN
  IF OLD.status = 'POSTED' THEN
    RAISE EXCEPTION 'ecriture % POSTED: modification interdite, passer par une extourne', OLD.id;
  END IF;
  IF NEW.status = 'POSTED' THEN
    SELECT COALESCE(SUM(debit),0), COALESCE(SUM(credit),0), COUNT(*) INTO d, c, n FROM journal_lines WHERE entry_id = NEW.id;
    IF n < 2 OR d <> c THEN
      RAISE EXCEPTION 'ecriture % non equilibree (debit %, credit %, % lignes)', NEW.id, d, c, n;
    END IF;
    IF EXISTS (SELECT 1 FROM hitl_tasks WHERE entry_id = NEW.id AND status = 'OPEN') THEN
      RAISE EXCEPTION 'ecriture % a une tache HITL ouverte', NEW.id;
    END IF;
  END IF;
  RETURN NEW;
END $$ LANGUAGE plpgsql;
CREATE TRIGGER trg_entry_update BEFORE UPDATE ON journal_entries FOR EACH ROW EXECUTE FUNCTION guard_entry_update();

CREATE FUNCTION guard_entry_delete() RETURNS trigger AS $$
BEGIN
  IF OLD.status = 'POSTED' THEN RAISE EXCEPTION 'ecriture % POSTED: suppression interdite', OLD.id; END IF;
  RETURN OLD;
END $$ LANGUAGE plpgsql;
CREATE TRIGGER trg_entry_delete BEFORE DELETE ON journal_entries FOR EACH ROW EXECUTE FUNCTION guard_entry_delete();

CREATE FUNCTION guard_lines() RETURNS trigger AS $$
DECLARE eid TEXT; st TEXT;
BEGIN
  eid := CASE WHEN TG_OP = 'INSERT' THEN NEW.entry_id ELSE OLD.entry_id END;
  SELECT status INTO st FROM journal_entries WHERE id = eid;
  IF st = 'POSTED' THEN RAISE EXCEPTION 'lignes de l''ecriture % POSTED: immuables', eid; END IF;
  RETURN CASE WHEN TG_OP = 'DELETE' THEN OLD ELSE NEW END;
END $$ LANGUAGE plpgsql;
CREATE TRIGGER trg_lines_guard BEFORE INSERT OR UPDATE OR DELETE ON journal_lines FOR EACH ROW EXECUTE FUNCTION guard_lines();

-- Tables append-only : extractions, imputation_runs, audit_log, exemption_traces, hitl_reasons
CREATE FUNCTION forbid_change() RETURNS trigger AS $$
BEGIN RAISE EXCEPTION 'table % append-only', TG_TABLE_NAME; END $$ LANGUAGE plpgsql;
CREATE TRIGGER trg_ro_extractions BEFORE UPDATE OR DELETE ON extractions FOR EACH ROW EXECUTE FUNCTION forbid_change();
CREATE TRIGGER trg_ro_imputation BEFORE UPDATE OR DELETE ON imputation_runs FOR EACH ROW EXECUTE FUNCTION forbid_change();
CREATE TRIGGER trg_ro_audit BEFORE UPDATE OR DELETE ON audit_log FOR EACH ROW EXECUTE FUNCTION forbid_change();
CREATE TRIGGER trg_ro_exemptions BEFORE UPDATE OR DELETE ON exemption_traces FOR EACH ROW EXECUTE FUNCTION forbid_change();
CREATE TRIGGER trg_ro_reasons BEFORE UPDATE OR DELETE ON hitl_reasons FOR EACH ROW EXECUTE FUNCTION forbid_change();

-- pgvector (prod) : embeddings du plan comptable pour le Top-5. Dimension a fixer selon le modele d'embedding retenu [À DÉCIDER].
-- CREATE EXTENSION IF NOT EXISTS vector;
-- CREATE TABLE account_embeddings (account_code TEXT PRIMARY KEY REFERENCES accounts(code), embedding vector(768) NOT NULL);
