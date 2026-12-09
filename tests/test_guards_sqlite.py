import sqlite3
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]


class GuardMigrationTest(unittest.TestCase):
    def setUp(self):
        self.db = sqlite3.connect(":memory:")
        self.db.execute("PRAGMA foreign_keys = ON")
        self.db.executescript((ROOT / "migrations/0001_ledger.sql").read_text())
        self.db.executescript((ROOT / "migrations/sqlite/0002_guards_sqlite.sql").read_text())
        self.db.executescript((ROOT / "migrations/0003_money_routing.sql").read_text())
        self.db.execute("PRAGMA foreign_keys = OFF")
        self.db.executescript(
            "BEGIN;\n"
            + (ROOT / "migrations/sqlite/0004_tenant_isolation.sql").read_text()
        )
        self.assertEqual(self.db.execute("PRAGMA foreign_key_check").fetchall(), [])
        self.db.commit()
        self.db.execute("PRAGMA foreign_keys = ON")
        self.db.executemany(
            "INSERT INTO tenants (id, name, country_code, created_at) VALUES (?, ?, 'CI', 'now')",
            [("t1", "Tenant 1"), ("t2", "Tenant 2")],
        )
        self.db.executemany(
            "INSERT INTO journal_codes (tenant_id, code, label, kind) VALUES (?, 'J', 'Journal', 'MISC')",
            [("t1",), ("t2",)],
        )
        self.db.executemany(
            """INSERT INTO accounts (code, label, class, normal_balance, is_postable)
               VALUES (?, ?, ?, 'DEBIT', ?)""",
            [("101", "Debit", 1, 1), ("201", "Credit", 2, 1), ("301", "Non-postable", 3, 0)],
        )
        self._entry("target", "t1")
        self._lines("target", "101", "201", 100)
        self._post("target")
        self._entry("other_target", "t2")
        self._lines("other_target", "101", "201", 100)
        self._post("other_target")
        self._entry("draft_target", "t1")

    def tearDown(self):
        self.db.close()

    def _entry(self, entry_id, tenant_id="t1", reversal=None, status="DRAFT"):
        self.db.execute(
            """INSERT INTO journal_entries
               (id, tenant_id, journal_code, entry_date, description, status, reverses_entry_id, created_at, posted_at)
               VALUES (?, ?, 'J', '2026-01-01', 'test', ?, ?, 'now', ?)""",
            (entry_id, tenant_id, status, reversal, "now" if status == "POSTED" else None),
        )

    def _lines(self, entry_id, debit_account, credit_account, amount):
        tenant_id = self.db.execute(
            "SELECT tenant_id FROM journal_entries WHERE id = ?", (entry_id,)
        ).fetchone()[0]
        self.db.executemany(
            """INSERT INTO journal_lines
               (id, tenant_id, entry_id, line_no, account_code, debit, credit)
               VALUES (?, ?, ?, ?, ?, ?, ?)""",
            [
                (entry_id + "-d", tenant_id, entry_id, 1, debit_account, amount, 0),
                (entry_id + "-c", tenant_id, entry_id, 2, credit_account, 0, amount),
            ],
        )

    def _post(self, entry_id):
        self.db.execute("UPDATE journal_entries SET status = 'POSTED', posted_at = 'now' WHERE id = ?", (entry_id,))

    def _rejected(self, statement, params=()):
        self.db.execute("SAVEPOINT expected_failure")
        try:
            with self.assertRaises(sqlite3.DatabaseError):
                self.db.execute(statement, params)
        finally:
            self.db.execute("ROLLBACK TO expected_failure")
            self.db.execute("RELEASE expected_failure")

    def test_posted_insert_and_account_postability(self):
        self._rejected(
            """INSERT INTO journal_entries
               (id, tenant_id, journal_code, entry_date, description, status, created_at, posted_at)
               VALUES ('direct', 't1', 'J', '2026-01-01', 'direct', 'POSTED', 'now', 'now')"""
        )
        with self.assertRaisesRegex(sqlite3.IntegrityError, "compte non postable"):
            self.db.execute(
                """INSERT INTO journal_lines
                   (id, tenant_id, entry_id, line_no, account_code, debit, credit)
                   VALUES ('bad-account', 't1', 'draft_target', 1, '301', 100, 0)"""
            )

    def test_reversal_target_tenant_and_uniqueness(self):
        self._rejected(
            """INSERT INTO journal_entries
               (id, tenant_id, journal_code, entry_date, description, reverses_entry_id, created_at)
               VALUES ('bad-draft-target', 't1', 'J', '2026-01-01', 'test', 'draft_target', 'now')"""
        )
        self._rejected(
            """INSERT INTO journal_entries
               (id, tenant_id, journal_code, entry_date, description, reverses_entry_id, created_at)
               VALUES ('bad-tenant', 't1', 'J', '2026-01-01', 'test', 'other_target', 'now')"""
        )
        self._entry("first_reversal", reversal="target")
        self._rejected(
            """INSERT INTO journal_entries
               (id, tenant_id, journal_code, entry_date, description, reverses_entry_id, created_at)
               VALUES ('second_reversal', 't1', 'J', '2026-01-01', 'test', 'target', 'now')"""
        )

    def test_reversal_amount_and_valid_posting(self):
        self._entry("wrong_reversal", reversal="target")
        self._lines("wrong_reversal", "201", "101", 99)
        self._rejected(
            "UPDATE journal_entries SET status = 'POSTED', posted_at = 'now' WHERE id = 'wrong_reversal'"
        )
        self.db.execute("DELETE FROM journal_lines WHERE entry_id = 'wrong_reversal'")
        self.db.execute("DELETE FROM journal_entries WHERE id = 'wrong_reversal'")
        self._entry("correct_reversal", reversal="target")
        self._lines("correct_reversal", "201", "101", 100)
        self._post("correct_reversal")
        self.assertEqual(
            self.db.execute("SELECT status FROM journal_entries WHERE id = 'correct_reversal'").fetchone()[0],
            "POSTED",
        )

    def test_posted_hitl_task_is_immutable(self):
        self.db.execute(
            "INSERT INTO hitl_tasks (id, tenant_id, entry_id, created_at) VALUES ('task', 't1', 'target', 'now')"
        )
        with self.assertRaisesRegex(sqlite3.IntegrityError, "tache HITL"):
            self.db.execute("UPDATE hitl_tasks SET assigned_to = 'user' WHERE id = 'task'")
        with self.assertRaisesRegex(sqlite3.IntegrityError, "tache HITL"):
            self.db.execute("DELETE FROM hitl_tasks WHERE id = 'task'")


if __name__ == "__main__":
    unittest.main()
