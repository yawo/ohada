BEGIN;

CREATE FUNCTION pg_temp.assert_rejected(statement TEXT) RETURNS VOID AS $$
DECLARE failed BOOLEAN := FALSE;
BEGIN
  BEGIN
    EXECUTE statement;
  EXCEPTION WHEN OTHERS THEN
    failed := TRUE;
  END;
  IF NOT failed THEN RAISE EXCEPTION 'expected statement to be rejected: %', statement; END IF;
END $$ LANGUAGE plpgsql;

INSERT INTO tenants (id, name, country_code, created_at) VALUES
  ('t1', 'Tenant 1', 'CI', 'now'),
  ('t2', 'Tenant 2', 'CI', 'now');
INSERT INTO journal_codes (tenant_id, code, label, kind) VALUES
  ('t1', 'J', 'Journal', 'MISC'),
  ('t2', 'J', 'Journal', 'MISC'),
  ('t2', 'J2', 'Journal 2', 'MISC');
INSERT INTO accounts (code, label, class, normal_balance) VALUES
  ('101', 'Debit', 1, 'DEBIT'),
  ('201', 'Credit', 2, 'CREDIT'),
  ('521', 'Bank', 5, 'DEBIT');
INSERT INTO third_parties (id, tenant_id, kind, name, created_at) VALUES
  ('party1', 't1', 'SUPPLIER', 'Party 1', 'now'),
  ('party2', 't2', 'SUPPLIER', 'Party 2', 'now');
INSERT INTO source_documents
  (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at) VALUES
  ('doc1', 't1', 'UPLOAD', 's3://doc1', 'hash1', 'application/pdf', 'now'),
  ('doc1b', 't1', 'UPLOAD', 's3://doc1b', 'hash1b', 'application/pdf', 'now'),
  ('doc2', 't2', 'UPLOAD', 's3://doc2', 'hash2', 'application/pdf', 'now');
INSERT INTO extractions
  (id, tenant_id, document_id, model, schema_version, payload_json, created_at) VALUES
  ('ex1', 't1', 'doc1', 'test', '1', '{}', 'now'),
  ('ex2', 't2', 'doc2', 'test', '1', '{}', 'now');
INSERT INTO journal_entries
  (id, tenant_id, journal_code, entry_date, description, document_id, extraction_id, created_at) VALUES
  ('entry1', 't1', 'J', '2026-01-01', 'test', 'doc1', 'ex1', 'now'),
  ('entry2', 't2', 'J', '2026-01-01', 'test', 'doc2', 'ex2', 'now'),
  ('draft-entry', 't1', 'J', '2026-01-01', 'draft', 'doc1', 'ex1', 'now');
INSERT INTO journal_lines
  (id, tenant_id, entry_id, line_no, account_code, debit, credit) VALUES
  ('entry1-d', 't1', 'entry1', 1, '101', 100, 0),
  ('entry1-c', 't1', 'entry1', 2, '201', 0, 100),
  ('entry2-d', 't2', 'entry2', 1, '101', 100, 0),
  ('entry2-c', 't2', 'entry2', 2, '201', 0, 100);
UPDATE journal_entries SET status = 'POSTED', posted_at = 'now' WHERE id = 'entry1';
UPDATE journal_entries SET status = 'POSTED', posted_at = 'now' WHERE id = 'entry2';
INSERT INTO financial_accounts
  (id, tenant_id, kind, label, ledger_account_code, journal_code, created_at) VALUES
  ('account1', 't1', 'BANK', 'Bank', '521', 'J', 'now'),
  ('account1b', 't1', 'BANK', 'Bank 2', '521', 'J', 'now'),
  ('account2', 't2', 'BANK', 'Bank', '521', 'J', 'now');

SELECT pg_temp.assert_rejected($q$
  INSERT INTO extractions (id, tenant_id, document_id, model, schema_version, payload_json, created_at)
  VALUES ('bad-extraction', 't1', 'doc2', 'test', '1', '{}', 'now')
$q$);
SELECT pg_temp.assert_rejected($q$
  INSERT INTO journal_entries (id, tenant_id, journal_code, entry_date, description, document_id, created_at)
  VALUES ('bad-document-entry', 't1', 'J', '2026-01-01', 'test', 'doc2', 'now')
$q$);
SELECT pg_temp.assert_rejected($q$
  INSERT INTO journal_entries (id, tenant_id, journal_code, entry_date, description, extraction_id, created_at)
  VALUES ('bad-extraction-entry', 't1', 'J', '2026-01-01', 'test', 'ex2', 'now')
$q$);
SELECT pg_temp.assert_rejected($q$
  INSERT INTO journal_entries
    (id, tenant_id, journal_code, entry_date, description, reverses_entry_id, created_at)
  VALUES ('bad-reversal', 't1', 'J', '2026-01-01', 'test', 'entry2', 'now')
$q$);
SELECT pg_temp.assert_rejected($q$
  INSERT INTO journal_lines
    (id, tenant_id, entry_id, line_no, account_code, debit, credit, third_party_id)
  VALUES ('bad-party-line', 't1', 'entry1', 1, '101', 10, 0, 'party2')
$q$);
SELECT pg_temp.assert_rejected($q$
  INSERT INTO journal_lines (id, tenant_id, entry_id, line_no, account_code, debit, credit)
  VALUES ('bad-entry-line', 't1', 'entry2', 1, '101', 10, 0)
$q$);
INSERT INTO journal_lines
  (id, tenant_id, entry_id, line_no, account_code, debit, credit, third_party_id)
  VALUES ('valid-party-line', 't1', 'draft-entry', 1, '101', 10, 0, 'party1');
SELECT pg_temp.assert_rejected($q$
  INSERT INTO imputation_runs
    (id, tenant_id, entry_id, line_ref, candidates_json, model, prompt_version, output_json, created_at)
  VALUES ('bad-run', 't1', 'entry2', 'line', '[]', 'test', '1', '{}', 'now')
$q$);
INSERT INTO imputation_runs
  (id, tenant_id, entry_id, line_ref, candidates_json, model, prompt_version, output_json, created_at)
  VALUES ('valid-run', 't1', 'draft-entry', 'line', '[]', 'test', '1', '{}', 'now');
SELECT pg_temp.assert_rejected($q$
  INSERT INTO exemption_traces (id, tenant_id, entry_id, exemption, created_at)
  VALUES ('bad-exemption', 't1', 'entry2', 'test', 'now')
$q$);
INSERT INTO exemption_traces (id, tenant_id, entry_id, exemption, created_at)
  VALUES ('valid-exemption', 't1', 'draft-entry', 'test', 'now');
SELECT pg_temp.assert_rejected($q$
  INSERT INTO hitl_tasks (id, tenant_id, entry_id, created_at)
  VALUES ('bad-task-entry', 't1', 'entry2', 'now')
$q$);
SELECT pg_temp.assert_rejected($q$
  INSERT INTO hitl_tasks (id, tenant_id, entry_id, document_id, created_at)
  VALUES ('bad-task-document', 't1', 'entry1', 'doc2', 'now')
$q$);
INSERT INTO hitl_tasks (id, tenant_id, entry_id, document_id, created_at)
  VALUES ('task1', 't1', 'entry1', 'doc1', 'now');
SELECT pg_temp.assert_rejected($q$
  INSERT INTO hitl_reasons (id, tenant_id, task_id, reason_code, severity)
  VALUES ('bad-reason', 't2', 'task1', 'LOW_CONFIDENCE', 'WARNING')
$q$);
INSERT INTO hitl_reasons (id, tenant_id, task_id, reason_code, severity)
  VALUES ('valid-reason', 't1', 'task1', 'LOW_CONFIDENCE', 'WARNING');
SELECT pg_temp.assert_rejected($q$
  INSERT INTO financial_accounts
    (id, tenant_id, kind, label, ledger_account_code, journal_code, created_at)
  VALUES ('bad-financial-account', 't1', 'BANK', 'Bank', '521', 'J2', 'now')
$q$);
SELECT pg_temp.assert_rejected($q$
  INSERT INTO statement_lines
    (id, tenant_id, financial_account_id, document_id, line_no, value_date, label, amount_xof, created_at)
  VALUES ('bad-statement-account', 't1', 'account2', 'doc1', 1, '2026-01-01', 'test', 1, 'now')
$q$);
SELECT pg_temp.assert_rejected($q$
  INSERT INTO statement_lines
    (id, tenant_id, financial_account_id, document_id, line_no, value_date, label, amount_xof, created_at)
  VALUES ('bad-statement-document', 't1', 'account1', 'doc2', 1, '2026-01-01', 'test', 1, 'now')
$q$);
SELECT pg_temp.assert_rejected($q$
  INSERT INTO statement_lines
    (id, tenant_id, financial_account_id, document_id, line_no, value_date, label, amount_xof,
     match_status, matched_entry_id, created_at)
  VALUES ('bad-statement-entry', 't1', 'account1', 'doc1', 2, '2026-01-01', 'test', 1,
          'MATCHED', 'entry2', 'now')
$q$);
INSERT INTO statement_lines
  (id, tenant_id, financial_account_id, document_id, line_no, value_date, label, amount_xof,
   match_status, matched_entry_id, created_at)
  VALUES ('valid-statement', 't1', 'account1', 'doc1', 1, '2026-01-01', 'test', 1,
          'MATCHED', 'entry1', 'now');

SELECT pg_temp.assert_rejected($q$
  UPDATE statement_lines SET amount_xof = 2 WHERE id = 'valid-statement'
$q$);
SELECT pg_temp.assert_rejected($q$
  UPDATE statement_lines SET value_date = '2026-01-02' WHERE id = 'valid-statement'
$q$);
SELECT pg_temp.assert_rejected($q$
  UPDATE statement_lines SET label = 'edited' WHERE id = 'valid-statement'
$q$);
SELECT pg_temp.assert_rejected($q$
  UPDATE statement_lines SET bank_ref = 'reference' WHERE id = 'valid-statement'
$q$);
SELECT pg_temp.assert_rejected($q$
  UPDATE statement_lines SET is_fee = 1 WHERE id = 'valid-statement'
$q$);
SELECT pg_temp.assert_rejected($q$
  UPDATE statement_lines SET financial_account_id = 'account1b' WHERE id = 'valid-statement'
$q$);
SELECT pg_temp.assert_rejected($q$
  UPDATE statement_lines SET document_id = 'doc1b' WHERE id = 'valid-statement'
$q$);
SELECT pg_temp.assert_rejected($q$
  UPDATE statement_lines SET line_no = 3 WHERE id = 'valid-statement'
$q$);
SELECT pg_temp.assert_rejected($q$
  DELETE FROM statement_lines WHERE id = 'valid-statement'
$q$);
SELECT pg_temp.assert_rejected($q$
  INSERT INTO statement_lines
    (id, tenant_id, financial_account_id, document_id, line_no, value_date, label, amount_xof, created_at)
  VALUES ('duplicate-null-ref', 't1', 'account1', 'doc1b', 1, '2026-01-01', 'test', 1, 'now')
$q$);

INSERT INTO statement_lines
  (id, tenant_id, financial_account_id, document_id, line_no, value_date, label, amount_xof, created_at)
  VALUES ('transition-line', 't1', 'account1', 'doc1', 3, '2026-01-01', 'transition', 2, 'now');
UPDATE statement_lines SET match_status = 'SUGGESTED' WHERE id = 'transition-line';
SELECT pg_temp.assert_rejected($q$
  UPDATE statement_lines
  SET match_status = 'MATCHED', matched_entry_id = 'draft-entry'
  WHERE id = 'transition-line'
$q$);
SELECT pg_temp.assert_rejected($q$
  UPDATE statement_lines
  SET match_status = 'MATCHED', matched_entry_id = 'entry2'
  WHERE id = 'transition-line'
$q$);
UPDATE statement_lines
SET match_status = 'MATCHED', matched_entry_id = 'entry1'
WHERE id = 'transition-line';
SELECT pg_temp.assert_rejected($q$
  UPDATE statement_lines
  SET match_status = 'UNMATCHED', matched_entry_id = NULL
  WHERE id = 'transition-line'
$q$);
INSERT INTO audit_log
  (id, tenant_id, actor, action, entity, entity_id, at)
  VALUES ('statement-unmatch-audit', 't1', 'tester', 'UNMATCH_STATEMENT_LINE',
          'statement_lines', 'transition-line',
          to_char(clock_timestamp() + interval '1 second', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'));
UPDATE statement_lines
SET match_status = 'UNMATCHED', matched_entry_id = NULL
WHERE id = 'transition-line';
UPDATE statement_lines SET match_status = 'SUGGESTED' WHERE id = 'transition-line';
INSERT INTO audit_log
  (id, tenant_id, actor, action, entity, entity_id, at)
  VALUES ('statement-unmatch-audit-stale', 't1', 'tester', 'UNMATCH_STATEMENT_LINE',
          'statement_lines', 'transition-line',
          to_char(clock_timestamp() - interval '1 second', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'));
UPDATE statement_lines
SET match_status = 'MATCHED', matched_entry_id = 'entry1'
WHERE id = 'transition-line';
SELECT pg_temp.assert_rejected($q$
  UPDATE statement_lines
  SET match_status = 'UNMATCHED', matched_entry_id = NULL
  WHERE id = 'transition-line'
$q$);
INSERT INTO audit_log
  (id, tenant_id, actor, action, entity, entity_id, at)
  VALUES ('statement-unmatch-audit-2', 't1', 'tester', 'UNMATCH_STATEMENT_LINE',
          'statement_lines', 'transition-line',
          to_char(clock_timestamp() + interval '1 second', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'));
UPDATE statement_lines
SET match_status = 'UNMATCHED', matched_entry_id = NULL
WHERE id = 'transition-line';

ROLLBACK;
