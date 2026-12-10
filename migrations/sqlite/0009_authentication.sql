DROP TRIGGER trg_statement_lines_update;

CREATE TABLE audit_log_new (
  id          TEXT PRIMARY KEY,
  tenant_id   TEXT REFERENCES tenants(id),
  actor       TEXT NOT NULL,
  action      TEXT NOT NULL,
  entity      TEXT NOT NULL,
  entity_id   TEXT NOT NULL,
  detail_json TEXT,
  at          TEXT NOT NULL
);
INSERT INTO audit_log_new (id, tenant_id, actor, action, entity, entity_id, detail_json, at)
SELECT id, tenant_id, actor, action, entity, entity_id, detail_json, at FROM audit_log;
DROP TABLE audit_log;
ALTER TABLE audit_log_new RENAME TO audit_log;

CREATE TRIGGER trg_ro_audit_u BEFORE UPDATE ON audit_log BEGIN SELECT RAISE(ABORT, 'append-only'); END;
CREATE TRIGGER trg_ro_audit_d BEFORE DELETE ON audit_log BEGIN SELECT RAISE(ABORT, 'append-only'); END;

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

CREATE TABLE api_tokens (
  id          TEXT PRIMARY KEY,
  tenant_id   TEXT NOT NULL REFERENCES tenants(id),
  actor       TEXT NOT NULL,
  token_hash  TEXT NOT NULL UNIQUE,
  scopes      TEXT NOT NULL CHECK (scopes <> ''),
  created_at  TEXT NOT NULL,
  revoked_at  TEXT
);
CREATE INDEX idx_api_tokens_tenant ON api_tokens (tenant_id);

CREATE TABLE api_auth_state (
  token_hash             TEXT PRIMARY KEY,
  failures               INTEGER NOT NULL,
  failure_window_start   INTEGER NOT NULL,
  locked_until           INTEGER,
  rate_window_start      INTEGER NOT NULL,
  request_count          INTEGER NOT NULL,
  updated_at             INTEGER NOT NULL
);
CREATE INDEX idx_api_auth_state_updated ON api_auth_state (updated_at);
