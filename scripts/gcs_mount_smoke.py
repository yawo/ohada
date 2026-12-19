#!/usr/bin/env python3
"""Two Cloud Run tasks exercise document publication on an isolated FUSE mount."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import time
import uuid

MOUNT = Path("/mnt/ohada-gcs-smoke")
TIMEOUT = 90  # Cloud Run's default metadata cache TTL can be 60 seconds.


def digest(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def report(event: str, **fields: object) -> None:
    print(json.dumps({"event": event, **fields}, sort_keys=True), flush=True)


def wait_for(path: Path, expected: str, timeout: float) -> float:
    start = time.monotonic()
    while True:
        try:
            actual = digest(path.read_bytes())
        except FileNotFoundError:
            if time.monotonic() - start >= timeout:
                raise TimeoutError(f"object not visible after {timeout}s: {path}")
            time.sleep(0.25)
        else:
            if actual != expected:
                raise ValueError(f"checksum mismatch: {path}; sha256={actual}")
            return round(time.monotonic() - start, 3)


def stage(folder: Path, data: bytes) -> tuple[Path, Path]:
    canonical = folder / digest(data)
    temp = canonical.with_suffix(f".tmp-{uuid.uuid4().hex}")
    temp.write_bytes(data)
    return temp, canonical


def payload(execution: str, owner: str) -> bytes:
    unit = f"ohada synthetic storage smoke: {execution} {owner}\n".encode()
    return unit * 1024


def run(root: Path, execution: str, index: int, timeout: float) -> None:
    other = 1 - index
    folder = root / execution / "tenant-fictif"
    folder.mkdir(parents=True, exist_ok=True)
    common = payload(execution, "same-upload")
    temp, canonical = stage(folder, common)
    own = payload(execution, f"task-{index}")
    own_temp, own_canonical = stage(folder, own)
    own_temp.rename(own_canonical)
    report("staged", task=index, execution=execution, own_sha256=own_canonical.name)

    # Each task stages the same payload before waiting for the other task.
    # Use the other task's published unique object as the barrier and checksum it.
    peer_sha = digest(payload(execution, f"task-{other}"))
    elapsed = wait_for(folder / peer_sha, peer_sha, timeout)
    report("peer_read", task=index, execution=execution, sha256=peer_sha, elapsed_s=elapsed)
    try:
        temp.rename(canonical)  # File publication used by api-server; never os.replace or flock.
    except OSError:
        # Same failure behavior as the upload path: remove only our own temp and fail.
        temp.unlink(missing_ok=True)
        raise
    elapsed = wait_for(canonical, canonical.name, timeout)
    report("passed", task=index, execution=execution, sha256=canonical.name, elapsed_s=elapsed)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--local-root", type=Path, help="explicit local simulation, not cloud proof")
    parser.add_argument("--local-run", help="same unique ID for both local processes")
    parser.add_argument("--local-task", type=int, choices=(0, 1))
    args = parser.parse_args()
    if args.local_root is None:
        job = os.environ.get("CLOUD_RUN_JOB", "")
        execution = os.environ.get("CLOUD_RUN_EXECUTION", "")
        index = int(os.environ.get("CLOUD_RUN_TASK_INDEX", "-1"))
        if (args.local_run is not None or args.local_task is not None
                or not job.startswith("ohada-gcs-smoke-") or not execution.startswith(job + "-")
                or index not in (0, 1) or os.environ.get("CLOUD_RUN_TASK_COUNT") != "2"
                or os.environ.get("CLOUD_RUN_TASK_ATTEMPT") != "0" or not MOUNT.is_mount()):
            parser.error("requires the dedicated ohada-gcs-smoke-* job, mounted GCS, 2 tasks, no retries")
        root, timeout = MOUNT, TIMEOUT
    else:
        if os.environ.get("CLOUD_RUN_JOB") or args.local_task is None or not args.local_run:
            parser.error("local simulation requires --local-root, --local-run and --local-task")
        root, execution, index, timeout = args.local_root, args.local_run, args.local_task, 3
    if not re.fullmatch(r"[a-z0-9][a-z0-9-]{0,127}", execution):
        parser.error("invalid execution ID")
    run(root, execution, index, timeout)


if __name__ == "__main__":
    main()
