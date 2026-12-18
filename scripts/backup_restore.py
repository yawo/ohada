#!/usr/bin/env python3
"""Sauvegarde / restauration PostgreSQL ohada (#108).

Outil operateur, sans secret en ligne de commande : les URL de base sont
lues depuis des variables d'environnement nommees par l'appelant et ne
sont jamais affichees.

Commandes :
  backup        pg_dump format custom + empreinte SHA-256 a cote du dump
  restore       pg_restore dans une base cible vide (sauf --allow-non-empty)
  verify        comptages + sommes de controle par tenant (JSON)
  check-0016    doublons bloquant les index uniques de la migration 0016
  rehearse      aller-retour complet sur bases jetables, donnees fictives :
                historique pre-0014, controle doublons 0016 (positif et
                negatif), montee 0014->0016, backup, restore, comparaison
                des sommes de controle, isolation tenant. Bases locales
                uniquement sauf --allow-remote-disposable explicite.

Aucune commande ne touche un stockage objet : les fichiers documents
(STORAGE_DIR / bucket monte) se sauvegardent separement, cf.
docs/backup-restore.md.
"""

import argparse
import hashlib
import json
import os
import re
import secrets
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
from urllib.parse import urlparse, urlunparse

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))

# Tables verifiees : (table, expression ligne pour la somme de controle).
# Les colonnes choisies existent avant et apres les migrations 0014-0016,
# pour comparer l'historique a travers la montee de version.
CHECKSUM_TABLES = {
    "tenants": "id || '|' || country_code",
    "source_documents": (
        "tenant_id || '|' || id || '|' || sha256 || '|' || "
        "COALESCE(doc_type, '') || '|' || triage_status"
    ),
    "extractions": "tenant_id || '|' || id || '|' || document_id",
    "journal_entries": (
        "tenant_id || '|' || id || '|' || journal_code || '|' || entry_date"
        " || '|' || status || '|' || COALESCE(document_id, '')"
        " || '|' || COALESCE(extraction_id, '')"
        " || '|' || COALESCE(reverses_entry_id, '')"
    ),
    "journal_lines": (
        "tenant_id || '|' || id || '|' || entry_id || '|' || line_no"
        " || '|' || account_code || '|' || debit || '|' || credit"
    ),
    "hitl_tasks": (
        "tenant_id || '|' || id || '|' || entry_id || '|' || status"
    ),
    "statement_lines": (
        "tenant_id || '|' || id || '|' || document_id || '|' || line_no"
        " || '|' || amount_xof || '|' || match_status"
    ),
}
OPTIONAL_TABLES = {
    "proposal_hitl_entries": "tenant_id || '|' || extraction_id || '|' || entry_id",
    "ingestion_steps": "tenant_id || '|' || document_id || '|' || step || '|' || status",
}

DUPLICATE_CHECKS_0016 = {
    "extractions(tenant_id, document_id)": """
        SELECT tenant_id, document_id, count(*) AS n
        FROM extractions
        GROUP BY tenant_id, document_id
        HAVING count(*) > 1
    """,
    "statement_lines(tenant_id, document_id, line_no)": """
        SELECT tenant_id, document_id, line_no, count(*) AS n
        FROM statement_lines
        GROUP BY tenant_id, document_id, line_no
        HAVING count(*) > 1
    """,
}

# Orphelins cross-tenant : chaque compteur doit valoir 0.
ISOLATION_CHECKS = {
    "journal_lines_vs_entries": """
        SELECT count(*) FROM journal_lines l
        JOIN journal_entries e ON e.id = l.entry_id
        WHERE l.tenant_id <> e.tenant_id
    """,
    "entries_vs_documents": """
        SELECT count(*) FROM journal_entries e
        JOIN source_documents d ON d.id = e.document_id
        WHERE e.tenant_id <> d.tenant_id
    """,
    "entries_vs_extractions": """
        SELECT count(*) FROM journal_entries e
        JOIN extractions x ON x.id = e.extraction_id
        WHERE e.tenant_id <> x.tenant_id
    """,
    "hitl_tasks_vs_entries": """
        SELECT count(*) FROM hitl_tasks t
        JOIN journal_entries e ON e.id = t.entry_id
        WHERE t.tenant_id <> e.tenant_id
    """,
    "statement_lines_vs_documents": """
        SELECT count(*) FROM statement_lines s
        JOIN source_documents d ON d.id = s.document_id
        WHERE s.tenant_id <> d.tenant_id
    """,
}


class ToolError(RuntimeError):
    pass


def pg_tool(name, pg_bin_dir=None):
    if pg_bin_dir:
        candidate = Path(pg_bin_dir) / name
        if candidate.is_file():
            return str(candidate)
        raise ToolError(f"{name} introuvable dans --pg-bin-dir")
    found = shutil.which(name)
    if not found:
        raise ToolError(f"{name} introuvable dans PATH (installer les outils PostgreSQL)")
    return found


def database_url(env_name):
    url = os.environ.get(env_name, "")
    if not url:
        raise ToolError(f"variable d'environnement {env_name} vide ou absente")
    return url


def run(cmd, *, input_text=None, check=True):
    result = subprocess.run(
        cmd, input=input_text, text=True, capture_output=True, timeout=3600
    )
    if check and result.returncode != 0:
        # Ne jamais echoer la commande : elle contient l'URL de base.
        raise ToolError(
            f"{Path(cmd[0]).name} a echoue (code {result.returncode}) : "
            + (result.stderr or result.stdout).strip()[:2000]
        )
    return result


def psql(url, sql, pg_bin_dir=None, check=True):
    return run(
        [
            pg_tool("psql", pg_bin_dir),
            "-X", "-qAt", "-v", "ON_ERROR_STOP=1", "-F", "\t",
            "--dbname", url,
        ],
        input_text=sql,
        check=check,
    ).stdout


def psql_scalar(url, sql, pg_bin_dir=None):
    return psql(url, sql, pg_bin_dir).strip()


def table_exists(url, table, pg_bin_dir=None):
    return psql_scalar(
        url, f"SELECT to_regclass('public.{table}') IS NOT NULL;", pg_bin_dir
    ) == "t"


# Contrainte composite qui bloque une ecriture pointant sur le document
# d'un autre tenant (migration pg 0004). La repetition exige que le
# refus vienne d'elle, pas d'une erreur quelconque.
CROSS_TENANT_CONSTRAINT = "fk_entries_document_tenant"

# Tables metier avec somme de controle par tenant : une egalite globale
# ne doit pas masquer un deplacement de lignes entre tenants.
TENANT_CHECKSUM_TABLES = (
    "source_documents", "journal_entries", "journal_lines",
    "hitl_tasks", "statement_lines",
)


def parse_tenant_checksums(rows):
    """Parse 'tenant<TAB>count<TAB>md5' par ligne (sortie psql)."""
    return {
        parts[0]: {"count": int(parts[1]), "md5": parts[2]}
        for parts in (line.split("\t") for line in rows.splitlines() if line)
    }


def parse_tenant_totals(rows):
    """Parse 'tenant<TAB>debit<TAB>credit' par ligne (sortie psql)."""
    return {
        parts[0]: {"debit": int(parts[1]), "credit": int(parts[2])}
        for parts in (line.split("\t") for line in rows.splitlines() if line)
    }


def verify(url, pg_bin_dir=None):
    """Comptages + sommes de controle, par tenant et au total."""
    tables = dict(CHECKSUM_TABLES)
    for table, expr in OPTIONAL_TABLES.items():
        if table_exists(url, table, pg_bin_dir):
            tables[table] = expr
    report = {"tables": {}, "isolation_orphans": {}}
    for table, expr in tables.items():
        row = psql_scalar(
            url,
            f"SELECT count(*) || '|' || COALESCE(md5(string_agg({expr}, E'\\n' "
            f"ORDER BY {expr})), 'empty') FROM {table};",
            pg_bin_dir,
        )
        count, checksum = row.split("|", 1)
        report["tables"][table] = {"count": int(count), "md5": checksum}
    # Detail par tenant pour les tables metier : comptage ET somme de
    # controle par tenant (ecritures, documents, taches de revue...).
    for table in TENANT_CHECKSUM_TABLES:
        expr = CHECKSUM_TABLES[table]
        rows = psql(
            url,
            f"SELECT tenant_id, count(*), "
            f"COALESCE(md5(string_agg({expr}, E'\\n' ORDER BY {expr})),"
            f" 'empty') FROM {table} "
            "GROUP BY tenant_id ORDER BY tenant_id;",
            pg_bin_dir,
        ).strip()
        by_tenant = parse_tenant_checksums(rows)
        report["tables"][table]["by_tenant"] = {
            tenant: detail["count"] for tenant, detail in by_tenant.items()
        }
        report["tables"][table]["by_tenant_md5"] = {
            tenant: detail["md5"] for tenant, detail in by_tenant.items()
        }
    # Totaux monetaires des lignes (XOF entier).
    row = psql_scalar(
        url,
        "SELECT COALESCE(SUM(debit),0) || '|' || COALESCE(SUM(credit),0) "
        "FROM journal_lines;",
        pg_bin_dir,
    )
    debit, credit = row.split("|")
    report["journal_lines_totals_xof"] = {
        "debit": int(debit), "credit": int(credit)
    }
    # Totaux debit/credit par tenant : l'equilibre global ne doit pas
    # masquer un desequilibre propre a un tenant.
    rows = psql(
        url,
        "SELECT tenant_id, COALESCE(SUM(debit),0), COALESCE(SUM(credit),0) "
        "FROM journal_lines GROUP BY tenant_id ORDER BY tenant_id;",
        pg_bin_dir,
    ).strip()
    report["journal_lines_totals_by_tenant_xof"] = parse_tenant_totals(rows)
    for name, sql in ISOLATION_CHECKS.items():
        report["isolation_orphans"][name] = int(
            psql_scalar(url, sql + ";", pg_bin_dir)
        )
    report["migrations_applied"] = (
        psql(
            url,
            "SELECT version FROM _schema_migrations ORDER BY version;",
            pg_bin_dir,
        ).split()
        if table_exists(url, "_schema_migrations", pg_bin_dir)
        else []
    )
    return report


def check_duplicates_0016(url, pg_bin_dir=None):
    """Doublons qui feraient echouer les index uniques de 0016."""
    found = {}
    for name, sql in DUPLICATE_CHECKS_0016.items():
        rows = psql(url, sql + ";", pg_bin_dir).strip()
        found[name] = [line.split("\t") for line in rows.splitlines() if line]
    return found


def sha256_file(path):
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def backup(url, out_path, pg_bin_dir=None):
    out_path = Path(out_path)
    if out_path.exists():
        raise ToolError(f"{out_path} existe deja : refus d'ecraser un dump")
    out_path.parent.mkdir(parents=True, exist_ok=True)
    run([
        pg_tool("pg_dump", pg_bin_dir),
        "--format=custom", "--no-owner", "--no-privileges",
        "--file", str(out_path), "--dbname", url,
    ])
    digest = sha256_file(out_path)
    Path(str(out_path) + ".sha256").write_text(
        f"{digest}  {out_path.name}\n", encoding="utf-8"
    )
    return {"dump": str(out_path), "bytes": out_path.stat().st_size,
            "sha256": digest}


def restore(url, dump_path, pg_bin_dir=None, allow_non_empty=False):
    dump_path = Path(dump_path)
    if not dump_path.is_file():
        raise ToolError(f"dump introuvable : {dump_path}")
    sidecar = Path(str(dump_path) + ".sha256")
    if sidecar.is_file():
        expected = sidecar.read_text(encoding="utf-8").split()[0]
        actual = sha256_file(dump_path)
        if actual != expected:
            raise ToolError("empreinte SHA-256 du dump differente du sidecar")
    existing = int(psql_scalar(
        url,
        "SELECT count(*) FROM information_schema.tables "
        "WHERE table_schema = 'public';",
        pg_bin_dir,
    ))
    if existing and not allow_non_empty:
        raise ToolError(
            f"base cible non vide ({existing} tables publiques) : "
            "restaurer dans une base jetable/vide, ou --allow-non-empty "
            "en connaissance de cause"
        )
    run([
        pg_tool("pg_restore", pg_bin_dir),
        "--no-owner", "--no-privileges", "--exit-on-error",
        "--dbname", url, str(dump_path),
    ])
    return {"restored_from": str(dump_path), "target_tables_before": existing}


# ---------------------------------------------------------------- rehearse

SEED_FICTIF = """
INSERT INTO tenants (id, name, country_code, created_at) VALUES
  ('tenant-a', 'Cabinet fictif A', 'CI', '2025-01-01T00:00:00Z'),
  ('tenant-b', 'Cabinet fictif B', 'TG', '2025-01-01T00:00:00Z');
INSERT INTO journal_codes (tenant_id, code, label, kind) VALUES
  ('tenant-a', 'HA', 'Achats', 'PURCHASES'),
  ('tenant-a', 'BQ', 'Banque', 'BANK'),
  ('tenant-a', 'OD', 'Divers', 'MISC'),
  ('tenant-b', 'HA', 'Achats', 'PURCHASES');
INSERT INTO accounts (code, label, class, normal_balance, is_postable) VALUES
  ('2442', 'Materiel informatique', 2, 'DEBIT', 1),
  ('401', 'Fournisseurs', 4, 'CREDIT', 1),
  ('4451', 'TVA recuperable', 4, 'DEBIT', 1),
  ('521', 'Banque locale', 5, 'DEBIT', 1)
ON CONFLICT (code) DO NOTHING;
INSERT INTO source_documents
  (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at,
   doc_type, triage_status, complexity)
VALUES
  ('doc-a1', 'tenant-a', 'UPLOAD', 'tenant-a/fictif-a1',
   repeat('a', 64), 'application/pdf', '2025-02-01T00:00:00Z',
   'PURCHASE_INVOICE', 'ACCEPTED', 'SIMPLE'),
  ('doc-a2', 'tenant-a', 'UPLOAD', 'tenant-a/fictif-a2',
   repeat('b', 64), 'application/pdf', '2025-02-02T00:00:00Z',
   'PURCHASE_INVOICE', 'ACCEPTED', 'SIMPLE'),
  ('doc-stmt-a', 'tenant-a', 'BANK_STATEMENT', 'tenant-a/fictif-stmt',
   repeat('c', 64), 'text/csv', '2025-02-03T00:00:00Z',
   'BANK_STATEMENT', 'ACCEPTED', 'SIMPLE'),
  ('doc-b1', 'tenant-b', 'UPLOAD', 'tenant-b/fictif-b1',
   repeat('d', 64), 'application/pdf', '2025-02-01T00:00:00Z',
   'PURCHASE_INVOICE', 'ACCEPTED', 'SIMPLE');
INSERT INTO extractions
  (id, tenant_id, document_id, model, schema_version, payload_json, created_at)
VALUES
  ('ext-a1', 'tenant-a', 'doc-a1', 'fictif', '1', '{}', '2025-02-01T01:00:00Z'),
  ('ext-a2', 'tenant-a', 'doc-a2', 'fictif', '1', '{}', '2025-02-02T01:00:00Z'),
  ('ext-b1', 'tenant-b', 'doc-b1', 'fictif', '1', '{}', '2025-02-01T01:00:00Z');
-- Proposition initiale pre-0014, toujours en validation humaine.
INSERT INTO journal_entries
  (id, tenant_id, journal_code, entry_date, description, status,
   document_id, extraction_id, confidence_bp, created_at)
VALUES ('entry-a-prop', 'tenant-a', 'HA', '2025-02-01',
        'Proposition fictive A', 'PENDING_HITL', 'doc-a1', 'ext-a1', 7000,
        '2025-02-01T02:00:00Z');
INSERT INTO journal_lines
  (id, tenant_id, entry_id, line_no, account_code, debit, credit, line_role)
VALUES
  ('line-a-prop-1', 'tenant-a', 'entry-a-prop', 1, '2442', 100000, 0, 'PRINCIPAL'),
  ('line-a-prop-2', 'tenant-a', 'entry-a-prop', 2, '4451', 18000, 0, 'VAT_INPUT'),
  ('line-a-prop-3', 'tenant-a', 'entry-a-prop', 3, '401', 0, 118000, 'THIRD_PARTY');
INSERT INTO hitl_tasks (id, tenant_id, entry_id, document_id, status, created_at)
VALUES ('task-a-prop', 'tenant-a', 'entry-a-prop', 'doc-a1', 'OPEN',
        '2025-02-01T02:00:00Z');
-- Ecriture comptabilisee pre-0014, puis extourne, puis remplacement
-- (meme extraction_id : 0014 ne doit bloquer ni l'une ni l'autre).
INSERT INTO journal_entries
  (id, tenant_id, journal_code, entry_date, description, status,
   document_id, extraction_id, confidence_bp, created_at)
VALUES ('entry-a-orig', 'tenant-a', 'HA', '2025-02-02',
        'Ecriture fictive A', 'PENDING_HITL', 'doc-a2', 'ext-a2', 9000,
        '2025-02-02T02:00:00Z');
INSERT INTO journal_lines
  (id, tenant_id, entry_id, line_no, account_code, debit, credit, line_role)
VALUES
  ('line-a-orig-1', 'tenant-a', 'entry-a-orig', 1, '2442', 50000, 0, 'PRINCIPAL'),
  ('line-a-orig-2', 'tenant-a', 'entry-a-orig', 2, '4451', 9000, 0, 'VAT_INPUT'),
  ('line-a-orig-3', 'tenant-a', 'entry-a-orig', 3, '401', 0, 59000, 'THIRD_PARTY');
INSERT INTO hitl_tasks
  (id, tenant_id, entry_id, document_id, status, created_at,
   resolved_by, resolved_at)
VALUES ('task-a-orig', 'tenant-a', 'entry-a-orig', 'doc-a2', 'APPROVED',
        '2025-02-02T02:00:00Z', 'fictif', '2025-02-02T03:00:00Z');
UPDATE journal_entries
SET status = 'POSTED', posted_at = '2025-02-02T03:00:00Z'
WHERE id = 'entry-a-orig';
INSERT INTO journal_entries
  (id, tenant_id, journal_code, entry_date, description, status,
   document_id, extraction_id, reverses_entry_id, created_at)
VALUES ('entry-a-rev', 'tenant-a', 'OD', '2025-02-04',
        'EXT- Ecriture fictive A', 'DRAFT', 'doc-a2', 'ext-a2',
        'entry-a-orig', '2025-02-04T02:00:00Z');
INSERT INTO journal_lines
  (id, tenant_id, entry_id, line_no, account_code, debit, credit, line_role)
VALUES
  ('line-a-rev-1', 'tenant-a', 'entry-a-rev', 1, '2442', 0, 50000, 'PRINCIPAL'),
  ('line-a-rev-2', 'tenant-a', 'entry-a-rev', 2, '4451', 0, 9000, 'VAT_INPUT'),
  ('line-a-rev-3', 'tenant-a', 'entry-a-rev', 3, '401', 59000, 0, 'THIRD_PARTY');
UPDATE journal_entries
SET status = 'POSTED', posted_at = '2025-02-04T03:00:00Z'
WHERE id = 'entry-a-rev';
INSERT INTO journal_entries
  (id, tenant_id, journal_code, entry_date, description, status,
   document_id, extraction_id, created_at)
VALUES ('entry-a-repl', 'tenant-a', 'HA', '2025-02-05',
        'Remplacement fictif A', 'DRAFT', 'doc-a2', 'ext-a2',
        '2025-02-05T02:00:00Z');
INSERT INTO journal_lines
  (id, tenant_id, entry_id, line_no, account_code, debit, credit, line_role)
VALUES
  ('line-a-repl-1', 'tenant-a', 'entry-a-repl', 1, '2442', 51000, 0, 'PRINCIPAL'),
  ('line-a-repl-2', 'tenant-a', 'entry-a-repl', 2, '4451', 9180, 0, 'VAT_INPUT'),
  ('line-a-repl-3', 'tenant-a', 'entry-a-repl', 3, '401', 0, 60180, 'THIRD_PARTY');
UPDATE journal_entries
SET status = 'POSTED', posted_at = '2025-02-05T03:00:00Z'
WHERE id = 'entry-a-repl';
-- Second tenant, isole.
INSERT INTO journal_entries
  (id, tenant_id, journal_code, entry_date, description, status,
   document_id, extraction_id, confidence_bp, created_at)
VALUES ('entry-b-prop', 'tenant-b', 'HA', '2025-02-01',
        'Proposition fictive B', 'PENDING_HITL', 'doc-b1', 'ext-b1', 7000,
        '2025-02-01T02:00:00Z');
INSERT INTO journal_lines
  (id, tenant_id, entry_id, line_no, account_code, debit, credit, line_role)
VALUES
  ('line-b-prop-1', 'tenant-b', 'entry-b-prop', 1, '2442', 20000, 0, 'PRINCIPAL'),
  ('line-b-prop-2', 'tenant-b', 'entry-b-prop', 2, '401', 0, 20000, 'THIRD_PARTY');
INSERT INTO hitl_tasks (id, tenant_id, entry_id, document_id, status, created_at)
VALUES ('task-b-prop', 'tenant-b', 'entry-b-prop', 'doc-b1', 'OPEN',
        '2025-02-01T02:00:00Z');
-- Releve fictif (lignes pour le controle doublons 0016).
INSERT INTO financial_accounts
  (id, tenant_id, kind, label, ledger_account_code, journal_code, created_at)
VALUES ('fa-a', 'tenant-a', 'BANK', 'Banque fictive A', '521', 'BQ',
        '2025-02-03T00:00:00Z');
INSERT INTO statement_lines
  (id, tenant_id, financial_account_id, document_id, line_no, value_date,
   label, amount_xof, created_at)
VALUES
  ('stmt-a-1', 'tenant-a', 'fa-a', 'doc-stmt-a', 1, '2025-02-03',
   'Ligne fictive 1', 118000, '2025-02-03T01:00:00Z'),
  ('stmt-a-2', 'tenant-a', 'fa-a', 'doc-stmt-a', 2, '2025-02-03',
   'Ligne fictive 2', -59000, '2025-02-03T01:00:00Z');
"""


def _with_dbname(url, dbname):
    parsed = urlparse(url)
    return urlunparse(parsed._replace(path="/" + dbname))


def _is_local(url):
    host = urlparse(url).hostname
    return host in (None, "", "localhost", "127.0.0.1", "::1")


def apply_pg_migrations(url, pg_bin_dir, upto=None, after=None):
    import migrate as migrate_module

    applied = set()
    if table_exists(url, "_schema_migrations", pg_bin_dir):
        applied = set(psql(
            url, "SELECT version FROM _schema_migrations;", pg_bin_dir
        ).split())
    else:
        psql(
            url,
            "CREATE TABLE _schema_migrations (version TEXT PRIMARY KEY);",
            pg_bin_dir,
        )
    done = []
    for migration in migrate_module.MIGRATIONS["pg"]:
        version = migration.name
        if after and version <= after:
            continue
        if upto and version > upto:
            continue
        if version in applied:
            continue
        sql = migration.read_text(encoding="utf-8")
        psql(
            url,
            "BEGIN;\n" + sql
            + f"\nINSERT INTO _schema_migrations (version) VALUES ('{version}');"
            + "\nCOMMIT;",
            pg_bin_dir,
        )
        done.append(version)
    return done


def rehearse(admin_url, pg_bin_dir=None, keep=False,
             allow_remote_disposable=False):
    if not allow_remote_disposable and not _is_local(admin_url):
        raise ToolError(
            "rehearse refuse une base non locale "
            "(--allow-remote-disposable pour une instance jetable assumee)"
        )
    suffix = secrets.token_hex(4)
    names = {role: f"ohada_rehearse_{role}_{suffix}"
             for role in ("src", "dst", "dup")}
    urls = {role: _with_dbname(admin_url, name)
            for role, name in names.items()}
    evidence = {"databases": names, "steps": []}
    created = []
    try:
        for role, name in names.items():
            psql(admin_url, f'CREATE DATABASE "{name}";', pg_bin_dir)
            created.append(name)
        # 1. Historique fictif avant 0014 (migrations jusqu'a 0013).
        evidence["migrations_pre_0014"] = apply_pg_migrations(
            urls["src"], pg_bin_dir, upto="0013_document_imputation_suggestions.sql"
        )
        # Versions reelles de l'instance jetable : la preuve doit dire
        # sur quelle majeure PostgreSQL et quel pgvector elle a tourne.
        evidence["server"] = {
            "postgres_version": psql_scalar(
                urls["src"], "SHOW server_version;", pg_bin_dir
            ),
            "pgvector_version": psql_scalar(
                urls["src"],
                "SELECT extversion FROM pg_extension "
                "WHERE extname = 'vector';",
                pg_bin_dir,
            )
            or None,
        }
        psql(urls["src"], SEED_FICTIF, pg_bin_dir)
        before_upgrade = verify(urls["src"], pg_bin_dir)
        evidence["before_upgrade"] = before_upgrade
        evidence["steps"].append("seed fictif pre-0014 applique")

        # 2. Controle doublons 0016 : negatif sur copie jetable.
        with tempfile.TemporaryDirectory() as tmp:
            pre_dump = Path(tmp) / "pre-0014.dump"
            backup(urls["src"], pre_dump, pg_bin_dir)
            restore(urls["dup"], pre_dump, pg_bin_dir)
            psql(
                urls["dup"],
                "INSERT INTO extractions (id, tenant_id, document_id, model,"
                " schema_version, payload_json, created_at) VALUES"
                " ('ext-a1-dup', 'tenant-a', 'doc-a1', 'fictif', '1', '{}',"
                " '2025-02-06T00:00:00Z');",
                pg_bin_dir,
            )
            dup_found = check_duplicates_0016(urls["dup"], pg_bin_dir)
            evidence["duplicate_check_negative"] = dup_found
            if not any(dup_found.values()):
                raise ToolError("le controle doublons 0016 n'a rien detecte")
            evidence["steps"].append(
                "doublon extraction fictif detecte par check-0016"
            )
        clean = check_duplicates_0016(urls["src"], pg_bin_dir)
        evidence["duplicate_check_before_0016"] = clean
        if any(clean.values()):
            raise ToolError(f"doublons inattendus avant 0016 : {clean}")

        # 3. Montee de version 0014 -> 0016 sur l'historique.
        evidence["migrations_upgrade"] = apply_pg_migrations(
            urls["src"], pg_bin_dir, after="0013_document_imputation_suggestions.sql"
        )
        after_upgrade = verify(urls["src"], pg_bin_dir)
        evidence["after_upgrade"] = after_upgrade
        for table in CHECKSUM_TABLES:
            if before_upgrade["tables"][table] != after_upgrade["tables"][table]:
                raise ToolError(
                    f"somme de controle modifiee par la montee : {table}"
                )
        if after_upgrade["tables"]["proposal_hitl_entries"]["count"] != 3:
            raise ToolError(
                "proposal_hitl_entries : 3 propositions initiales attendues "
                "(prop A, orig A, prop B), obtenu "
                f"{after_upgrade['tables']['proposal_hitl_entries']['count']}"
            )
        evidence["steps"].append(
            "montee 0014-0016 : sommes de controle inchangees, "
            "3 propositions initiales reprises"
        )

        # 4. Backup -> restore dans une base vide, comparaison complete.
        with tempfile.TemporaryDirectory() as tmp:
            dump = Path(tmp) / "ohada-rehearse.dump"
            evidence["backup"] = backup(urls["src"], dump, pg_bin_dir)
            evidence["backup"]["dump"] = dump.name
            evidence["restore"] = restore(urls["dst"], dump, pg_bin_dir)
            evidence["restore"]["restored_from"] = dump.name
        after_restore = verify(urls["dst"], pg_bin_dir)
        evidence["after_restore"] = after_restore
        if after_restore != after_upgrade:
            raise ToolError("verification apres restauration differente")
        evidence["steps"].append(
            "backup/restore : comptages et sommes identiques"
        )
        # Sommes par tenant (ecritures/documents/taches) aux 3 etapes :
        # avant migration, apres migration, apres restauration.
        evidence["tenant_checksums"] = {
            stage: {
                table: report["tables"][table]["by_tenant_md5"]
                for table in (
                    "journal_entries", "source_documents", "hitl_tasks",
                )
            }
            for stage, report in (
                ("before_migration", before_upgrade),
                ("after_migration", after_upgrade),
                ("after_restore", after_restore),
            )
        }
        stages = list(evidence["tenant_checksums"].values())
        if not (stages[0] == stages[1] == stages[2]):
            raise ToolError(
                "sommes de controle par tenant differentes entre etapes"
            )
        evidence["steps"].append(
            "sommes par tenant identiques avant/apres migration "
            "et apres restauration"
        )

        # 5. Isolation tenant : orphelins 0 + insertion cross-tenant refusee.
        for tenant, totals in (
            after_restore["journal_lines_totals_by_tenant_xof"].items()
        ):
            if totals["debit"] != totals["credit"]:
                raise ToolError(
                    f"tenant {tenant} desequilibre apres restauration : "
                    f"{totals}"
                )
        if any(after_restore["isolation_orphans"].values()):
            raise ToolError("orphelins cross-tenant apres restauration")
        # Operation autorisee dans le meme tenant : doit reussir
        # (controle positif, sinon le refus cross-tenant ne prouve rien),
        # puis etre retiree pour laisser les sommes inchangees.
        psql(
            urls["dst"],
            "INSERT INTO journal_entries (id, tenant_id, journal_code,"
            " entry_date, description, status, document_id, created_at)"
            " VALUES ('entry-same-tenant', 'tenant-a', 'HA', '2025-02-07',"
            " 'meme tenant fictif', 'DRAFT', 'doc-a1',"
            " '2025-02-07T00:00:00Z');"
            " DELETE FROM journal_entries WHERE id = 'entry-same-tenant';",
            pg_bin_dir,
        )
        attempt = run(
            [
                pg_tool("psql", pg_bin_dir), "-X", "-qAt",
                "-v", "ON_ERROR_STOP=1", "--dbname", urls["dst"],
            ],
            input_text=(
                "INSERT INTO journal_entries (id, tenant_id, journal_code,"
                " entry_date, description, status, document_id, created_at)"
                " VALUES ('entry-cross', 'tenant-a', 'HA', '2025-02-07',"
                " 'cross-tenant fictif', 'DRAFT', 'doc-b1',"
                " '2025-02-07T00:00:00Z');"
            ),
            check=False,
        )
        evidence["cross_tenant_insert_rejected"] = attempt.returncode != 0
        if attempt.returncode == 0:
            raise ToolError("insertion cross-tenant acceptee")
        if CROSS_TENANT_CONSTRAINT not in (attempt.stderr or ""):
            raise ToolError(
                "refus cross-tenant sans la contrainte attendue "
                f"{CROSS_TENANT_CONSTRAINT} : "
                + (attempt.stderr or "").strip()[:500]
            )
        evidence["isolation"] = {
            "same_tenant_insert": "OK (inseree puis retiree)",
            "cross_tenant_rejected_by": CROSS_TENANT_CONSTRAINT,
        }
        evidence["steps"].append(
            "isolation tenant : 0 orphelin, meme tenant OK, "
            f"cross-tenant refuse par {CROSS_TENANT_CONSTRAINT}"
        )
        evidence["result"] = "OK"
        return evidence
    finally:
        if not keep:
            for name in created:
                psql(
                    admin_url,
                    f'DROP DATABASE IF EXISTS "{name}" WITH (FORCE);',
                    pg_bin_dir,
                    check=False,
                )


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pg-bin-dir", help="repertoire des outils PostgreSQL")
    sub = parser.add_subparsers(dest="command", required=True)

    p = sub.add_parser("backup")
    p.add_argument("--database-url-env", default="DATABASE_URL")
    p.add_argument("--out", required=True)

    p = sub.add_parser("restore")
    p.add_argument("--database-url-env", default="RESTORE_DATABASE_URL")
    p.add_argument("--in", dest="dump", required=True)
    p.add_argument("--allow-non-empty", action="store_true")

    p = sub.add_parser("verify")
    p.add_argument("--database-url-env", default="DATABASE_URL")

    p = sub.add_parser("check-0016")
    p.add_argument("--database-url-env", default="DATABASE_URL")

    p = sub.add_parser("rehearse")
    p.add_argument("--admin-url-env", default="REHEARSE_ADMIN_URL")
    p.add_argument("--keep", action="store_true",
                   help="ne pas supprimer les bases jetables")
    p.add_argument("--allow-remote-disposable", action="store_true")

    args = parser.parse_args(argv)
    try:
        if args.command == "backup":
            result = backup(
                database_url(args.database_url_env), args.out, args.pg_bin_dir
            )
        elif args.command == "restore":
            result = restore(
                database_url(args.database_url_env), args.dump,
                args.pg_bin_dir, allow_non_empty=args.allow_non_empty,
            )
        elif args.command == "verify":
            result = verify(
                database_url(args.database_url_env), args.pg_bin_dir
            )
        elif args.command == "check-0016":
            result = check_duplicates_0016(
                database_url(args.database_url_env), args.pg_bin_dir
            )
            print(json.dumps(result, indent=2, ensure_ascii=False))
            return 2 if any(result.values()) else 0
        else:
            result = rehearse(
                database_url(args.admin_url_env), args.pg_bin_dir,
                keep=args.keep,
                allow_remote_disposable=args.allow_remote_disposable,
            )
    except ToolError as error:
        print(f"Erreur backup/restore : {error}", file=sys.stderr)
        return 1
    print(json.dumps(result, indent=2, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    sys.exit(main())
