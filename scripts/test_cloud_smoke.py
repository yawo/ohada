#!/usr/bin/env python3
"""Local checks only. Uses mocked HTTP and a local filesystem, never GCP."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
URL = "https://ohada-isolated-gt5gh6rgza-uw.a.run.app"
REVISION = "ohada-isolated-gh-42-1"


class SmokeTest(unittest.TestCase):
    def smoke(self, *args, env=None, status=None):
        return subprocess.run(
            ["bash", HERE / "cloud_run_smoke.sh", *args], env=env,
            input=json.dumps(status) if status is not None else None,
            capture_output=True, text=True, check=False, timeout=10,
        )

    def test_resolve_target(self):
        def status(url=URL, revision=REVISION, traffic=None, ready="True"):
            return {"status": {"url": url, "latestCreatedRevisionName": REVISION,
                               "latestReadyRevisionName": revision,
                               "conditions": [{"type": "Ready", "status": ready}],
                               "traffic": traffic if traffic is not None else [
                                   {"revisionName": revision, "percent": 100},
                                   {"revisionName": "ohada-old", "tag": "canary"}]}}
        good = self.smoke("target", REVISION, status=status())
        self.assertEqual((good.returncode, good.stdout.strip()), (0, URL), good.stderr)
        for state in (status(url="https://example.com"), status(revision="ohada-old"),
                      status(ready="False"), status(traffic=[]), status(traffic=[
                          {"revisionName": REVISION, "percent": 80},
                          {"revisionName": "ohada-old", "percent": 20}])):
            with self.subTest(state=state):
                self.assertNotEqual(self.smoke("target", REVISION, status=state).returncode, 0)

    def test_probe(self):
        with tempfile.TemporaryDirectory() as root:
            fake = Path(root) / "curl"
            fake.write_text('''#!/bin/bash
set -eu
[[ ! -v HEALTH_ID_TOKEN ]]
IFS= read -r header
[[ "$header" == 'Authorization: Bearer synthetic.token.only' ]]
[[ $1 == --disable && ${!#} == "$EXPECT_URL/health" ]]
while [[ $1 != --output ]]; do shift; done
printf '%s' "$FAKE_BODY" > "$2"
printf '%s' "$FAKE_CODE"
exit "$FAKE_EXIT"
''')
            fake.chmod(0o700)
            env = os.environ | {"PATH": f"{root}:{os.environ['PATH']}",
                                "HEALTH_ID_TOKEN": "synthetic.token.only", "EXPECT_URL": URL}
            for code, body, exit_code, success in (
                ("200", '{"status":"ok"}', "0", True),
                ("200", '{"status":"down"}', "0", False),
                ("200", '{"status":"ok"}{"status":"bad"}', "0", False),
                ("200", '<html>proxy</html>', "0", False),
                ("301", '{"status":"ok"}', "0", False),
                ("401", '{"status":"ok"}', "0", False),
                ("403", '{"status":"ok"}', "0", False),
                ("503", '{}', "0", False),
                ("000", '', "28", False),
            ):
                with self.subTest(code=code, body=body, exit_code=exit_code):
                    got = self.smoke("probe", URL, env=env | {"FAKE_BODY": body,
                                     "FAKE_CODE": code, "FAKE_EXIT": exit_code})
                    self.assertEqual(got.returncode == 0, success, got)
                    self.assertNotIn(env["HEALTH_ID_TOKEN"], got.stdout + got.stderr)
            self.assertNotEqual(self.smoke("probe", URL, env=env | {"HEALTH_ID_TOKEN": ""}).returncode, 0)
            self.assertNotEqual(self.smoke("probe", "http://example.com", env=env).returncode, 0)

    def test_anonymous_private_target(self):
        with tempfile.TemporaryDirectory() as root:
            fake = Path(root) / "curl"
            fake.write_text('''#!/bin/bash
set -eu
[[ ! -v HEALTH_ID_TOKEN && $1 == --disable && ${!#} == "$EXPECT_URL/health" ]]
for arg in "$@"; do
  [[ $arg != --header* && $arg != --location* && $arg != --user ]]
done
printf '%s' "$FAKE_CODE"
exit "$FAKE_EXIT"
''')
            fake.chmod(0o700)
            env = os.environ | {"PATH": f"{root}:{os.environ['PATH']}",
                                "HEALTH_ID_TOKEN": "synthetic.token.only", "EXPECT_URL": URL}
            for code, exit_code, success in (
                ("401", "0", True), ("403", "0", True), ("200", "0", False),
                ("302", "0", False), ("404", "0", False), ("500", "0", False),
                ("403", "28", False),
            ):
                with self.subTest(code=code, exit_code=exit_code):
                    got = self.smoke("anon", URL, env=env | {"FAKE_CODE": code, "FAKE_EXIT": exit_code})
                    self.assertEqual(got.returncode == 0, success, got)
                    self.assertNotIn(env["HEALTH_ID_TOKEN"], got.stdout + got.stderr)
                    if success:
                        self.assertIn(f"HTTP {code}", got.stdout)
            self.assertNotEqual(self.smoke("anon", "https://example.com", env=env).returncode, 0)

    def test_inventory_excludes_only_known_empty_markers(self):
        from gcs_mount_smoke import digest, payload

        execution = "sim-1"
        folder = f"{execution}/tenant-fictif/"
        script = [sys.executable, str(HERE / "gcs_mount_smoke.py"), "--check-inventory", execution]
        expected = []
        for label in ("task-0", "task-1", "same-upload"):
            data = payload(execution, label)
            expected.append({"name": folder + digest(data), "size": str(len(data))})
        markers = [{"name": f"{execution}/", "size": "0"}, {"name": folder, "size": 0}]
        for name, listing, count in (
            ("three objects only", expected, 0), ("both FUSE markers", markers + expected, 2),
            ("one FUSE marker", expected + markers[:1], 1),
            ("missing object", markers + expected[:2], None),
            ("duplicate listing", expected + expected[:1], None),
            ("wrong byte count", expected[1:] + [expected[0] | {"size": "1"}], None),
            ("bad metadata", expected[1:] + [expected[0] | {"size": False}], None),
            ("temporary", expected + [{"name": expected[0]["name"] + ".tmp-x", "size": "12"}], None),
            ("other hash", expected + [{"name": folder + "0" * 64, "size": "12"}], None),
            ("other directory", expected + [{"name": folder + "unknown/", "size": "0"}], None),
            ("nonempty slash object", expected + [markers[0] | {"size": "1"}], None),
            ("outside prefix", expected + [{"name": "another/", "size": "0"}], None),
            ("nonlist", {"items": expected}, None),
        ):
            with self.subTest(case=name):
                got = subprocess.run(script, input=json.dumps(listing), capture_output=True,
                                     text=True, timeout=10)
                if count is None:
                    self.assertNotEqual(got.returncode, 0, got)
                    self.assertNotIn("inventory_passed", got.stdout)
                else:
                    self.assertEqual(got.returncode, 0, got.stderr)
                    self.assertEqual(json.loads(got.stdout)["directory_markers"], count)
        malformed = subprocess.run(script, input="[", capture_output=True, text=True, timeout=10)
        self.assertNotEqual(malformed.returncode, 0)
        wrong_id = subprocess.run(script[:-1] + ["another/run"], input="[]", capture_output=True,
                                  text=True, timeout=10)
        self.assertNotEqual(wrong_id.returncode, 0)

    def test_gcs_probe_locally_without_cloud(self):
        with tempfile.TemporaryDirectory() as root:
            base = [sys.executable, str(HERE / "gcs_mount_smoke.py"),
                    "--local-root", root, "--local-run", "sim-1", "--local-task"]
            first = subprocess.Popen(base + ["0"], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
            second = subprocess.run(base + ["1"], capture_output=True, text=True, timeout=10)
            first_out, first_err = first.communicate(timeout=10)
            self.assertEqual(first.returncode, 0, first_err)
            self.assertEqual(second.returncode, 0, second.stderr)
            reports = [json.loads(line) for line in (first_out + second.stdout).splitlines()]
            self.assertEqual({(r["task"], r["event"]) for r in reports},
                             {(task, phase) for task in (0, 1) for phase in ("staged", "peer_read", "passed")})
            self.assertEqual(len({r["sha256"] for r in reports if r["event"] == "passed"}), 1)
            paths = list((Path(root) / "sim-1" / "tenant-fictif").iterdir())
            self.assertEqual(len(paths), 3)
            self.assertTrue(all(p.name == hashlib.sha256(p.read_bytes()).hexdigest() for p in paths))

    def test_gcs_rejects_other_jobs_and_times_out_without_peer(self):
        script = [sys.executable, str(HERE / "gcs_mount_smoke.py")]
        got = subprocess.run(script, capture_output=True, text=True,
                             env=os.environ | {"CLOUD_RUN_JOB": "ohada-live"}, timeout=10)
        self.assertNotEqual(got.returncode, 0)
        self.assertIn("dedicated", got.stderr)
        with tempfile.TemporaryDirectory() as root:
            got = subprocess.run(script + ["--local-root", root, "--local-run", "no-peer",
                                           "--local-task", "0"], capture_output=True, text=True, timeout=10)
            self.assertNotEqual(got.returncode, 0)
            self.assertIn("TimeoutError", got.stderr)


if __name__ == "__main__":
    unittest.main()
