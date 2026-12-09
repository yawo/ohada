#!/usr/bin/env python3
"""Seed the accounts table from specs/syscohada_accounts.json."""

import argparse
import json
import re
import sqlite3
import subprocess
import sys
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
DEFAULT_CATALOG = ROOT / "specs" / "syscohada_accounts.json"
CODE_PATTERN = re.compile(r"^[1-9][0-9]{0,7}$")
INSERT = (
    "INSERT INTO accounts (code, label, class, normal_balance, system, is_postable) "
    "VALUES ({values}) ON CONFLICT(code) DO UPDATE SET "
    "label=excluded.label, class=excluded.class, "
    "normal_balance=excluded.normal_balance, system=excluded.system, "
    "is_postable=excluded.is_postable;"
)


def load_accounts(path):
    with path.open(encoding="utf-8") as file:
        catalog = json.load(file)
    if not isinstance(catalog, dict) or type(catalog.get("schema_version")) is not int:
        raise ValueError("catalog must be a versioned JSON object")
    if catalog["schema_version"] != 1:
        raise ValueError("unsupported catalog schema_version")
    if type(catalog.get("verified")) is not bool:
        raise ValueError("catalog verified flag must be boolean")
    if not isinstance(catalog.get("verification_note"), str) or not catalog[
        "verification_note"
    ].strip():
        raise ValueError("catalog must explain its verification status")
    accounts = catalog.get("accounts")
    if not isinstance(accounts, list) or not accounts:
        raise ValueError("catalog must contain at least one account")

    seen = set()
    for account in accounts:
        if not isinstance(account, dict):
            raise ValueError("each account must be an object")
        code = account.get("code")
        if not isinstance(code, str) or not CODE_PATTERN.fullmatch(code):
            raise ValueError(f"invalid account code: {code!r}")
        if code in seen:
            raise ValueError(f"duplicate account code: {code}")
        seen.add(code)
        if type(account.get("class")) is not int or account["class"] != int(code[0]):
            raise ValueError(f"class does not match code: {code}")
        if not isinstance(account.get("label"), str) or not account["label"].strip():
            raise ValueError(f"missing label for {code}")
        if account.get("normal_balance") not in ("DEBIT", "CREDIT"):
            raise ValueError(f"invalid normal_balance for {code}")
        if account.get("system") not in ("NORMAL", "SMT"):
            raise ValueError(f"invalid system for {code}")
        if type(account.get("is_postable")) is not bool:
            raise ValueError(f"is_postable must be boolean for {code}")
        source = account.get("source", {})
        if not isinstance(source, dict):
            raise ValueError(f"invalid source for {code}")
        if not any(
            isinstance(source.get(field), str) and source[field].strip()
            for field in ("url", "page")
        ):
            raise ValueError(f"missing source for {code}")
    return catalog, accounts


def sql_literal(value):
    return "'" + str(value).replace("'", "''") + "'"


def insert_statement(account):
    values = ", ".join(
        (
            sql_literal(account["code"]),
            sql_literal(account["label"]),
            str(account["class"]),
            sql_literal(account["normal_balance"]),
            sql_literal(account["system"]),
            "1" if account["is_postable"] else "0",
        )
    )
    return INSERT.format(values=values)


def seed_sqlite(database, accounts):
    with sqlite3.connect(database) as connection:
        connection.executemany(
            """INSERT INTO accounts
               (code, label, class, normal_balance, system, is_postable)
               VALUES (?, ?, ?, ?, ?, ?)
               ON CONFLICT(code) DO UPDATE SET
               label=excluded.label, class=excluded.class,
               normal_balance=excluded.normal_balance, system=excluded.system,
               is_postable=excluded.is_postable""",
            [
                (
                    row["code"],
                    row["label"],
                    row["class"],
                    row["normal_balance"],
                    row["system"],
                    int(row["is_postable"]),
                )
                for row in accounts
            ],
        )


def seed_postgres(database_url, accounts):
    sql = "BEGIN;\n" + "\n".join(insert_statement(row) for row in accounts)
    sql += "\nCOMMIT;\n"
    subprocess.run(
        ["psql", "--set", "ON_ERROR_STOP=1", "--dbname", database_url],
        input=sql,
        text=True,
        check=True,
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    target = parser.add_mutually_exclusive_group(required=True)
    target.add_argument("--sqlite", metavar="DATABASE", help="existing SQLite database")
    target.add_argument("--postgres-url", metavar="URL", help="PostgreSQL connection URL")
    parser.add_argument("--catalog", type=Path, default=DEFAULT_CATALOG)
    args = parser.parse_args()

    try:
        catalog, accounts = load_accounts(args.catalog)
        if not catalog.get("verified", False):
            print("warning: seeding an explicitly unverified account catalog", file=sys.stderr)
        if args.sqlite:
            seed_sqlite(args.sqlite, accounts)
        else:
            seed_postgres(args.postgres_url, accounts)
    except (OSError, ValueError, sqlite3.Error, subprocess.CalledProcessError) as error:
        parser.exit(1, f"seed_accounts.py: {error}\n")

    print(f"Seeded {len(accounts)} accounts.")


if __name__ == "__main__":
    main()
