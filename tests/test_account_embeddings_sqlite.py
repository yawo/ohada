import json
import sqlite3
import unittest
from pathlib import Path

import sqlite_vec


ROOT = Path(__file__).resolve().parents[1]


class AccountEmbeddingsSqliteTest(unittest.TestCase):
    def setUp(self):
        self.db = sqlite3.connect(":memory:")
        sqlite_vec.load(self.db)
        self.db.execute("PRAGMA foreign_keys = ON")
        self.db.executescript((ROOT / "migrations/0001_ledger.sql").read_text())
        self.db.executescript(
            (ROOT / "migrations/sqlite/0006_account_embeddings_sqlite.sql").read_text()
        )
        self.db.executemany(
            """INSERT INTO accounts (code, label, class, normal_balance)
               VALUES (?, ?, 9, 'DEBIT')""",
            [
                ("99901", "FAKE fixture account 1",),
                ("99902", "FAKE fixture account 2",),
                ("99903", "FAKE fixture account 3",),
            ],
        )
        vectors = [
            [1.0] + [0.0] * 1023,
            [0.8, 0.6] + [0.0] * 1022,
            [0.0, 1.0] + [0.0] * 1022,
        ]
        self.db.executemany(
            """INSERT INTO account_embeddings
               (account_code, embedding, model, model_version)
               VALUES (?, ?, 'fake-test-model', 'fake-test-version')""",
            [
                (code, json.dumps(vector))
                for code, vector in zip(("99901", "99902", "99903"), vectors)
            ],
        )

    def tearDown(self):
        self.db.close()

    def test_top_two_of_three_fake_1024_dimension_vectors(self):
        rows = self.db.execute(
            """SELECT account_code, distance FROM account_embeddings
               WHERE embedding MATCH ? AND k = 2 ORDER BY distance""",
            (json.dumps([1.0] + [0.0] * 1023),),
        ).fetchall()

        self.assertEqual([row[0] for row in rows], ["99901", "99902"])

    def test_rejects_wrong_embedding_dimension(self):
        with self.assertRaisesRegex(sqlite3.OperationalError, "Dimension mismatch"):
            self.db.execute(
                """INSERT INTO account_embeddings
                   (account_code, embedding, model, model_version)
                   VALUES ('99901', ?, 'fake-test-model', 'fake-test-version')""",
                (json.dumps([1.0, 0.0, 0.0]),),
            )


if __name__ == "__main__":
    unittest.main()
