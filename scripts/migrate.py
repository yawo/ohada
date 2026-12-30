#!/usr/bin/env python3
import argparse
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys


ROOT = Path(__file__).resolve().parents[1]
MIGRATIONS = {
    "sqlite": (
        ROOT / "migrations/0001_ledger.sql",
        ROOT / "migrations/sqlite/0002_guards_sqlite.sql",
        ROOT / "migrations/0003_money_routing.sql",
        ROOT / "migrations/sqlite/0004_tenant_isolation.sql",
        ROOT / "migrations/sqlite/0005_statement_line_guards.sql",
        ROOT / "migrations/sqlite/0006_account_embeddings_sqlite.sql",
        ROOT / "migrations/0007_reconciliation.sql",
        ROOT / "migrations/sqlite/0007_reconciliation_guards.sql",
        ROOT / "migrations/0008_extraction_confidence.sql",
        ROOT / "migrations/sqlite/0009_authentication.sql",
        ROOT / "migrations/0010_document_ingestion.sql",
        ROOT / "migrations/0011_statement_line_allocations.sql",
        ROOT / "migrations/0012_statement_line_fee_source.sql",
        ROOT / "migrations/0013_document_imputation_suggestions.sql",
        ROOT / "migrations/0014_proposal_hitl_uniqueness.sql",
        ROOT / "migrations/sqlite/0015_hitl_reason_human_validation_sqlite.sql",
        ROOT / "migrations/0016_durable_ingestion.sql",
        ROOT / "migrations/0017_country_pack_provenance.sql",
        ROOT / "migrations/0018_match_entry_claims.sql",
        ROOT / "migrations/0019_extraction_v2.sql",
        ROOT / "migrations/0020_proposal_blocked_cases.sql",
        ROOT / "migrations/sqlite/0021_senegal_draft_tenant_config.sql",
        ROOT / "migrations/0022_browser_sessions.sql",
        ROOT / "migrations/0023_demo_invitations.sql",
        ROOT / "migrations/0024_demo_claim.sql",
        ROOT / "migrations/0025_browser_binding.sql",
        ROOT / "migrations/0026_browser_binding_locks.sql",
        ROOT / "migrations/0027_demo_link_operators.sql",
        ROOT / "migrations/sqlite/0028_demo_link_operator_targets_cascade.sql",
        ROOT / "migrations/0029_wave_statement_sync.sql",
        ROOT / "migrations/0030_wave_sync_claims.sql",
        ROOT / "migrations/0031_third_party_withholding_subject.sql",
        ROOT / "migrations/sqlite/0032_hitl_reason_withholding_review_sqlite.sql",
        ROOT / "migrations/0033_tenant_fiscal_identity.sql",
        ROOT / "migrations/sqlite/0034_hitl_reason_fiscal_identity_sqlite.sql",
        ROOT / "migrations/0038_third_party_tax_id_unique.sql",
        ROOT / "migrations/0035_accounting_periods.sql",
        ROOT / "migrations/0036_vat_filings.sql",
        ROOT / "migrations/0037_third_party_lettrage.sql",
        ROOT / "migrations/0039_fiscal_years.sql",
        ROOT / "migrations/0040_tenant_memberships.sql",
        ROOT / "migrations/0041_assets.sql",
        ROOT / "migrations/sqlite/0042_cash_registers.sql",
        ROOT / "migrations/0043_whatsapp_senders.sql",
    ),
    "pg": (
        ROOT / "migrations/0001_ledger.sql",
        ROOT / "migrations/pg/0002_guards_pg.sql",
        ROOT / "migrations/0003_money_routing.sql",
        ROOT / "migrations/pg/0004_tenant_isolation.sql",
        ROOT / "migrations/pg/0005_statement_line_guards.sql",
        ROOT / "migrations/pg/0006_account_embeddings_pg.sql",
        ROOT / "migrations/0007_reconciliation.sql",
        ROOT / "migrations/pg/0007_reconciliation_guards.sql",
        ROOT / "migrations/0008_extraction_confidence.sql",
        ROOT / "migrations/pg/0009_authentication.sql",
        ROOT / "migrations/0010_document_ingestion.sql",
        ROOT / "migrations/0011_statement_line_allocations.sql",
        ROOT / "migrations/0012_statement_line_fee_source.sql",
        ROOT / "migrations/0013_document_imputation_suggestions.sql",
        ROOT / "migrations/0014_proposal_hitl_uniqueness.sql",
        ROOT / "migrations/pg/0015_hitl_reason_human_validation_pg.sql",
        ROOT / "migrations/0016_durable_ingestion.sql",
        ROOT / "migrations/0017_country_pack_provenance.sql",
        ROOT / "migrations/0018_match_entry_claims.sql",
        ROOT / "migrations/0019_extraction_v2.sql",
        ROOT / "migrations/0020_proposal_blocked_cases.sql",
        ROOT / "migrations/pg/0021_senegal_draft_tenant_config.sql",
        ROOT / "migrations/0022_browser_sessions.sql",
        ROOT / "migrations/0023_demo_invitations.sql",
        ROOT / "migrations/0024_demo_claim.sql",
        ROOT / "migrations/0025_browser_binding.sql",
        ROOT / "migrations/0026_browser_binding_locks.sql",
        ROOT / "migrations/0027_demo_link_operators.sql",
        ROOT / "migrations/pg/0028_demo_link_operator_targets_cascade.sql",
        ROOT / "migrations/0029_wave_statement_sync.sql",
        ROOT / "migrations/0030_wave_sync_claims.sql",
        ROOT / "migrations/0031_third_party_withholding_subject.sql",
        ROOT / "migrations/pg/0032_hitl_reason_withholding_review_pg.sql",
        ROOT / "migrations/0033_tenant_fiscal_identity.sql",
        ROOT / "migrations/pg/0034_hitl_reason_fiscal_identity_pg.sql",
        ROOT / "migrations/0038_third_party_tax_id_unique.sql",
        ROOT / "migrations/0035_accounting_periods.sql",
        ROOT / "migrations/0036_vat_filings.sql",
        ROOT / "migrations/0037_third_party_lettrage.sql",
        ROOT / "migrations/0039_fiscal_years.sql",
        ROOT / "migrations/0040_tenant_memberships.sql",
        ROOT / "migrations/0041_assets.sql",
        ROOT / "migrations/pg/0042_cash_registers.sql",
        ROOT / "migrations/0043_whatsapp_senders.sql",
    ),
}
MIGRATION_TABLE = "_schema_migrations"
SQLITE_VEC_MIGRATION = "0006_account_embeddings_sqlite.sql"


def load_sqlite_vec(connection):
    try:
        import sqlite_vec
    except ImportError as error:
        raise RuntimeError(
            "SQLite account_embeddings migration requires sqlite-vec; "
            "install the sqlite-vec Python package before migrating"
        ) from error
    try:
        sqlite_vec.load(connection)
    except (AttributeError, sqlite3.Error) as error:
        raise RuntimeError(
            f"Failed to load sqlite-vec for {SQLITE_VEC_MIGRATION}: {error}"
        ) from error


def sqlite_path(database_url):
    if not database_url.startswith("sqlite:"):
        raise ValueError("SQLite database must use a sqlite: URL, e.g. sqlite:dev.db")
    path = database_url[len("sqlite:") :]
    if path.startswith("//"):
        path = path[2:]
    if not path:
        raise ValueError("SQLite database path is empty")
    return path


def apply_sqlite(database_url):
    connection = sqlite3.connect(sqlite_path(database_url))
    try:
        connection.execute("PRAGMA foreign_keys = ON")
        connection.execute(
            f"CREATE TABLE IF NOT EXISTS {MIGRATION_TABLE} "
            "(version TEXT PRIMARY KEY)"
        )
        applied = {
            row[0]
            for row in connection.execute(
                f"SELECT version FROM {MIGRATION_TABLE}"
            )
        }
        for migration in MIGRATIONS["sqlite"]:
            version = migration.name
            if version in applied:
                continue
            if version == SQLITE_VEC_MIGRATION:
                load_sqlite_vec(connection)
            sql = migration.read_text(encoding="utf-8")
            quoted_version = version.replace("'", "''")
            rebuilds_tables = version in (
                "0004_tenant_isolation.sql",
                "0009_authentication.sql",
                "0021_senegal_draft_tenant_config.sql",
                "0028_demo_link_operator_targets_cascade.sql",
                "0042_cash_registers.sql",
            )
            try:
                if rebuilds_tables:
                    connection.execute("PRAGMA foreign_keys = OFF")
                migration_sql = (
                    "BEGIN;\n"
                    + sql
                    + f"\nINSERT INTO {MIGRATION_TABLE} (version) "
                    + f"VALUES ('{quoted_version}');\n"
                )
                if not rebuilds_tables:
                    migration_sql += "COMMIT;"
                connection.executescript(migration_sql)
                if rebuilds_tables:
                    violations = connection.execute("PRAGMA foreign_key_check").fetchall()
                    if violations:
                        raise sqlite3.IntegrityError(
                            f"foreign-key violations after {version}: {violations}"
                        )
                    connection.commit()
            except sqlite3.Error:
                connection.rollback()
                raise
            finally:
                if rebuilds_tables:
                    connection.execute("PRAGMA foreign_keys = ON")
            print(f"Applied SQLite migration {version}")
    finally:
        connection.close()


def psql(database_url, sql):
    executable = shutil.which("psql")
    if not executable:
        raise RuntimeError("psql is required to run PostgreSQL migrations")
    return subprocess.run(
        [
            executable,
            "-X",
            "-qAt",
            "-v",
            "ON_ERROR_STOP=1",
            "-F",
            "\t",
            "--dbname",
            database_url,
        ],
        input=sql,
        text=True,
        check=True,
        capture_output=True,
    ).stdout


def apply_pg(database_url):
    psql(
        database_url,
        f"CREATE TABLE IF NOT EXISTS {MIGRATION_TABLE} "
        "(version TEXT PRIMARY KEY);",
    )
    applied = set(
        psql(
            database_url,
            f"SELECT version FROM {MIGRATION_TABLE} ORDER BY version;",
        ).splitlines()
    )
    for migration in MIGRATIONS["pg"]:
        version = migration.name
        if version in applied:
            continue
        sql = migration.read_text(encoding="utf-8")
        quoted_version = version.replace("'", "''")
        psql(
            database_url,
            "BEGIN;\n"
            + sql
            + f"\nINSERT INTO {MIGRATION_TABLE} (version) "
            + f"VALUES ('{quoted_version}');\nCOMMIT;",
        )
        print(f"Applied PostgreSQL migration {version}")


def sqlite_schema(connection):
    table_list = [
        row
        for row in connection.execute("PRAGMA table_list")
        if row[0] == "main"
    ]
    virtual_tables = [row[1] for row in table_list if row[2] == "virtual"]
    tables = sorted(
        (row[1],)
        for row in table_list
        if row[2] in ("table", "virtual")
        and not row[1].startswith("sqlite_")
        and row[1] != MIGRATION_TABLE
        and not any(row[1].startswith(f"{name}_") for name in virtual_tables)
    )
    return [
        (table[0], row[1])
        for table in tables
        for row in connection.execute(f'PRAGMA table_xinfo("{table[0]}")')
        if row[6] != 1
    ]


def pg_schema(database_url):
    rows = psql(
        database_url,
        "SELECT table_name, column_name "
        "FROM information_schema.columns "
        "WHERE table_schema = current_schema() "
        f"AND table_name <> '{MIGRATION_TABLE}' "
        "ORDER BY table_name, ordinal_position;",
    )
    return [tuple(line.split("\t", 1)) for line in rows.splitlines()]


def check_schema(database_url):
    existing = psql(
        database_url,
        "SELECT COUNT(*) FROM information_schema.tables "
        "WHERE table_schema = current_schema();",
    ).strip()
    if existing != "0":
        raise RuntimeError(
            "check-migrations requires an empty PostgreSQL schema"
        )

    sqlite_connection = sqlite3.connect(":memory:")
    try:
        sqlite_connection.execute("PRAGMA foreign_keys = ON")
        sqlite_connection.execute(
            f"CREATE TABLE {MIGRATION_TABLE} (version TEXT PRIMARY KEY)"
        )
        for migration in MIGRATIONS["sqlite"]:
            if migration.name == SQLITE_VEC_MIGRATION:
                load_sqlite_vec(sqlite_connection)
            sql = migration.read_text(encoding="utf-8")
            version = migration.name.replace("'", "''")
            rebuilds_tables = migration.name in (
                "0004_tenant_isolation.sql",
                "0009_authentication.sql",
                "0021_senegal_draft_tenant_config.sql",
                "0028_demo_link_operator_targets_cascade.sql",
                "0042_cash_registers.sql",
            )
            if rebuilds_tables:
                sqlite_connection.execute("PRAGMA foreign_keys = OFF")
            migration_sql = (
                "BEGIN;\n"
                + sql
                + f"\nINSERT INTO {MIGRATION_TABLE} (version) "
                + f"VALUES ('{version}');\n"
            )
            if not rebuilds_tables:
                migration_sql += "COMMIT;"
            sqlite_connection.executescript(migration_sql)
            if rebuilds_tables:
                violations = sqlite_connection.execute(
                    "PRAGMA foreign_key_check"
                ).fetchall()
                if violations:
                    raise RuntimeError(
                        f"SQLite foreign-key violations after {migration.name}: {violations}"
                    )
                sqlite_connection.commit()
                sqlite_connection.execute("PRAGMA foreign_keys = ON")
        apply_pg(database_url)

        sqlite_columns = sqlite_schema(sqlite_connection)
        postgres_columns = pg_schema(database_url)
        if sqlite_columns != postgres_columns:
            sqlite_only = sorted(set(sqlite_columns) - set(postgres_columns))
            postgres_only = sorted(set(postgres_columns) - set(sqlite_columns))
            raise RuntimeError(
                "SQLite/PostgreSQL schema mismatch\n"
                f"Only in SQLite: {sqlite_only}\n"
                f"Only in PostgreSQL: {postgres_only}"
            )
        print(f"SQLite and PostgreSQL schemas match ({len(sqlite_columns)} columns)")
    finally:
        sqlite_connection.close()


def main():
    parser = argparse.ArgumentParser(description="Apply and verify database migrations")
    parser.add_argument("command", choices=("sqlite", "pg", "check"))
    parser.add_argument("database", nargs="?")
    args = parser.parse_args()

    try:
        if args.command == "sqlite":
            apply_sqlite(args.database or "sqlite:dev.db")
        else:
            database_url = args.database or os.environ.get("DATABASE_URL")
            if not database_url:
                raise ValueError("Set DATABASE_URL for PostgreSQL commands")
            if args.command == "pg":
                apply_pg(database_url)
            else:
                check_schema(database_url)
    except (OSError, sqlite3.Error, subprocess.CalledProcessError, RuntimeError, ValueError) as error:
        print(f"Migration error: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
