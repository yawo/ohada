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
  ('t2', 'J', 'Journal', 'MISC');
INSERT INTO accounts (code, label, class, normal_balance, is_postable) VALUES
  ('101', 'Debit', 1, 'DEBIT', 1),
  ('201', 'Credit', 2, 'CREDIT', 1),
  ('301', 'Non-postable', 3, 'DEBIT', 0);

INSERT INTO journal_entries (id, tenant_id, journal_code, entry_date, description, created_at)
  VALUES ('target', 't1', 'J', '2026-01-01', 'target', 'now');
INSERT INTO journal_lines (id, tenant_id, entry_id, line_no, account_code, debit, credit) VALUES
  ('target-d', 't1', 'target', 1, '101', 100, 0),
  ('target-c', 't1', 'target', 2, '201', 0, 100);
UPDATE journal_entries SET status = 'POSTED', posted_at = 'now' WHERE id = 'target';

INSERT INTO journal_entries (id, tenant_id, journal_code, entry_date, description, created_at)
  VALUES ('other-target', 't2', 'J', '2026-01-01', 'other target', 'now');
INSERT INTO journal_lines (id, tenant_id, entry_id, line_no, account_code, debit, credit) VALUES
  ('other-target-d', 't2', 'other-target', 1, '101', 100, 0),
  ('other-target-c', 't2', 'other-target', 2, '201', 0, 100);
UPDATE journal_entries SET status = 'POSTED', posted_at = 'now' WHERE id = 'other-target';
INSERT INTO journal_entries (id, tenant_id, journal_code, entry_date, description, created_at)
  VALUES ('draft-target', 't1', 'J', '2026-01-01', 'draft target', 'now');

SELECT pg_temp.assert_rejected($q$
  INSERT INTO journal_entries (id, tenant_id, journal_code, entry_date, description, status, created_at, posted_at)
  VALUES ('direct-posted', 't1', 'J', '2026-01-01', 'direct', 'POSTED', 'now', 'now')
$q$);
SELECT pg_temp.assert_rejected($q$
  INSERT INTO journal_entries (id, tenant_id, journal_code, entry_date, description, reverses_entry_id, created_at)
  VALUES ('unposted-reversal', 't1', 'J', '2026-01-01', 'invalid', 'draft-target', 'now')
$q$);
SELECT pg_temp.assert_rejected($q$
  INSERT INTO journal_entries (id, tenant_id, journal_code, entry_date, description, reverses_entry_id, created_at)
  VALUES ('cross-tenant-reversal', 't1', 'J', '2026-01-01', 'invalid', 'other-target', 'now')
$q$);
SELECT pg_temp.assert_rejected($q$
  INSERT INTO journal_lines (id, tenant_id, entry_id, line_no, account_code, debit, credit)
  VALUES ('non-postable-line', 't1', 'draft-target', 1, '301', 100, 0)
$q$);

INSERT INTO journal_entries (id, tenant_id, journal_code, entry_date, description, reverses_entry_id, created_at)
  VALUES ('first-reversal', 't1', 'J', '2026-01-01', 'reversal', 'target', 'now');
SELECT pg_temp.assert_rejected($q$
  INSERT INTO journal_entries (id, tenant_id, journal_code, entry_date, description, reverses_entry_id, created_at)
  VALUES ('second-reversal', 't1', 'J', '2026-01-01', 'duplicate', 'target', 'now')
$q$);
DELETE FROM journal_entries WHERE id = 'first-reversal';

INSERT INTO journal_entries (id, tenant_id, journal_code, entry_date, description, reverses_entry_id, created_at)
  VALUES ('wrong-reversal', 't1', 'J', '2026-01-01', 'wrong amount', 'target', 'now');
INSERT INTO journal_lines (id, tenant_id, entry_id, line_no, account_code, debit, credit) VALUES
  ('wrong-reversal-d', 't1', 'wrong-reversal', 1, '201', 99, 0),
  ('wrong-reversal-c', 't1', 'wrong-reversal', 2, '101', 0, 99);
SELECT pg_temp.assert_rejected($q$
  UPDATE journal_entries SET status = 'POSTED', posted_at = 'now' WHERE id = 'wrong-reversal'
$q$);
DELETE FROM journal_lines WHERE entry_id = 'wrong-reversal';
DELETE FROM journal_entries WHERE id = 'wrong-reversal';

INSERT INTO journal_entries (id, tenant_id, journal_code, entry_date, description, reverses_entry_id, created_at)
  VALUES ('valid-reversal', 't1', 'J', '2026-01-01', 'valid reversal', 'target', 'now');
INSERT INTO journal_lines (id, tenant_id, entry_id, line_no, account_code, debit, credit) VALUES
  ('valid-reversal-d', 't1', 'valid-reversal', 1, '201', 100, 0),
  ('valid-reversal-c', 't1', 'valid-reversal', 2, '101', 0, 100);
UPDATE journal_entries SET status = 'POSTED', posted_at = 'now' WHERE id = 'valid-reversal';

INSERT INTO hitl_tasks (id, tenant_id, entry_id, created_at) VALUES ('task', 't1', 'target', 'now');
SELECT pg_temp.assert_rejected($q$UPDATE hitl_tasks SET assigned_to = 'user' WHERE id = 'task'$q$);
SELECT pg_temp.assert_rejected($q$DELETE FROM hitl_tasks WHERE id = 'task'$q$);

ROLLBACK;
