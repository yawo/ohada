import sqlite3
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]


class TenantIsolationMigrationTest(unittest.TestCase):
    def setUp(self):
        self.db = sqlite3.connect(":memory:")
        self.db.execute("PRAGMA foreign_keys = ON")
        for migration in (
            "migrations/0001_ledger.sql",
            "migrations/sqlite/0002_guards_sqlite.sql",
            "migrations/0003_money_routing.sql",
        ):
            self.db.executescript((ROOT / migration).read_text())
        self.db.execute("PRAGMA foreign_keys = OFF")
        self.db.executescript(
            "BEGIN;\n"
            + (ROOT / "migrations/sqlite/0004_tenant_isolation.sql").read_text()
        )
        self.assertEqual(self.db.execute("PRAGMA foreign_key_check").fetchall(), [])
        self.db.commit()
        self.db.execute("PRAGMA foreign_keys = ON")
        self.db.executescript(
            (ROOT / "migrations/sqlite/0005_statement_line_guards.sql").read_text()
        )

        self.db.executemany(
            "INSERT INTO tenants (id, name, country_code, created_at) VALUES (?, ?, 'CI', 'now')",
            [("t1", "Tenant 1"), ("t2", "Tenant 2")],
        )
        self.db.executemany(
            "INSERT INTO journal_codes (tenant_id, code, label, kind) VALUES (?, ?, 'Journal', 'MISC')",
            [("t1", "J"), ("t2", "J"), ("t2", "J2")],
        )
        self.db.executemany(
            """INSERT INTO accounts (code, label, class, normal_balance)
               VALUES (?, ?, ?, 'DEBIT')""",
            [("101", "Debit", 1), ("201", "Credit", 2), ("521", "Bank", 5)],
        )
        self.db.executemany(
            """INSERT INTO third_parties (id, tenant_id, kind, name, created_at)
               VALUES (?, ?, 'SUPPLIER', ?, 'now')""",
            [("party1", "t1", "Party 1"), ("party2", "t2", "Party 2")],
        )
        self.db.executemany(
            """INSERT INTO source_documents
               (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at)
               VALUES (?, ?, 'UPLOAD', ?, ?, 'application/pdf', 'now')""",
            [
                ("doc1", "t1", "s3://doc1", "hash1"),
                ("doc2", "t2", "s3://doc2", "hash2"),
            ],
        )
        self.db.executemany(
            """INSERT INTO extractions
               (id, tenant_id, document_id, model, schema_version, payload_json, created_at)
               VALUES (?, ?, ?, 'test', '1', '{}', 'now')""",
            [("ex1", "t1", "doc1"), ("ex2", "t2", "doc2")],
        )
        self._entry("entry1", "t1", document_id="doc1", extraction_id="ex1")
        self._entry("entry2", "t2", document_id="doc2", extraction_id="ex2")
        self._entry("draft1", "t1", document_id="doc1", extraction_id="ex1")
        self.db.executemany(
            """INSERT INTO journal_lines
               (id, tenant_id, entry_id, line_no, account_code, debit, credit)
               VALUES (?, 't1', 'entry1', ?, ?, ?, ?)""",
            [("entry1-d", 1, "101", 100, 0), ("entry1-c", 2, "201", 0, 100)],
        )
        self.db.execute(
            "UPDATE journal_entries SET status = 'POSTED', posted_at = 'now' WHERE id = 'entry1'"
        )
        self.db.executemany(
            """INSERT INTO journal_lines
               (id, tenant_id, entry_id, line_no, account_code, debit, credit)
               VALUES (?, 't2', 'entry2', ?, ?, ?, ?)""",
            [("entry2-d", 1, "101", 100, 0), ("entry2-c", 2, "201", 0, 100)],
        )
        self.db.execute(
            "UPDATE journal_entries SET status = 'POSTED', posted_at = 'now' WHERE id = 'entry2'"
        )
        self.db.executemany(
            """INSERT INTO financial_accounts
               (id, tenant_id, kind, label, ledger_account_code, journal_code, created_at)
               VALUES (?, ?, 'BANK', 'Bank', '521', ?, 'now')""",
            [("account1", "t1", "J"), ("account2", "t2", "J")],
        )

    def tearDown(self):
        self.db.close()

    def _entry(self, entry_id, tenant_id, document_id=None, extraction_id=None, reversal=None):
        self.db.execute(
            """INSERT INTO journal_entries
               (id, tenant_id, journal_code, entry_date, description, document_id,
                extraction_id, reverses_entry_id, created_at)
               VALUES (?, ?, 'J', '2026-01-01', 'test', ?, ?, ?, 'now')""",
            (entry_id, tenant_id, document_id, extraction_id, reversal),
        )

    def _rejected(self, statement, params=()):
        self.db.execute("SAVEPOINT expected_failure")
        try:
            with self.assertRaises(sqlite3.DatabaseError):
                self.db.execute(statement, params)
        finally:
            self.db.execute("ROLLBACK TO expected_failure")
            self.db.execute("RELEASE expected_failure")

    def test_extractions_and_journal_entries_are_tenant_scoped(self):
        self._rejected(
            """INSERT INTO extractions
               (id, tenant_id, document_id, model, schema_version, payload_json, created_at)
               VALUES ('bad-extraction', 't1', 'doc2', 'test', '1', '{}', 'now')"""
        )
        self._rejected(
            """INSERT INTO journal_entries
               (id, tenant_id, journal_code, entry_date, description, document_id, created_at)
               VALUES ('bad-document-entry', 't1', 'J', '2026-01-01', 'test', 'doc2', 'now')"""
        )
        self._rejected(
            """INSERT INTO journal_entries
               (id, tenant_id, journal_code, entry_date, description, extraction_id, created_at)
               VALUES ('bad-extraction-entry', 't1', 'J', '2026-01-01', 'test', 'ex2', 'now')"""
        )
        self._rejected(
            """INSERT INTO journal_entries
               (id, tenant_id, journal_code, entry_date, description, reverses_entry_id, created_at)
               VALUES ('bad-reversal', 't1', 'J', '2026-01-01', 'test', 'entry2', 'now')"""
        )
        self._entry("valid-entry", "t1", document_id="doc1", extraction_id="ex1")

    def test_journal_lines_and_related_records_are_tenant_scoped(self):
        self._rejected(
            """INSERT INTO journal_lines
               (id, tenant_id, entry_id, line_no, account_code, debit, credit, third_party_id)
               VALUES ('bad-party-line', 't1', 'entry1', 1, '101', 10, 0, 'party2')"""
        )
        self._rejected(
            """INSERT INTO journal_lines
               (id, tenant_id, entry_id, line_no, account_code, debit, credit)
               VALUES ('bad-entry-line', 't1', 'entry2', 1, '101', 10, 0)"""
        )
        self.db.execute(
            """INSERT INTO journal_lines
               (id, tenant_id, entry_id, line_no, account_code, debit, credit, third_party_id)
               VALUES ('valid-party-line', 't1', 'draft1', 1, '101', 10, 0, 'party1')"""
        )
        self._rejected(
            """INSERT INTO imputation_runs
               (id, tenant_id, entry_id, line_ref, candidates_json, model, prompt_version, output_json, created_at)
               VALUES ('bad-run', 't1', 'entry2', 'line', '[]', 'test', '1', '{}', 'now')"""
        )
        self.db.execute(
            """INSERT INTO imputation_runs
               (id, tenant_id, entry_id, line_ref, candidates_json, model, prompt_version, output_json, created_at)
               VALUES ('valid-run', 't1', 'draft1', 'line', '[]', 'test', '1', '{}', 'now')"""
        )
        self._rejected(
            """INSERT INTO exemption_traces (id, tenant_id, entry_id, exemption, created_at)
               VALUES ('bad-exemption', 't1', 'entry2', 'test', 'now')"""
        )
        self.db.execute(
            """INSERT INTO exemption_traces (id, tenant_id, entry_id, exemption, created_at)
               VALUES ('valid-exemption', 't1', 'draft1', 'test', 'now')"""
        )

    def test_hitl_relationships_are_tenant_scoped(self):
        self._rejected(
            """INSERT INTO hitl_tasks (id, tenant_id, entry_id, created_at)
               VALUES ('bad-task-entry', 't1', 'entry2', 'now')"""
        )
        self._rejected(
            """INSERT INTO hitl_tasks (id, tenant_id, entry_id, document_id, created_at)
               VALUES ('bad-task-document', 't1', 'entry1', 'doc2', 'now')"""
        )
        self.db.execute(
            """INSERT INTO hitl_tasks (id, tenant_id, entry_id, document_id, created_at)
               VALUES ('task1', 't1', 'entry1', 'doc1', 'now')"""
        )
        self._rejected(
            """INSERT INTO hitl_reasons (id, tenant_id, task_id, reason_code, severity)
               VALUES ('bad-reason', 't2', 'task1', 'LOW_CONFIDENCE', 'WARNING')"""
        )
        self.db.execute(
            """INSERT INTO hitl_reasons (id, tenant_id, task_id, reason_code, severity)
               VALUES ('valid-reason', 't1', 'task1', 'LOW_CONFIDENCE', 'WARNING')"""
        )

    def test_statement_lines_and_financial_accounts_are_tenant_scoped(self):
        self._rejected(
            """INSERT INTO financial_accounts
               (id, tenant_id, kind, label, ledger_account_code, journal_code, created_at)
               VALUES ('bad-financial-account', 't1', 'BANK', 'Bank', '521', 'J2', 'now')"""
        )
        for account_id, document_id, entry_id in (
            ("account2", "doc1", None),
            ("account1", "doc2", None),
            ("account1", "doc1", "entry2"),
        ):
            self._rejected(
                """INSERT INTO statement_lines
                   (id, tenant_id, financial_account_id, document_id, line_no, value_date,
                    label, amount_xof, match_status, matched_entry_id, created_at)
                   VALUES (?, 't1', ?, ?, ?, '2026-01-01', 'test', 1, ?, ?, 'now')""",
                (
                    "bad-statement-" + str(account_id) + str(document_id) + str(entry_id),
                    account_id,
                    document_id,
                    1 if entry_id is None else 2,
                    "MATCHED" if entry_id else "UNMATCHED",
                    entry_id,
                ),
            )
        self.db.execute(
            """INSERT INTO statement_lines
               (id, tenant_id, financial_account_id, document_id, line_no, value_date,
                label, amount_xof, match_status, matched_entry_id, created_at)
               VALUES ('valid-statement', 't1', 'account1', 'doc1', 1,
                       '2026-01-01', 'test', 1, 'MATCHED', 'entry1', 'now')"""
        )


class TenantColumnBackfillTest(unittest.TestCase):
    def test_migration_backfills_tenant_ids_from_existing_parents(self):
        db = sqlite3.connect(":memory:")
        db.execute("PRAGMA foreign_keys = ON")
        for migration in (
            "migrations/0001_ledger.sql",
            "migrations/sqlite/0002_guards_sqlite.sql",
            "migrations/0003_money_routing.sql",
        ):
            db.executescript((ROOT / migration).read_text())

        db.execute(
            "INSERT INTO tenants (id, name, country_code, created_at) VALUES ('t1', 'Tenant', 'CI', 'now')"
        )
        db.execute(
            "INSERT INTO journal_codes (tenant_id, code, label, kind) VALUES ('t1', 'J', 'Journal', 'MISC')"
        )
        db.execute(
            "INSERT INTO accounts (code, label, class, normal_balance) VALUES ('101', 'Debit', 1, 'DEBIT')"
        )
        db.execute(
            """INSERT INTO source_documents
               (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at)
               VALUES ('doc', 't1', 'UPLOAD', 's3://doc', 'hash', 'application/pdf', 'now')"""
        )
        db.execute(
            """INSERT INTO extractions
               (id, document_id, model, schema_version, payload_json, created_at)
               VALUES ('extraction', 'doc', 'test', '1', '{}', 'now')"""
        )
        db.execute(
            """INSERT INTO journal_entries
               (id, tenant_id, journal_code, entry_date, description, document_id, extraction_id, created_at)
               VALUES ('entry', 't1', 'J', '2026-01-01', 'test', 'doc', 'extraction', 'now')"""
        )
        db.execute(
            """INSERT INTO journal_lines
               (id, entry_id, line_no, account_code, debit, credit)
               VALUES ('line', 'entry', 1, '101', 10, 0)"""
        )
        db.execute(
            """INSERT INTO imputation_runs
               (id, entry_id, line_ref, candidates_json, model, prompt_version, output_json, created_at)
               VALUES ('run', 'entry', 'line', '[]', 'test', '1', '{}', 'now')"""
        )
        db.execute(
            """INSERT INTO hitl_tasks (id, tenant_id, entry_id, created_at)
               VALUES ('task', 't1', 'entry', 'now')"""
        )
        db.execute(
            """INSERT INTO hitl_reasons (id, task_id, reason_code, severity)
               VALUES ('reason', 'task', 'LOW_CONFIDENCE', 'WARNING')"""
        )
        db.execute(
            """INSERT INTO exemption_traces (id, entry_id, exemption, created_at)
               VALUES ('trace', 'entry', 'test', 'now')"""
        )

        db.commit()
        db.execute("PRAGMA foreign_keys = OFF")
        db.executescript(
            "BEGIN;\n"
            + (ROOT / "migrations/sqlite/0004_tenant_isolation.sql").read_text()
        )
        self.assertEqual(db.execute("PRAGMA foreign_key_check").fetchall(), [])
        db.commit()
        db.execute("PRAGMA foreign_keys = ON")
        for table, row_id in (
            ("extractions", "extraction"),
            ("journal_lines", "line"),
            ("imputation_runs", "run"),
            ("hitl_reasons", "reason"),
            ("exemption_traces", "trace"),
        ):
            with self.subTest(table=table):
                self.assertEqual(
                    db.execute(
                        f"SELECT tenant_id FROM {table} WHERE id = ?", (row_id,)
                    ).fetchone(),
                    ("t1",),
                )
        db.close()


if __name__ == "__main__":
    unittest.main()
