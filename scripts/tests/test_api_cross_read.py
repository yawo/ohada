#!/usr/bin/env python3
"""Lecture croisée multi-processus (#108) — test local uniquement.

Deux vrais processus API (ports distincts) partagent une base SQLite
jetable et un répertoire de stockage de test. Un document fictif est
importé par l'API A, téléchargé par l'API B sous le même identifiant,
puis renvoyé à l'identique par B : le second envoi doit répondre 409
sans créer de doublon (nombre et identifiants du catalogue SQLite
inchangés avant/après réimport), et l'original doit rester lisible.

Aucun appel externe : les fournisseurs IA (triage/extraction) sont
remplacés par un faux serveur HTTP local, via `JEV_API_URL` /
`GEMINI_API_URL`. Le stockage n'est jamais lu directement : seule
l'API sert les octets, comparés par SHA-256.

Limite : ce test local ne valide ni GCS ni Cloud Run (sémantique du
montage, identité, trafic). Il prouve le comportement applicatif de
deux instances partageant base et stockage.

Rejeu : `python3 scripts/tests/test_api_cross_read.py`
(binaire : `OHADA_API_BIN` si défini, sinon `cargo build -p api-server`).
"""

from __future__ import annotations

import hashlib
import json
import os
import shutil
import socket
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

TENANT = "tenant-cross-read"
TOKEN = "ohada_cross_read_fictif_0123456789abcdef"
# Document fictif : les octets comptent, pas le rendu PDF.
DOCUMENT = (
    b"%PDF-1.4\n% facture fictive cross-read #108\n"
    b"Fournisseur Fictif SARL - F-108 - 1180 XOF\n%%EOF\n"
)

EXTRACTION = {
    "schema_version": "1",
    "document_type": "PURCHASE_INVOICE",
    "currency": "XOF",
    "supplier": {
        "name": "Fournisseur Fictif SARL",
        "tax_id": None,
        "tax_id_kind": "ABSENT",
        "confidence_bp": 9000,
    },
    "document": {"number": "F-108", "issue_date": "2026-01-01", "confidence_bp": 9000},
    "lines": [
        {
            "line_ref": "L1",
            "description": "Service fictif",
            "amount_ht": 1000,
            "vat_rate_printed_pct": 18,
            "vat_amount": 180,
            "amount_ttc": 1180,
            "confidence_bp": 9500,
        }
    ],
    "totals": {
        "total_ht": 1000,
        "total_vat": 180,
        "total_ttc": 1180,
        "arithmetic_consistent": True,
    },
    "e_invoice": {"kind": "NONE", "qr_code_present": False, "evidence": ""},
    "tg_tax_attestation": {"status": "NOT_APPLICABLE"},
    "mobile_money": {"is_mobile_money": False},
    "quality": {"overall_confidence_bp": 9500, "flags": []},
}


class CheckFailure(AssertionError):
    pass


def check(condition: bool, message: str) -> None:
    if not condition:
        raise CheckFailure(message)
    print(f"  ok: {message}")


def catalogue_ids(db_path: Path) -> list[str]:
    """Identifiants documents du tenant, lus dans le catalogue SQLite."""
    with sqlite3.connect(f"file:{db_path}?mode=ro", uri=True) as conn:
        rows = conn.execute(
            "SELECT id FROM source_documents WHERE tenant_id = ? ORDER BY id",
            (TENANT,),
        ).fetchall()
    return [row[0] for row in rows]


class FakeProviderServer:
    """Faux fournisseurs : socket ouvert dès la construction.

    `shutdown()` attend la fin de `serve_forever()` : il ne doit être
    appelé que si la boucle a effectivement démarré, sinon il bloque
    indéfiniment. Si le démarrage échoue après l'ouverture du socket,
    on ferme le socket (`server_close()`) sans attendre la boucle.
    """

    def __init__(self) -> None:
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), FakeProviders)
        self.serving = False
        self.thread: threading.Thread | None = None

    @property
    def port(self) -> int:
        return int(self.server.server_address[1])

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self.port}"

    def start(self, thread_factory=threading.Thread) -> None:
        started = threading.Event()

        def serve() -> None:
            self.serving = True
            started.set()
            self.server.serve_forever()

        try:
            self.thread = thread_factory(target=serve, daemon=True)
            self.thread.start()
        except BaseException:
            # Échec après ouverture du socket, boucle jamais lancée :
            # fermer le socket, ne jamais appeler shutdown().
            self.close()
            raise
        if not started.wait(timeout=10):
            self.close()
            raise CheckFailure("boucle des faux fournisseurs sans démarrage")

    def close(self) -> list[str]:
        errors: list[str] = []
        try:
            if self.serving:
                self.server.shutdown()
                self.serving = False
        except Exception as error:  # noqa: BLE001 - signaler, pas masquer
            errors.append(f"arrêt faux fournisseurs : {error}")
        finally:
            try:
                self.server.server_close()
            except Exception as error:  # noqa: BLE001
                errors.append(f"fermeture socket faux fournisseurs : {error}")
        return errors


def check_provider_startup_failure() -> None:
    """Échec de démarrage après ouverture du socket, borné à 5 s.

    Reproduit le cas où la boucle de service n'a jamais démarré :
    le nettoyage doit fermer le socket sans appeler `shutdown()`
    (qui bloquerait), sortir sans se bloquer et libérer le port.
    """

    class FailingThread:
        def __init__(self, *args: object, **kwargs: object) -> None:
            pass

        def start(self) -> None:
            raise RuntimeError("échec de démarrage simulé")

    outcome: dict[str, object] = {}

    def scenario() -> None:
        providers = FakeProviderServer()
        outcome["port"] = providers.port
        try:
            providers.start(thread_factory=FailingThread)
        except RuntimeError:
            outcome["raised"] = True
        outcome["serving"] = providers.serving
        outcome["cleanup_errors"] = cleanup([], providers, None)

    worker = threading.Thread(target=scenario, daemon=True)
    worker.start()
    worker.join(timeout=5)
    check(not worker.is_alive(), "échec démarrage fournisseurs : sortie sans blocage (< 5 s)")
    check(outcome.get("raised") is True, "échec démarrage fournisseurs : erreur propagée")
    check(outcome.get("serving") is False, "boucle de service jamais lancée : shutdown() non appelé")
    check(
        outcome.get("cleanup_errors") == [],
        f"nettoyage après échec démarrage : {outcome.get('cleanup_errors')}",
    )
    port = int(outcome["port"])  # type: ignore[arg-type]
    with socket.socket() as sock:
        sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        sock.bind(("127.0.0.1", port))
    check(True, f"port {port} libéré après échec de démarrage")


def cleanup(
    processes: list[subprocess.Popen],
    providers: FakeProviderServer | None,
    workdir: Path | None,
) -> list[str]:
    """Nettoie tout, même après échec ; retourne les erreurs rencontrées."""
    errors: list[str] = []
    for process in processes:
        try:
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait(timeout=10)
            if process.poll() is None:
                errors.append(f"processus API pid {process.pid} toujours vivant")
        except Exception as error:  # noqa: BLE001 - signaler, pas masquer
            errors.append(f"arrêt processus pid {process.pid} : {error}")
    if providers is not None:
        errors.extend(providers.close())
    if workdir is not None:
        try:
            shutil.rmtree(workdir)
        except FileNotFoundError:
            pass
        except Exception as error:  # noqa: BLE001
            errors.append(f"suppression {workdir} : {error}")
        if workdir.exists():
            errors.append(f"répertoire temporaire toujours présent : {workdir}")
    return errors


class FakeProviders(BaseHTTPRequestHandler):
    """Triage + extraction fictifs, en local uniquement."""

    calls: list[str] = []

    def log_message(self, *args: object) -> None:  # silence
        pass

    def do_POST(self) -> None:  # noqa: N802 (API http.server)
        length = int(self.headers.get("Content-Length") or 0)
        self.rfile.read(length)
        type(self).calls.append(self.path)
        if self.path == "/triage":
            body = {
                "is_accounting_document": True,
                "document_type": "PURCHASE_INVOICE",
                "complexity": "SIMPLE",
            }
        elif ":generateContent" in self.path:
            body = {
                "candidates": [
                    {"content": {"parts": [{"text": json.dumps(EXTRACTION)}]}}
                ]
            }
        else:
            self.send_response(404)
            self.end_headers()
            return
        payload = json.dumps(body).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)


def free_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


def http(
    method: str,
    url: str,
    *,
    body: bytes | None = None,
    content_type: str | None = None,
    token: str | None = TOKEN,
) -> tuple[int, bytes]:
    request = urllib.request.Request(url, data=body, method=method)
    if token:
        request.add_header("Authorization", f"Bearer {token}")
    if content_type:
        request.add_header("Content-Type", content_type)
    try:
        with urllib.request.urlopen(request, timeout=30) as response:
            return response.status, response.read()
    except urllib.error.HTTPError as error:
        return error.code, error.read()


def wait_health(base: str, process: subprocess.Popen, log: Path) -> None:
    deadline = time.monotonic() + 60
    while time.monotonic() < deadline:
        if process.poll() is not None:
            raise CheckFailure(
                f"processus API arrêté (code {process.returncode}) :\n"
                + log.read_text(errors="replace")[-2000:]
            )
        try:
            status, _ = http("GET", f"{base}/health", token=None)
            if status == 200:
                return
        except OSError:
            pass
        time.sleep(0.25)
    raise CheckFailure(f"/health sans réponse sur {base} :\n" + log.read_text(errors="replace")[-2000:])


def build_binary(repo: Path) -> Path:
    override = os.environ.get("OHADA_API_BIN")
    if override:
        return Path(override)
    cargo = shutil.which("cargo") or str(Path.home() / ".cargo" / "bin" / "cargo")
    print("build: cargo build -p api-server")
    subprocess.run(
        [cargo, "build", "-p", "api-server"], cwd=repo, check=True
    )
    target = Path(os.environ.get("CARGO_TARGET_DIR", repo / "target"))
    return target / "debug" / "api-server"


def main() -> int:
    repo = Path(__file__).resolve().parents[2]
    binary = build_binary(repo)
    check(binary.is_file(), f"binaire API présent : {binary}")

    providers: FakeProviderServer | None = None
    workdir: Path | None = None
    processes: list[subprocess.Popen] = []
    failure: BaseException | None = None
    try:
        check_provider_startup_failure()
        providers = FakeProviderServer()
        providers.start()
        provider_url = providers.url
        workdir = Path(tempfile.mkdtemp(prefix="ohada-cross-read-"))
        storage = workdir / "storage"
        storage.mkdir()
        env = {
            **os.environ,
            "DATABASE_URL": "sqlite:cross-read.db",
            "API_TOKEN_HASH_KEY": "cross-read-fictif-" + "0" * 32,
            "API_TENANT_TOKENS": f"{TENANT}@TG:admin:read,hitl,admin:{TOKEN}",
            "STORAGE_DIR": str(storage),
            "FRONTEND_DIST_DIR": str(workdir / "no-frontend"),
            "OHADA_AI_PROVIDER": "legacy",
            "JEV_API_URL": provider_url,
            "JEV_API_KEY": "fictif",
            "GEMINI_API_URL": provider_url,
            "GEMINI_API_KEY": "fictif",
        }
        # Aucun appel externe : tout pointe en local, proxies neutralisés.
        for var in ("http_proxy", "https_proxy", "HTTP_PROXY", "HTTPS_PROXY"):
            env.pop(var, None)
        env["NO_PROXY"] = "127.0.0.1,localhost"

        bases = []
        for name in ("A", "B"):
            port = free_port()
            log = workdir / f"api-{name}.log"
            with log.open("wb") as sink:
                process = subprocess.Popen(
                    [str(binary)],
                    cwd=workdir,
                    env={**env, "API_BIND_ADDR": f"127.0.0.1:{port}"},
                    stdout=sink,
                    stderr=subprocess.STDOUT,
                )
            processes.append(process)
            base = f"http://127.0.0.1:{port}"
            # Démarrage séquentiel : migrations/seed du premier terminés
            # avant le second (base SQLite partagée).
            wait_health(base, process, log)
            bases.append(base)
            print(f"  ok: API {name} prête sur {base} (pid {process.pid})")
        base_a, base_b = bases
        check(base_a != base_b, "ports distincts pour A et B")

        sent_sha = hashlib.sha256(DOCUMENT).hexdigest()
        print(f"document fictif: {len(DOCUMENT)} octets, sha256 {sent_sha}")

        status, payload = http(
            "POST", f"{base_a}/documents", body=DOCUMENT,
            content_type="application/pdf",
        )
        check(status == 201, f"import par A : HTTP {status} (attendu 201)")
        document = json.loads(payload)["document"]
        document_id = document["id"]
        check(document["sha256"] == sent_sha, "sha256 enregistré = sha256 envoyé")
        check(
            document["status"] == "EXTRACTED" and not document["error_message"],
            f"pipeline local terminé : statut {document['status']}",
        )
        print(f"  document_id: {document_id}")

        status, payload = http(
            "GET", f"{base_b}/tenants/{TENANT}/documents/{document_id}/file"
        )
        check(status == 200, f"téléchargement par B : HTTP {status} (attendu 200)")
        check(
            hashlib.sha256(payload).hexdigest() == sent_sha,
            "sha256 téléchargé par B = sha256 envoyé à A",
        )
        check(payload == DOCUMENT, "octets téléchargés par B identiques aux octets envoyés")

        ids_before = catalogue_ids(workdir / "cross-read.db")
        check(
            ids_before == [document_id],
            f"catalogue avant réimport : {len(ids_before)} document(s) {ids_before}",
        )

        status, payload = http(
            "POST", f"{base_b}/documents", body=DOCUMENT,
            content_type="application/pdf",
        )
        check(status == 409, f"renvoi des mêmes octets par B : HTTP {status} (attendu 409)")
        duplicate = json.loads(payload)
        check(
            duplicate.get("document_id") == document_id,
            "409 référence l'identifiant d'origine",
        )
        ids_after = catalogue_ids(workdir / "cross-read.db")
        check(
            ids_after == ids_before,
            f"catalogue après réimport inchangé : {len(ids_after)} document(s) "
            f"{ids_after} (avant : {len(ids_before)} {ids_before})",
        )

        status, payload = http(
            "GET", f"{base_b}/tenants/{TENANT}/documents/{document_id}/file"
        )
        check(status == 200, f"original toujours lisible par B : HTTP {status}")
        check(
            hashlib.sha256(payload).hexdigest() == sent_sha,
            "empreinte de l'original inchangée après le 409",
        )

        unexpected = [
            path for path in FakeProviders.calls
            if path != "/triage" and ":generateContent" not in path
        ]
        check(not unexpected, f"aucun appel fournisseur inattendu : {FakeProviders.calls}")
        print("PASS: lecture croisée A -> B, doublon refusé, original intact")
    except BaseException as error:  # nettoyage même si démarrage/test échoue
        failure = error
    cleanup_errors = cleanup(processes, providers, workdir)
    if cleanup_errors:
        for error in cleanup_errors:
            print(f"ÉCHEC NETTOYAGE: {error}", file=sys.stderr)
        raise CheckFailure(
            "nettoyage incomplet : " + "; ".join(cleanup_errors)
        ) from failure
    print("nettoyage: processus arrêtés, répertoire temporaire supprimé")
    if failure is not None:
        raise failure
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except CheckFailure as failure:
        print(f"FAIL: {failure}", file=sys.stderr)
        sys.exit(1)
