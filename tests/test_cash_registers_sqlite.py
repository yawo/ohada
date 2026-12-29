"""Migration 0042 (#210) : rejeu 0003 puis 0042 sur une base portant
déjà une banque, un compte Mobile Money et des lignes de relevé.
Conservation à l'identique, index anti-doublon toujours actif,
caisse CASH acceptée, doublon de compte 57x refusé, arrêté immuable.
"""

import sqlite3
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def read_sql(relative):
    return (ROOT / relative).read_text(encoding="utf-8")


class CashRegistersMigrationTest(unittest.TestCase):
    def setUp(self):
        self.db = sqlite3.connect(":memory:")
        self.db.executescript(
            """
            CREATE TABLE tenants (id TEXT PRIMARY KEY);
            CREATE TABLE accounts (code TEXT PRIMARY KEY);
            CREATE TABLE journal_codes (
              tenant_id TEXT NOT NULL, code TEXT NOT NULL,
              PRIMARY KEY (tenant_id, code)
            );
            CREATE TABLE source_documents (id TEXT PRIMARY KEY, tenant_id TEXT);
            CREATE TABLE journal_entries (id TEXT PRIMARY KEY, tenant_id TEXT);
            INSERT INTO tenants VALUES ('t1');
            INSERT INTO accounts VALUES ('521'), ('551'), ('571'), ('658'), ('758');
            INSERT INTO journal_codes VALUES
              ('t1', 'BQ'), ('t1', 'MM'), ('t1', 'CA');
            INSERT INTO source_documents VALUES ('doc1', 't1');
            """
        )
        self.db.executescript(read_sql("migrations/0003_money_routing.sql"))
        # Index composite créé par 0004 sur le vrai schéma.
        self.db.execute(
            "CREATE UNIQUE INDEX uq_financial_accounts_tenant_id "
            "ON financial_accounts (tenant_id, id)"
        )
        self.db.executescript(
            """
            INSERT INTO financial_accounts
              (id, tenant_id, kind, label, mm_operator, external_ref,
               ledger_account_code, journal_code, is_active, created_at)
            VALUES
              ('fa-bank', 't1', 'BANK', 'Banque', NULL, 'IBAN1', '521', 'BQ', 1, 'now'),
              ('fa-mm', 't1', 'MOBILE_MONEY', 'Wave', 'WAVE', '77000', '551', 'MM', 1, 'now');
            INSERT INTO statement_lines
              (id, tenant_id, financial_account_id, document_id, line_no,
               value_date, label, amount_xof, bank_ref, created_at)
            VALUES
              ('sl1', 't1', 'fa-bank', 'doc1', 1, '2026-12-01', 'Virement', 54000, 'REF-1', 'now'),
              ('sl2', 't1', 'fa-mm', 'doc1', 2, '2026-12-02', 'Wave', -10000, 'REF-2', 'now');
            """
        )
        self.db.execute("PRAGMA foreign_keys = OFF")
        self.db.executescript(read_sql("migrations/sqlite/0042_cash_registers.sql"))
        self.db.execute("PRAGMA foreign_keys = ON")

    def test_existing_rows_conserved(self):
        rows = self.db.execute(
            "SELECT id, kind, label, mm_operator, external_ref, "
            "ledger_account_code, journal_code, is_active, created_at, "
            "cash_shortage_account_code, cash_overage_account_code "
            "FROM financial_accounts ORDER BY id"
        ).fetchall()
        self.assertEqual(
            rows,
            [
                ("fa-bank", "BANK", "Banque", None, "IBAN1", "521", "BQ", 1, "now", None, None),
                ("fa-mm", "MOBILE_MONEY", "Wave", "WAVE", "77000", "551", "MM", 1, "now", None, None),
            ],
        )
        lines = self.db.execute(
            "SELECT id, financial_account_id FROM statement_lines ORDER BY id"
        ).fetchall()
        self.assertEqual(lines, [("sl1", "fa-bank"), ("sl2", "fa-mm")])
        self.assertEqual(self.db.execute("PRAGMA foreign_key_check").fetchall(), [])

    def test_reference_dedup_index_still_active(self):
        with self.assertRaises(sqlite3.IntegrityError):
            self.db.execute(
                "INSERT INTO statement_lines "
                "(id, tenant_id, financial_account_id, document_id, line_no, "
                " value_date, label, amount_xof, bank_ref, created_at) "
                "VALUES ('sl3', 't1', 'fa-bank', 'doc1', 3, '2026-12-03', "
                "        'Doublon', 100, 'REF-1', 'now')"
            )

    def test_cash_register_and_unique_ledger(self):
        self.db.execute(
            "INSERT INTO financial_accounts "
            "(id, tenant_id, kind, label, ledger_account_code, journal_code, "
            " created_at, cash_shortage_account_code, cash_overage_account_code) "
            "VALUES ('fa-cash', 't1', 'CASH', 'Caisse siège', '571', 'CA', "
            "        'now', '658', '758')"
        )
        with self.assertRaises(sqlite3.IntegrityError):
            self.db.execute(
                "INSERT INTO financial_accounts "
                "(id, tenant_id, kind, label, ledger_account_code, journal_code, created_at) "
                "VALUES ('fa-cash-2', 't1', 'CASH', 'Autre caisse', '571', 'CA', 'now')"
            )
        with self.assertRaises(sqlite3.IntegrityError):
            self.db.execute(
                "INSERT INTO financial_accounts "
                "(id, tenant_id, kind, label, ledger_account_code, journal_code, created_at) "
                "VALUES ('fa-bad', 't1', 'CASH', 'Fausse caisse', '521', 'CA', 'now')"
            )

    def test_cash_count_immutable(self):
        self.db.execute(
            "INSERT INTO financial_accounts "
            "(id, tenant_id, kind, label, ledger_account_code, journal_code, created_at) "
            "VALUES ('fa-cash', 't1', 'CASH', 'Caisse siège', '571', 'CA', 'now')"
        )
        self.db.execute(
            "INSERT INTO cash_counts "
            "(id, tenant_id, financial_account_id, count_date, counted_xof, "
            " theoretical_xof, variance_xof, created_at, created_by) "
            "VALUES ('cc1', 't1', 'fa-cash', '2026-12-02', 17000, 20000, -3000, 'now', 'test')"
        )
        with self.assertRaises(sqlite3.IntegrityError):
            self.db.execute("UPDATE cash_counts SET counted_xof = 1 WHERE id = 'cc1'")
        with self.assertRaises(sqlite3.IntegrityError):
            self.db.execute("DELETE FROM cash_counts WHERE id = 'cc1'")
        # Régularisation posée une fois, puis comptabilisée une fois.
        self.db.execute("INSERT INTO journal_entries VALUES ('e1', 't1')")
        self.db.execute(
            "UPDATE cash_counts SET variance_entry_id = 'e1' WHERE id = 'cc1'"
        )
        self.db.execute(
            "UPDATE cash_counts SET variance_posted_at = 'now' WHERE id = 'cc1'"
        )
        with self.assertRaises(sqlite3.IntegrityError):
            self.db.execute(
                "UPDATE cash_counts SET variance_posted_at = 'later' WHERE id = 'cc1'"
            )


if __name__ == "__main__":
    unittest.main()
