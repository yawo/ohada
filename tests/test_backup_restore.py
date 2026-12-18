"""Tests unitaires legers de scripts/backup_restore.py (#108).

La preuve complete est la repetition `rehearse` sur PostgreSQL jetable
(docs/backup-restore.md) ; ici on verrouille les garde-fous purs :
refus base non locale, controle doublons 0016 present, empreinte dump.
"""

import importlib.util
import pathlib
import sys

import pytest

ROOT = pathlib.Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location(
    "backup_restore", ROOT / "scripts" / "backup_restore.py"
)
backup_restore = importlib.util.module_from_spec(spec)
sys.modules["backup_restore"] = backup_restore
spec.loader.exec_module(backup_restore)


def test_duplicate_checks_cover_0016_unique_indexes():
    checks = backup_restore.DUPLICATE_CHECKS_0016
    assert set(checks) == {
        "extractions(tenant_id, document_id)",
        "statement_lines(tenant_id, document_id, line_no)",
    }
    for sql in checks.values():
        assert "HAVING count(*) > 1" in sql


def test_rehearse_refuses_remote_database_by_default():
    with pytest.raises(backup_restore.ToolError):
        backup_restore.rehearse("postgresql://user@db.example.com/postgres")


def test_local_detection():
    assert backup_restore._is_local("postgresql://postgres@/postgres?host=/tmp/sock")
    assert backup_restore._is_local("postgresql://postgres@localhost:5432/postgres")
    assert not backup_restore._is_local("postgresql://postgres@db.example.com/postgres")


def test_backup_refuses_overwrite(tmp_path):
    dump = tmp_path / "existing.dump"
    dump.write_bytes(b"fictif")
    with pytest.raises(backup_restore.ToolError):
        backup_restore.backup("postgresql://postgres@localhost/postgres", dump)


def test_sha256_file(tmp_path):
    path = tmp_path / "x.bin"
    path.write_bytes(b"ohada-fictif")
    assert backup_restore.sha256_file(path) == (
        "49c5b2158a50d571d49cabbe7a151278a265434b3496a25e85b4df4080970ec2"
    )


def test_parse_tenant_totals():
    rows = "tenant-a\t296180\t296180\ntenant-b\t20000\t20000\n"
    assert backup_restore.parse_tenant_totals(rows) == {
        "tenant-a": {"debit": 296180, "credit": 296180},
        "tenant-b": {"debit": 20000, "credit": 20000},
    }
    assert backup_restore.parse_tenant_totals("") == {}


def test_parse_tenant_checksums():
    rows = "tenant-a\t4\tabc123\ntenant-b\t1\tdef456\n"
    assert backup_restore.parse_tenant_checksums(rows) == {
        "tenant-a": {"count": 4, "md5": "abc123"},
        "tenant-b": {"count": 1, "md5": "def456"},
    }
    assert backup_restore.parse_tenant_checksums("") == {}


def test_tenant_checksum_tables_cover_entries_documents_hitl():
    assert {
        "journal_entries", "source_documents", "hitl_tasks",
    } <= set(backup_restore.TENANT_CHECKSUM_TABLES)
    assert backup_restore.CROSS_TENANT_CONSTRAINT == (
        "fk_entries_document_tenant"
    )
