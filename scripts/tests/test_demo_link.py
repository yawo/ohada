#!/usr/bin/env python3
"""Procédure opérateur lien de démo (#164) sur SQLite jetable.

Rejeu : `python3 -m unittest scripts.tests.test_demo_link` ou
`python3 scripts/tests/test_demo_link.py`. Fixtures uniquement,
aucun lien réel : le code émis ici ne vaut que pour la base jetable.
"""

from __future__ import annotations

import hashlib
import hmac
import os
import sqlite3
import subprocess
import sys
import tempfile
import time
import unittest
from unittest import mock
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
KEY = "cle-fictive-demo-link-0123456789abcdef"


class DemoLinkScriptTest(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.db_path = Path(self.tmp.name) / "demo.db"
        conn = sqlite3.connect(self.db_path)
        conn.execute("CREATE TABLE tenants (id TEXT PRIMARY KEY)")
        conn.execute("INSERT INTO tenants VALUES ('tenant-demo-fictif'), ('tenant-reel')")
        conn.execute(
            "CREATE TABLE audit_log (id TEXT PRIMARY KEY, tenant_id TEXT, actor TEXT, "
            "action TEXT, entity TEXT, entity_id TEXT, detail_json TEXT, at TEXT)"
        )
        conn.execute(
            "CREATE TABLE api_auth_state (token_hash TEXT PRIMARY KEY, failures INTEGER, "
            "failure_window_start INTEGER, locked_until INTEGER, rate_window_start INTEGER, "
            "request_count INTEGER, updated_at INTEGER)"
        )
        for migration in (
            "0022_browser_sessions.sql",
            "0023_demo_invitations.sql",
            "0024_demo_claim.sql",
            "0025_browser_binding.sql",
            "0026_browser_binding_locks.sql",
            "0027_demo_link_operators.sql",
            "sqlite/0028_demo_link_operator_targets_cascade.sql",
        ):
            conn.executescript((ROOT / "migrations" / migration).read_text())
        conn.commit()
        conn.close()
        self.env = {
            **os.environ,
            "DATABASE_URL": f"sqlite:{self.db_path}",
            "API_TOKEN_HASH_KEY": KEY,
            "OHADA_PUBLIC_ORIGIN": "https://demo.example.test",
            "OHADA_DEMO_TENANT_IDS": "tenant-demo-fictif",
        }

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def run_script(self, *args: str, env: dict | None = None) -> subprocess.CompletedProcess:
        return subprocess.run(
            [sys.executable, str(ROOT / "scripts/demo_link.py"), *args],
            env=env or self.env,
            text=True,
            capture_output=True,
            check=False,
        )

    def test_issue_stores_only_hash_and_revoke_closes_session(self) -> None:
        result = self.run_script("issue", "--tenant", "tenant-demo-fictif")
        self.assertEqual(result.returncode, 0, result.stderr)
        link = result.stdout.strip().splitlines()[-1]
        self.assertTrue(link.startswith("https://demo.example.test/connexion/demo#code="))
        code = link.split("#code=", 1)[1]
        invitation_id = result.stdout.split("invitation_id: ")[1].splitlines()[0]
        self.assertNotIn(KEY, result.stdout + result.stderr)

        conn = sqlite3.connect(self.db_path)
        code_hash, tenant_id, identity_id, expires_at, created_at = conn.execute(
            "SELECT code_hash, tenant_id, identity_id, expires_at, created_at FROM demo_invitations"
        ).fetchone()
        self.assertEqual(tenant_id, "tenant-demo-fictif")
        self.assertEqual(expires_at - created_at, 900)
        self.assertNotEqual(code_hash, code)
        self.assertEqual(
            code_hash,
            hmac.new(KEY.encode(), f"demo-code:{code}".encode(), hashlib.sha256).hexdigest(),
        )
        scopes, issuer = conn.execute(
            "SELECT scopes, issuer FROM browser_identities WHERE id = ?", (identity_id,)
        ).fetchone()
        self.assertEqual((scopes, issuer), ("read", "ohada-demo"))
        actions = [row[0] for row in conn.execute("SELECT action FROM audit_log")]
        self.assertEqual(actions, ["DEMO_ISSUED"])
        # Session fictive ouverte, puis révocation ciblée.
        now = int(time.time())
        conn.execute(
            "INSERT INTO browser_sessions (id_hash, identity_id, created_at, expires_at, revoked_at, last_seen_at) VALUES ('hash-session', ?, ?, ?, NULL, ?)",
            (identity_id, now, now + 3600, now),
        )
        conn.commit()
        conn.close()

        result = self.run_script("revoke", "--invitation", invitation_id)
        self.assertEqual(result.returncode, 0, result.stderr)
        conn = sqlite3.connect(self.db_path)
        revoked_at = conn.execute("SELECT revoked_at FROM demo_invitations").fetchone()[0]
        disabled_at = conn.execute("SELECT disabled_at FROM browser_identities").fetchone()[0]
        session_revoked = conn.execute("SELECT revoked_at FROM browser_sessions").fetchone()[0]
        actions = [row[0] for row in conn.execute("SELECT action FROM audit_log ORDER BY rowid")]
        conn.close()
        self.assertIsNotNone(revoked_at)
        self.assertIsNotNone(disabled_at)
        self.assertIsNotNone(session_revoked)
        self.assertEqual(actions, ["DEMO_ISSUED", "DEMO_REVOKED"])
        # Seconde révocation : refus explicite côté opérateur.
        self.assertNotEqual(self.run_script("revoke", "--invitation", invitation_id).returncode, 0)

    def test_durable_issue_revoke_cascade_and_purge(self) -> None:
        result = self.run_script(
            "issue", "--tenant", "tenant-demo-fictif", "--kind", "durable"
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("aucune expiration courte", result.stdout)
        invitation_id = result.stdout.split("invitation_id: ")[1].splitlines()[0]
        conn = sqlite3.connect(self.db_path)
        kind, expires_at, issued_by = conn.execute(
            "SELECT kind, expires_at, issued_by_actor FROM demo_invitations WHERE id = ?",
            (invitation_id,),
        ).fetchone()
        self.assertEqual(kind, "durable")
        self.assertEqual(expires_at, 253402300799)
        self.assertEqual(issued_by, "operator-script")
        detail = conn.execute(
            "SELECT detail_json FROM audit_log WHERE action = 'DEMO_ISSUED'"
        ).fetchone()[0]
        self.assertIn('"kind":"durable"', detail)
        # Enfant d'échange + session, comme le serveur les crée.
        now = int(time.time())
        conn.execute(
            "INSERT INTO browser_identities (id, issuer, subject, tenant_id, actor_id, "
            "scopes, created_at, updated_at) VALUES ('ident-enfant', 'ohada-demo', "
            "'inv-enfant', 'tenant-demo-fictif', 'demo-guest', 'read', ?, ?)",
            (now, now),
        )
        conn.execute(
            "INSERT INTO demo_invitations (id, code_hash, tenant_id, identity_id, "
            "created_at, expires_at, consumed_at, kind, parent_invitation_id) VALUES "
            "('inv-enfant', 'hash-enfant', 'tenant-demo-fictif', 'ident-enfant', ?, ?, ?, "
            "'disposable', ?)",
            (now, now + 900, now, invitation_id),
        )
        conn.execute(
            "INSERT INTO browser_sessions (id_hash, identity_id, created_at, expires_at, "
            "revoked_at, last_seen_at) VALUES ('hash-enfant', 'ident-enfant', ?, ?, NULL, ?)",
            (now, now + 3600, now),
        )
        # Parent actif ancien : la purge ne le touche pas.
        conn.execute(
            "UPDATE demo_invitations SET created_at = ? WHERE id = ?",
            (now - 3 * 24 * 3600, invitation_id),
        )
        conn.commit()
        conn.close()
        self.assertEqual(self.run_script("purge").returncode, 0)
        conn = sqlite3.connect(self.db_path)
        self.assertEqual(
            conn.execute(
                "SELECT COUNT(*) FROM demo_invitations WHERE id = ?", (invitation_id,)
            ).fetchone()[0],
            1,
        )
        conn.close()

        result = self.run_script("revoke", "--invitation", invitation_id)
        self.assertEqual(result.returncode, 0, result.stderr)
        conn = sqlite3.connect(self.db_path)
        rows = conn.execute(
            "SELECT id, revoked_at FROM demo_invitations ORDER BY id"
        ).fetchall()
        self.assertTrue(all(revoked is not None for _, revoked in rows), rows)
        self.assertIsNotNone(
            conn.execute(
                "SELECT disabled_at FROM browser_identities WHERE id = 'ident-enfant'"
            ).fetchone()[0]
        )
        self.assertIsNotNone(
            conn.execute(
                "SELECT revoked_at FROM browser_sessions WHERE id_hash = 'hash-enfant'"
            ).fetchone()[0]
        )
        detail = conn.execute(
            "SELECT detail_json FROM audit_log WHERE action = 'DEMO_REVOKED'"
        ).fetchone()[0]
        self.assertIn('"kind":"durable"', detail)
        # Rétention écoulée : parent et enfant purgés, audit conservé.
        old = now - 3 * 24 * 3600
        conn.execute("UPDATE demo_invitations SET revoked_at = ?", (old,))
        conn.commit()
        conn.close()
        self.assertEqual(self.run_script("purge").returncode, 0)
        conn = sqlite3.connect(self.db_path)
        self.assertEqual(
            conn.execute("SELECT COUNT(*) FROM demo_invitations").fetchone()[0], 0
        )
        self.assertEqual(
            conn.execute("SELECT COUNT(*) FROM audit_log").fetchone()[0], 2
        )
        conn.close()

    def test_issue_refuses_tenant_outside_allowlist(self) -> None:
        result = self.run_script("issue", "--tenant", "tenant-reel")
        self.assertNotEqual(result.returncode, 0)
        conn = sqlite3.connect(self.db_path)
        count = conn.execute("SELECT COUNT(*) FROM demo_invitations").fetchone()[0]
        conn.close()
        self.assertEqual(count, 0)

    def test_purge_removes_old_terminal_records_only(self) -> None:
        result = self.run_script("issue", "--tenant", "tenant-demo-fictif")
        self.assertEqual(result.returncode, 0, result.stderr)
        old = int(time.time()) - 3 * 24 * 3600
        conn = sqlite3.connect(self.db_path)
        conn.execute("UPDATE demo_invitations SET created_at = ?, expires_at = ?", (old, old + 900))
        # Verrous : vieux inactif purgé, vieux actif et récent gardés.
        now = int(time.time())
        conn.execute(
            "INSERT INTO browser_identities (id, issuer, subject, tenant_id, "
            "actor_id, scopes, created_at, updated_at) VALUES "
            "('id-google', 'https://issuer.example.test', 'sub', "
            "'tenant-demo-fictif', 'alice', 'read', ?, ?)", (now, now))
        identity_id = "id-google"
        conn.executemany(
            "INSERT INTO browser_binding_locks VALUES (?, 1, ?)",
            [("vieux-inactif", old), ("vieux-actif", old), ("recent", now)],
        )
        conn.execute(
            "INSERT INTO browser_sessions (id_hash, identity_id, created_at, "
            "expires_at, revoked_at, last_seen_at, browser_binding_hash) "
            "VALUES ('hash-active', ?, ?, ?, NULL, ?, 'vieux-actif')",
            (identity_id, now, now + 3600, now),
        )
        conn.commit()
        conn.close()
        result = self.run_script("purge")
        self.assertEqual(result.returncode, 0, result.stderr)
        conn = sqlite3.connect(self.db_path)
        self.assertEqual(conn.execute("SELECT COUNT(*) FROM demo_invitations").fetchone()[0], 0)
        # Identité démo purgée, identité Google active conservée.
        self.assertEqual(
            [r[0] for r in conn.execute("SELECT id FROM browser_identities")],
            ["id-google"])
        locks = [r[0] for r in conn.execute(
            "SELECT binding_hash FROM browser_binding_locks ORDER BY binding_hash")]
        self.assertEqual(locks, ["recent", "vieux-actif"])
        conn.close()

    def test_origin_validation_matches_server(self) -> None:
        sys.path.insert(0, str(ROOT / "scripts"))
        import demo_link

        self.assertEqual(
            demo_link.validate_public_origin("https://demo.example.test/"),
            "https://demo.example.test",
        )
        self.assertEqual(
            demo_link.validate_public_origin("http://localhost:3000"),
            "http://localhost:3000",
        )
        # Parité serveur : port par défaut normalisé, autre port gardé.
        self.assertEqual(
            demo_link.validate_public_origin("https://demo.example.test:443"),
            "https://demo.example.test",
        )
        self.assertEqual(
            demo_link.validate_public_origin("https://demo.example.test:8443"),
            "https://demo.example.test:8443",
        )
        self.assertEqual(
            demo_link.validate_public_origin("http://localhost:80"),
            "http://localhost",
        )
        for bad in (
            "https://user:secret@demo.example.test",
            "https://demo.example.test/chemin",
            "https://demo.example.test?x=1",
            "https://demo.example.test?",
            "https://demo.example.test#",
            "https://demo.example.test/#",
            "https:///sans-hote",
            "http://demo.example.test",
            "demo.example.test",
        ):
            with self.assertRaises(SystemExit, msg=bad):
                demo_link.validate_public_origin(bad)
        # Émission refusée avant tout accès base si identifiants intégrés.
        env = {**self.env, "OHADA_PUBLIC_ORIGIN": "https://user:secret@demo.example.test"}
        result = self.run_script("issue", "--tenant", "tenant-demo-fictif", env=env)
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn("secret", result.stdout + result.stderr)

    def test_pg_dsn_never_in_argv_or_errors(self) -> None:
        sys.path.insert(0, str(ROOT / "scripts"))
        import demo_link

        dsn = "postgres://ohada:motdepasse-fictif@localhost:5432/ohada?host=/cloudsql/fictif"
        env = demo_link.pg_env(dsn)
        self.assertEqual(env["PGPASSWORD"], "motdepasse-fictif")
        self.assertEqual(env["PGHOST"], "/cloudsql/fictif")
        self.assertNotIn("DATABASE_URL", env)
        with mock.patch.object(demo_link.shutil, "which", return_value="/usr/bin/psql"):
            db = demo_link.PgDb(dsn)
        captured = {}

        def fake_run(argv, **kwargs):
            captured["argv"] = argv
            captured["env"] = kwargs["env"]
            raise demo_link.subprocess.CalledProcessError(
                1, argv, output="", stderr=f"connexion refusée pour {dsn}"
            )

        with mock.patch.object(demo_link.subprocess, "run", fake_run):
            with self.assertRaises(SystemExit) as ctx:
                db.scalar("SELECT 1", ())
        self.assertNotIn("motdepasse-fictif", str(ctx.exception))
        self.assertNotIn(dsn, str(ctx.exception))
        self.assertTrue(all("motdepasse" not in arg for arg in captured["argv"]))
        self.assertEqual(captured["env"]["PGPASSWORD"], "motdepasse-fictif")

    def test_pg_env_isolated_from_ambient_libpq(self) -> None:
        sys.path.insert(0, str(ROOT / "scripts"))
        import demo_link

        ambient = {
            "PGSERVICE": "service-ailleurs",
            "PGSERVICEFILE": "/tmp/services-fictif",
            "PGHOSTADDR": "203.0.113.99",
            "PGHOST": "ailleurs.example.test",
            "PGPORT": "9999",
            "PGDATABASE": "autre-base",
            "PGUSER": "autre-user",
            "PGPASSWORD": "autre-motdepasse",
            "PGPASSFILE": "/tmp/pgpass-fictif",
            "PGOPTIONS": "-c search_path=ailleurs",
            "PGSSLMODE": "disable",
            "PGSSLCERT": "/tmp/cert-fictif",
            "DATABASE_URL": "postgres://ailleurs/ailleurs",
        }
        dsn = "postgres://ohada:motdepasse-fictif@localhost:5432/ohada?host=/cloudsql/fictif"
        with mock.patch.dict(os.environ, ambient):
            env = demo_link.pg_env(dsn)
        # Destination du seul DSN, aucun réglage ambiant redirigeant.
        self.assertEqual(env["PGHOST"], "/cloudsql/fictif")
        self.assertEqual(env["PGPORT"], "5432")
        self.assertEqual(env["PGDATABASE"], "ohada")
        self.assertEqual(env["PGUSER"], "ohada")
        self.assertEqual(env["PGPASSWORD"], "motdepasse-fictif")
        for leaked in ("PGSERVICE", "PGHOSTADDR", "PGOPTIONS", "PGSSLCERT", "PGSSLMODE"):
            self.assertNotIn(leaked, env, leaked)
        self.assertEqual(env["PGSERVICEFILE"], os.devnull)
        self.assertEqual(env["PGPASSFILE"], os.devnull)
        self.assertNotIn("DATABASE_URL", env)
        # DSN incomplet ou mal formé : erreur masquée, destination
        # jamais complétée par l'ambiant, secret jamais réémis.
        for bad in (
            "postgres://ohada:motdepasse-fictif@/ohada",
            "postgres://ohada:motdepasse-fictif@localhost",
            "postgres:///ohada?host=/cloudsql/fictif",
            "postgres://ohada:motdepasse-fictif@localhost:99999/ohada",
            "postgres://ohada:motdepasse-fictif@localhost/ohada?service=ailleurs",
            "postgres://ohada:motdepasse-fictif@localhost/ohada?host=/a&host=/b",
        ):
            with mock.patch.dict(os.environ, ambient):
                with self.assertRaises(SystemExit, msg=bad) as ctx:
                    demo_link.pg_env(bad)
            self.assertNotIn("motdepasse-fictif", str(ctx.exception))
            self.assertNotIn(bad, str(ctx.exception))


if __name__ == "__main__":
    unittest.main()
