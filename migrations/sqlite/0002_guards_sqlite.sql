-- 0002_guards_sqlite.sql : memes garde-fous que migrations/pg/0002_guards_pg.sql, pour le dev local SQLite.
-- A activer avec: PRAGMA foreign_keys = ON;

CREATE TRIGGER trg_entry_update BEFORE UPDATE ON journal_entries
BEGIN
  SELECT RAISE(ABORT, 'ecriture POSTED: modification interdite, passer par une extourne') WHERE OLD.status = 'POSTED';
  SELECT RAISE(ABORT, 'ecriture non equilibree ou moins de 2 lignes')
    WHERE NEW.status = 'POSTED' AND (
      (SELECT COUNT(*) FROM journal_lines WHERE entry_id = NEW.id) < 2
      OR (SELECT COALESCE(SUM(debit),0) FROM journal_lines WHERE entry_id = NEW.id)
         <> (SELECT COALESCE(SUM(credit),0) FROM journal_lines WHERE entry_id = NEW.id));
  SELECT RAISE(ABORT, 'tache HITL ouverte pour cette ecriture')
    WHERE NEW.status = 'POSTED' AND EXISTS (SELECT 1 FROM hitl_tasks WHERE entry_id = NEW.id AND status = 'OPEN');
END;

CREATE TRIGGER trg_entry_delete BEFORE DELETE ON journal_entries
BEGIN SELECT RAISE(ABORT, 'ecriture POSTED: suppression interdite') WHERE OLD.status = 'POSTED'; END;

CREATE TRIGGER trg_lines_insert BEFORE INSERT ON journal_lines
BEGIN SELECT RAISE(ABORT, 'lignes d''une ecriture POSTED: immuables')
  WHERE (SELECT status FROM journal_entries WHERE id = NEW.entry_id) = 'POSTED'; END;
CREATE TRIGGER trg_lines_update BEFORE UPDATE ON journal_lines
BEGIN SELECT RAISE(ABORT, 'lignes d''une ecriture POSTED: immuables')
  WHERE (SELECT status FROM journal_entries WHERE id = OLD.entry_id) = 'POSTED'; END;
CREATE TRIGGER trg_lines_delete BEFORE DELETE ON journal_lines
BEGIN SELECT RAISE(ABORT, 'lignes d''une ecriture POSTED: immuables')
  WHERE (SELECT status FROM journal_entries WHERE id = OLD.entry_id) = 'POSTED'; END;

CREATE TRIGGER trg_ro_extractions_u BEFORE UPDATE ON extractions BEGIN SELECT RAISE(ABORT, 'append-only'); END;
CREATE TRIGGER trg_ro_extractions_d BEFORE DELETE ON extractions BEGIN SELECT RAISE(ABORT, 'append-only'); END;
CREATE TRIGGER trg_ro_imputation_u BEFORE UPDATE ON imputation_runs BEGIN SELECT RAISE(ABORT, 'append-only'); END;
CREATE TRIGGER trg_ro_imputation_d BEFORE DELETE ON imputation_runs BEGIN SELECT RAISE(ABORT, 'append-only'); END;
CREATE TRIGGER trg_ro_audit_u BEFORE UPDATE ON audit_log BEGIN SELECT RAISE(ABORT, 'append-only'); END;
CREATE TRIGGER trg_ro_audit_d BEFORE DELETE ON audit_log BEGIN SELECT RAISE(ABORT, 'append-only'); END;
CREATE TRIGGER trg_ro_exemptions_u BEFORE UPDATE ON exemption_traces BEGIN SELECT RAISE(ABORT, 'append-only'); END;
CREATE TRIGGER trg_ro_exemptions_d BEFORE DELETE ON exemption_traces BEGIN SELECT RAISE(ABORT, 'append-only'); END;
CREATE TRIGGER trg_ro_reasons_u BEFORE UPDATE ON hitl_reasons BEGIN SELECT RAISE(ABORT, 'append-only'); END;
CREATE TRIGGER trg_ro_reasons_d BEFORE DELETE ON hitl_reasons BEGIN SELECT RAISE(ABORT, 'append-only'); END;

-- Recherche vectorielle locale (dev) : extension sqlite-vec, chargee par l'application, isolee du schema portable.
-- Dimension a fixer selon le modele d'embedding retenu (la meme qu'en prod pgvector) [À DÉCIDER].
-- CREATE VIRTUAL TABLE account_embeddings USING vec0(account_code TEXT PRIMARY KEY, embedding float[768]);
