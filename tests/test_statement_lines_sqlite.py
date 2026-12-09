import sqlite3
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]


class StatementLinesGuardTest(unittest.TestCase):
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
        self.db.commit()
        self.db.execute("PRAGMA foreign_keys = ON")
        self.db.executescript(
            (ROOT / "migrations/sqlite/0005_statement_line_guards.sql").read_text()
        )
        self.db.executescript((ROOT / "migrations/0007_reconciliation.sql").read_text())
        self.db.executescript(
            (ROOT / "migrations/sqlite/0007_reconciliation_guards.sql").read_text()
        )

        self.db.executemany(
            "INSERT INTO tenants (id, name, country_code, created_at) VALUES (?, ?, 'CI', 'now')",
            [("t1", "Tenant 1"), ("t2", "Tenant 2")],
        )
        self.db.executemany(
            "INSERT INTO journal_codes (tenant_id, code, label, kind) VALUES (?, 'J', 'Journal', 'MISC')",
            [("t1",), ("t2",)],
        )
        self.db.executemany(
            """INSERT INTO accounts (code, label, class, normal_balance)
               VALUES (?, ?, ?, 'DEBIT')""",
            [("101", "Debit", 1), ("201", "Credit", 2), ("521", "Bank", 5)],
        )
        self.db.executemany(
            """INSERT INTO source_documents
               (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at)
               VALUES (?, ?, 'BANK_STATEMENT', ?, ?, 'application/pdf', 'now')""",
            [
                ("doc1", "t1", "s3://doc1", "hash1"),
                ("doc2", "t1", "s3://doc2", "hash2"),
                ("doc-other", "t2", "s3://doc-other", "hash-other"),
            ],
        )
        self.db.executemany(
            """INSERT INTO financial_accounts
               (id, tenant_id, kind, label, ledger_account_code, journal_code, created_at)
               VALUES (?, ?, 'BANK', 'Bank', '521', 'J', 'now')""",
            [("account1", "t1"), ("account2", "t1"), ("account-other", "t2")],
        )
        for entry_id, tenant_id in (
            ("posted1", "t1"),
            ("draft1", "t1"),
            ("posted-other", "t2"),
        ):
            self.db.execute(
                """INSERT INTO journal_entries
                   (id, tenant_id, journal_code, entry_date, description, created_at)
                   VALUES (?, ?, 'J', '2026-01-01', 'test', 'now')""",
                (entry_id, tenant_id),
            )
        for entry_id, tenant_id in (("posted1", "t1"), ("posted-other", "t2")):
            self.db.executemany(
                """INSERT INTO journal_lines
                   (id, tenant_id, entry_id, line_no, account_code, debit, credit)
                   VALUES (?, ?, ?, ?, ?, ?, ?)""",
                [
                    (entry_id + "-d", tenant_id, entry_id, 1, "101", 100, 0),
                    (entry_id + "-c", tenant_id, entry_id, 2, "201", 0, 100),
                ],
            )
            self.db.execute(
                "UPDATE journal_entries SET status = 'POSTED', posted_at = 'now' WHERE id = ?",
                (entry_id,),
            )

    def tearDown(self):
        self.db.close()

    def _line(self, line_id, *, document_id="doc1", line_no=1, account_id="account1",
              label="statement line", amount=100, status="UNMATCHED", entry_id=None):
        self.db.execute(
            """INSERT INTO statement_lines
               (id, tenant_id, financial_account_id, document_id, line_no, value_date,
                label, amount_xof, match_status, matched_entry_id, created_at)
               VALUES (?, 't1', ?, ?, ?, '2026-01-01', ?, ?, ?, ?, 'now')""",
            (line_id, account_id, document_id, line_no, label, amount, status, entry_id),
        )

    def _rejected(self, statement, params=()):
        self.db.execute("SAVEPOINT expected_failure")
        try:
            with self.assertRaises(sqlite3.DatabaseError):
                self.db.execute(statement, params)
        finally:
            self.db.execute("ROLLBACK TO expected_failure")
            self.db.execute("RELEASE expected_failure")

    def _suggestion(self, suggestion_id, *, tenant_id="t1", line_id="suggestion-line",
                    entry_id="posted1"):
        self.db.execute(
            """INSERT INTO match_suggestions
               (id, tenant_id, statement_line_id, candidate_entry_id, score, rule_applied, created_at)
               VALUES (?, ?, ?, ?, 9000, 'AMOUNT_DATE', 'now')""",
            (suggestion_id, tenant_id, line_id, entry_id),
        )

    def test_imported_fields_and_deletion_are_immutable(self):
        self._line("immutable")
        for column, value in (
            ("amount_xof", 101),
            ("value_date", "2026-01-02"),
            ("label", "edited"),
            ("bank_ref", "reference"),
            ("is_fee", 1),
            ("financial_account_id", "account2"),
            ("document_id", "doc2"),
            ("line_no", 2),
        ):
            with self.subTest(column=column):
                self._rejected(
                    f"UPDATE statement_lines SET {column} = ? WHERE id = 'immutable'",
                    (value,),
                )
        self._rejected("DELETE FROM statement_lines WHERE id = 'immutable'")

    def test_null_reference_deduplication_is_scoped_to_account(self):
        self._line("first", document_id="doc1")
        self._rejected(
            """INSERT INTO statement_lines
               (id, tenant_id, financial_account_id, document_id, line_no, value_date,
                label, amount_xof, created_at)
               VALUES ('duplicate', 't1', 'account1', 'doc2', 1,
                       '2026-01-01', 'statement line', 100, 'now')"""
        )
        self._line("other-account", document_id="doc2", account_id="account2")

    def test_matching_transitions_and_posted_same_tenant_requirement(self):
        self._line("transition", line_no=3, label="transition")
        self.db.execute(
            "UPDATE statement_lines SET match_status = 'SUGGESTED' WHERE id = 'transition'"
        )
        for entry_id in ("draft1", "posted-other"):
            self._rejected(
                """UPDATE statement_lines
                   SET match_status = 'MATCHED', matched_entry_id = ?
                   WHERE id = 'transition'""",
                (entry_id,),
            )
        self.db.execute(
            """UPDATE statement_lines
               SET match_status = 'MATCHED', matched_entry_id = 'posted1'
               WHERE id = 'transition'"""
        )
        self._rejected(
            """UPDATE statement_lines
               SET match_status = 'UNMATCHED', matched_entry_id = NULL
               WHERE id = 'transition'"""
        )
        self.db.execute(
            """INSERT INTO audit_log
               (id, tenant_id, actor, action, entity, entity_id, at)
               VALUES ('audit-unmatch', 't1', 'tester', 'UNMATCH_STATEMENT_LINE',
                       'statement_lines', 'transition',
                       strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '+1 second'))"""
        )
        self.db.execute(
            """UPDATE statement_lines
               SET match_status = 'UNMATCHED', matched_entry_id = NULL
               WHERE id = 'transition'"""
        )
        self.db.execute(
            "UPDATE statement_lines SET match_status = 'SUGGESTED' WHERE id = 'transition'"
        )
        self.db.execute(
            """INSERT INTO audit_log
               (id, tenant_id, actor, action, entity, entity_id, at)
               VALUES ('audit-unmatch-stale', 't1', 'tester', 'UNMATCH_STATEMENT_LINE',
                       'statement_lines', 'transition',
                       strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-1 second'))"""
        )
        self.db.execute(
            """UPDATE statement_lines
               SET match_status = 'MATCHED', matched_entry_id = 'posted1'
               WHERE id = 'transition'"""
        )
        self._rejected(
            """UPDATE statement_lines
               SET match_status = 'UNMATCHED', matched_entry_id = NULL
               WHERE id = 'transition'"""
        )
        self.db.execute(
            """INSERT INTO audit_log
               (id, tenant_id, actor, action, entity, entity_id, at)
               VALUES ('audit-unmatch-2', 't1', 'tester', 'UNMATCH_STATEMENT_LINE',
                       'statement_lines', 'transition',
                       strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '+1 second'))"""
        )
        self.db.execute(
            """UPDATE statement_lines
               SET match_status = 'UNMATCHED', matched_entry_id = NULL
               WHERE id = 'transition'"""
        )
        self.assertEqual(
            self.db.execute(
                "SELECT match_status, matched_entry_id FROM statement_lines WHERE id = 'transition'"
            ).fetchone(),
            ("UNMATCHED", None),
        )

    def test_match_suggestions_are_tenant_scoped_and_append_only(self):
        self._line("suggestion-line")
        self._suggestion("suggestion-1")
        self._rejected(
            "UPDATE match_suggestions SET score = 1 WHERE id = 'suggestion-1'"
        )
        self._rejected("DELETE FROM match_suggestions WHERE id = 'suggestion-1'")
        self._rejected(
            """INSERT INTO match_suggestions
               (id, tenant_id, statement_line_id, candidate_entry_id, score, rule_applied, created_at)
               VALUES ('wrong-tenant', 't2', 'suggestion-line', 'posted1', 9000, 'AMOUNT_DATE', 'now')"""
        )
        self._rejected(
            """INSERT INTO match_suggestions
               (id, tenant_id, statement_line_id, candidate_entry_id, score, rule_applied, created_at)
               VALUES ('draft-candidate', 't1', 'suggestion-line', 'draft1', 9000, 'AMOUNT_DATE', 'now')"""
        )

    def test_reconciliation_window_defaults_to_provisional_three_days(self):
        self.assertEqual(
            self.db.execute(
                "SELECT reconciliation_date_window_days FROM tenants WHERE id = 't1'"
            ).fetchone(),
            (3,),
        )
        self._rejected(
            "UPDATE tenants SET reconciliation_date_window_days = 366 WHERE id = 't1'"
        )


if __name__ == "__main__":
    unittest.main()
