-- #197 : raisons VAT_ON_NON_LIABLE_TENANT (bloquante) et
-- THIRD_PARTY_FILE_MISMATCH (avertissement).
-- SQLite : reconstruction de hitl_reasons pour étendre le CHECK,
-- triggers append-only recréés (comme 0015/0032).
CREATE TABLE hitl_reasons_new (
  id           TEXT PRIMARY KEY,
  task_id      TEXT NOT NULL,
  reason_code  TEXT NOT NULL CHECK (reason_code IN (
                 'LOW_CONFIDENCE',
                 'MISSING_E_INVOICE',
                 'SUPPLIER_UNKNOWN_NO_TAX_ID',
                 'TAX_ATTESTATION_EXPIRED',
                 'AMOUNT_OVER_THRESHOLD',
                 'UNVERIFIED_TAX_RULE',
                 'ACCOUNT_NOT_IN_CANDIDATES',
                 'PROPOSAL_UNBALANCED',
                 'MOBILE_MONEY_SPLIT_UNCERTAIN',
                 'EXTRACTION_INCONSISTENT',
                 'HUMAN_VALIDATION_REQUIRED',
                 'WITHHOLDING_REVIEW',
                 'VAT_ON_NON_LIABLE_TENANT',
                 'THIRD_PARTY_FILE_MISMATCH'
               )),
  severity     TEXT NOT NULL CHECK (severity IN ('BLOCKING', 'WARNING')),
  policy_id    TEXT,
  detail_json  TEXT,
  tenant_id    TEXT NOT NULL REFERENCES tenants(id),
  FOREIGN KEY (tenant_id, task_id) REFERENCES hitl_tasks(tenant_id, id)
);
INSERT INTO hitl_reasons_new
  (id, task_id, reason_code, severity, policy_id, detail_json, tenant_id)
SELECT id, task_id, reason_code, severity, policy_id, detail_json, tenant_id
FROM hitl_reasons;
DROP TABLE hitl_reasons;
ALTER TABLE hitl_reasons_new RENAME TO hitl_reasons;
CREATE INDEX idx_reasons_task ON hitl_reasons (task_id);
CREATE TRIGGER trg_ro_reasons_u BEFORE UPDATE ON hitl_reasons BEGIN SELECT RAISE(ABORT, 'append-only'); END;
CREATE TRIGGER trg_ro_reasons_d BEFORE DELETE ON hitl_reasons BEGIN SELECT RAISE(ABORT, 'append-only'); END;
