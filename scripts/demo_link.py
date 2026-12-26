#!/usr/bin/env python3
"""Émission / révocation / nettoyage des liens de démo (#164).

Procédure opérateur uniquement : aucune route publique d'émission,
aucun bouton de partage dans le produit. Le code est généré par un
CSPRNG (`secrets`), stocké uniquement haché (HMAC-SHA256 avec
`API_TOKEN_HASH_KEY`, même clé que le serveur), TTL 15 minutes,
tenant fictif obligatoirement dans `OHADA_DEMO_TENANT_IDS`.

Le lien complet n'est imprimé qu'une fois, sur le terminal de
l'opérateur : toute personne qui le reçoit peut le consommer en
premier, « usage unique » ne signifie pas « nominatif ». Ne jamais
le mettre dans le dépôt, une issue, la CI ou un journal partagé.

Environnement requis :
  DATABASE_URL          sqlite:<chemin> ou postgres://… (psql requis)
  API_TOKEN_HASH_KEY    même secret que le serveur (>= 32 octets)
  OHADA_PUBLIC_ORIGIN   origine HTTPS exacte de préprod (issue)
  OHADA_DEMO_TENANT_IDS liste explicite de tenants fictifs (issue)

Exemples (valeurs fictives) :
  python3 scripts/demo_link.py issue --tenant tenant-demo-fictif
  python3 scripts/demo_link.py revoke --invitation <id>
  python3 scripts/demo_link.py purge
"""

from __future__ import annotations

import argparse
import hashlib
import hmac
import os
import re
import secrets
import shutil
import sqlite3
import subprocess
import sys
import time
import uuid
from urllib.parse import parse_qsl, unquote, urlparse

CODE_TTL_SECONDS = 15 * 60
RETENTION_SECONDS = 24 * 60 * 60
DEMO_ISSUER = "ohada-demo"
SAFE_ID = re.compile(r"^[A-Za-z0-9._-]{1,128}$")


def fail(message: str) -> SystemExit:
    return SystemExit(f"erreur: {message}")


def env_required(name: str) -> str:
    value = os.environ.get(name, "")
    if not value.strip():
        raise fail(f"{name} doit être défini")
    return value


def code_hash(key: bytes, code: str) -> str:
    # Même construction que le serveur : HMAC(key, "demo-code:" + code).
    return hmac.new(key, f"demo-code:{code}".encode(), hashlib.sha256).hexdigest()


def audit_sql() -> str:
    return (
        "INSERT INTO audit_log (id, tenant_id, actor, action, entity, entity_id, detail_json, at) "
        "VALUES (?, ?, 'operator', ?, 'DEMO_INVITATION', ?, ?, CAST(CURRENT_TIMESTAMP AS TEXT))"
    )


class SqliteDb:
    def __init__(self, url: str) -> None:
        path = url[len("sqlite:") :].split("?", 1)[0]
        if not path:
            raise fail("DATABASE_URL sqlite sans chemin")
        self.conn = sqlite3.connect(path)
        self.conn.execute("PRAGMA foreign_keys = ON")

    def run(self, statements: list[tuple[str, tuple]]) -> list[int]:
        counts = []
        with self.conn:
            for sql, params in statements:
                cursor = self.conn.execute(sql, params)
                counts.append(cursor.rowcount)
        return counts

    def scalar(self, sql: str, params: tuple) -> object:
        row = self.conn.execute(sql, params).fetchone()
        return row[0] if row else None


def pg_literal(value: object) -> str:
    if value is None:
        return "NULL"
    if isinstance(value, int):
        return str(value)
    text = str(value)
    if not re.fullmatch(r"[A-Za-z0-9._: /{}\"-]+", text):
        raise fail("valeur non sûre pour psql")
    return "'" + text.replace("'", "''") + "'"


def pg_env(url: str) -> dict[str, str]:
    """DSN PostgreSQL -> variables libpq (PG*) pour l'environnement
    du processus psql. Le DSN, potentiellement secret (mot de
    passe), ne passe jamais en argument visible (`ps`, historique)
    et n'est jamais réémis dans une erreur."""
    parsed = urlparse(url)
    env = {k: v for k, v in os.environ.items() if k != "DATABASE_URL"}
    query = dict(parse_qsl(parsed.query))
    host = query.pop("host", None) or parsed.hostname
    if host:
        env["PGHOST"] = host
    if parsed.port:
        env["PGPORT"] = str(parsed.port)
    database = unquote(parsed.path.lstrip("/"))
    if database:
        env["PGDATABASE"] = database
    if parsed.username:
        env["PGUSER"] = unquote(parsed.username)
    if parsed.password:
        env["PGPASSWORD"] = unquote(parsed.password)
    if "sslmode" in query:
        env["PGSSLMODE"] = query.pop("sslmode")
    if query:
        raise fail("DATABASE_URL PostgreSQL : paramètres non pris en charge")
    return env


class PgDb:
    """PostgreSQL via psql, connexion par environnement libpq."""

    def __init__(self, url: str) -> None:
        self.env = pg_env(url)
        self.psql = shutil.which("psql")
        if not self.psql:
            raise fail("psql requis pour PostgreSQL")

    def _exec(self, sql: str) -> str:
        try:
            result = subprocess.run(
                [self.psql, "-X", "-qAt", "-v", "ON_ERROR_STOP=1"],
                input=sql,
                text=True,
                check=True,
                capture_output=True,
                env=self.env,
            )
        except (subprocess.CalledProcessError, OSError):
            # stderr psql peut contenir le DSN ou le mot de passe :
            # jamais réémis. L'opérateur vérifie DATABASE_URL et
            # la connectivité hors de ce script.
            raise fail(
                "échec psql (détails masqués : vérifier DATABASE_URL "
                "et la connectivité PostgreSQL)"
            ) from None
        return result.stdout

    @staticmethod
    def _fill(sql: str, params: tuple) -> str:
        for param in params:
            sql = sql.replace("?", pg_literal(param), 1)
        return sql

    def run(self, statements: list[tuple[str, tuple]]) -> list[int]:
        script = "BEGIN;\n"
        for sql, params in statements:
            script += self._fill(sql, params) + ";\n"
        script += "COMMIT;\n"
        self._exec(script)
        return [1] * len(statements)

    def scalar(self, sql: str, params: tuple) -> object:
        out = self._exec(self._fill(sql, params) + ";\n").strip()
        return out or None


def open_db() -> SqliteDb | PgDb:
    url = env_required("DATABASE_URL")
    if url.startswith("sqlite:"):
        return SqliteDb(url)
    if url.startswith(("postgres://", "postgresql://")):
        return PgDb(url)
    raise fail("DATABASE_URL doit commencer par sqlite: ou postgres://")


def validate_public_origin(value: str) -> str:
    """Même validation que le serveur (parse_public_origin) :
    origine exacte https (http réservé aux hôtes loopback), hôte
    obligatoire, aucun identifiant intégré, aucun chemin/query/
    fragment, aucun blanc. Retourne l'origine normalisée."""
    if any(char.isspace() or ord(char) < 32 for char in value):
        raise fail("OHADA_PUBLIC_ORIGIN doit être une origine https exacte")
    parsed = urlparse(value)
    host = parsed.hostname
    loopback = host in ("localhost", "127.0.0.1", "::1")
    scheme_ok = parsed.scheme == "https" or (parsed.scheme == "http" and loopback)
    if (
        not scheme_ok
        or not host
        or parsed.username
        or parsed.password
        or parsed.path not in ("", "/")
        or parsed.query
        or parsed.fragment
    ):
        raise fail("OHADA_PUBLIC_ORIGIN doit être une origine https exacte")
    try:
        port = parsed.port
    except ValueError:
        raise fail("OHADA_PUBLIC_ORIGIN doit être une origine https exacte") from None
    host_part = f"[{host}]" if ":" in host else host
    return f"{parsed.scheme}://{host_part}" + (f":{port}" if port else "")


def issue(tenant_id: str, actor: str) -> None:
    if not SAFE_ID.fullmatch(tenant_id) or not SAFE_ID.fullmatch(actor):
        raise fail("tenant/acteur invalide")
    origin = validate_public_origin(env_required("OHADA_PUBLIC_ORIGIN"))
    allowlist = [part.strip() for part in env_required("OHADA_DEMO_TENANT_IDS").split(",")]
    if tenant_id not in allowlist:
        raise fail("tenant hors liste explicite OHADA_DEMO_TENANT_IDS")
    key = env_required("API_TOKEN_HASH_KEY").encode()
    if len(key) < 32:
        raise fail("API_TOKEN_HASH_KEY doit faire au moins 32 octets")
    db = open_db()
    if db.scalar("SELECT id FROM tenants WHERE id = ?", (tenant_id,)) is None:
        raise fail("tenant inconnu en base")
    now = int(time.time())
    invitation_id = str(uuid.uuid4())
    identity_id = str(uuid.uuid4())
    code = secrets.token_urlsafe(32)
    db.run(
        [
            (
                "INSERT INTO browser_identities (id, issuer, subject, tenant_id, actor_id, "
                "display_email, scopes, disabled_at, created_at, updated_at) "
                "VALUES (?, ?, ?, ?, ?, NULL, 'read', NULL, ?, ?)",
                (identity_id, DEMO_ISSUER, invitation_id, tenant_id, actor, now, now),
            ),
            (
                "INSERT INTO demo_invitations (id, code_hash, tenant_id, identity_id, "
                "created_at, expires_at, consumed_at, revoked_at, session_id_hash) "
                "VALUES (?, ?, ?, ?, ?, ?, NULL, NULL, NULL)",
                (invitation_id, code_hash(key, code), tenant_id, identity_id, now, now + CODE_TTL_SECONDS),
            ),
            (audit_sql(), (str(uuid.uuid4()), tenant_id, "DEMO_ISSUED", invitation_id, '{"detail":"issued"}')),
        ]
    )
    print(f"invitation_id: {invitation_id}")
    print(f"tenant_id: {tenant_id} (lecture seule, session 60 min max)")
    print(f"expires_at: {now + CODE_TTL_SECONDS} (code valable 15 min)")
    print("lien (à transmettre une fois, canal validé ; non nominatif) :")
    print(f"{origin}/connexion/demo#code={code}")


def revoke(invitation_id: str) -> None:
    if not SAFE_ID.fullmatch(invitation_id):
        raise fail("identifiant d'invitation invalide")
    db = open_db()
    row_tenant = db.scalar(
        "SELECT tenant_id FROM demo_invitations WHERE id = ? AND revoked_at IS NULL",
        (invitation_id,),
    )
    if row_tenant is None:
        raise fail("invitation inconnue ou déjà révoquée")
    now = int(time.time())
    db.run(
        [
            ("UPDATE demo_invitations SET revoked_at = ? WHERE id = ? AND revoked_at IS NULL", (now, invitation_id)),
            (
                "UPDATE browser_identities SET disabled_at = ?, updated_at = ? WHERE id IN "
                "(SELECT identity_id FROM demo_invitations WHERE id = ?)",
                (now, now, invitation_id),
            ),
            (
                "UPDATE browser_sessions SET revoked_at = ? WHERE revoked_at IS NULL AND identity_id IN "
                "(SELECT identity_id FROM demo_invitations WHERE id = ?)",
                (now, invitation_id),
            ),
            (audit_sql(), (str(uuid.uuid4()), row_tenant, "DEMO_REVOKED", invitation_id, '{"detail":"revoked"}')),
        ]
    )
    print(f"invitation révoquée: {invitation_id} (session démo éventuelle fermée)")


def purge() -> None:
    db = open_db()
    cutoff = int(time.time()) - RETENTION_SECONDS
    terminal = "COALESCE(revoked_at, consumed_at, expires_at) < ?"
    db.run(
        [
            (
                f"DELETE FROM browser_sessions WHERE identity_id IN "
                f"(SELECT identity_id FROM demo_invitations WHERE {terminal})",
                (cutoff,),
            ),
            (f"DELETE FROM demo_invitations WHERE {terminal}", (cutoff,)),
            (
                "DELETE FROM browser_identities WHERE issuer = ? "
                "AND id NOT IN (SELECT identity_id FROM demo_invitations)",
                (DEMO_ISSUER,),
            ),
        ]
    )
    print("nettoyage démo terminé (enregistrements terminaux > 24 h)")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    issue_parser = sub.add_parser("issue", help="émettre un lien de démo à usage unique")
    issue_parser.add_argument("--tenant", required=True)
    issue_parser.add_argument("--actor", default="demo-guest")
    revoke_parser = sub.add_parser("revoke", help="révoquer une invitation et sa session")
    revoke_parser.add_argument("--invitation", required=True)
    sub.add_parser("purge", help="nettoyer les enregistrements terminaux anciens")
    args = parser.parse_args()
    if args.command == "issue":
        issue(args.tenant, args.actor)
    elif args.command == "revoke":
        revoke(args.invitation)
    else:
        purge()
    return 0


if __name__ == "__main__":
    sys.exit(main())
