#!/usr/bin/env python3
"""Two Cloud Run tasks exercise document publication on an isolated FUSE mount."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import sys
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


def valid_execution(execution: str) -> bool:
    return re.fullmatch(r"[a-z0-9][a-z0-9-]{0,127}", execution) is not None


def check_inventory(execution: str, objects: object) -> None:
    """Check live raw Storage metadata, not a filesystem or cached FUSE listing."""
    if not valid_execution(execution):
        raise ValueError("invalid execution ID")
    prefix = f"{execution}/tenant-fictif/"
    blobs = [payload(execution, owner) for owner in ("task-0", "task-1", "same-upload")]
    expected = {prefix + digest(blob): len(blob) for blob in blobs}
    markers = {f"{execution}/", prefix}
    if not isinstance(objects, list):
        raise ValueError("Storage inventory must be a JSON array")
    seen = set()
    for item in objects:
        if not isinstance(item, dict) or not isinstance(item.get("name"), str):
            raise ValueError("Object name missing from Storage metadata")
        name = item["name"]
        size = item.get("size")
        # Cloud Storage JSON uses a decimal string for the byte count. Accept
        # an integer too, but not booleans, floats, absent or negative values.
        if isinstance(size, str) and re.fullmatch(r"[0-9]{1,20}", size):
            size = int(size)
        if type(size) is not int or size < 0:
            raise ValueError("Invalid object size in Storage metadata")
        if name in seen:
            raise ValueError(f"Duplicate inventory entry: {name!r}")
        seen.add(name)
        if name in markers and size == 0:
            continue
        if name not in expected or size != expected[name]:
            raise ValueError(f"Unexpected object or size: {name!r}")
    if expected.keys() - seen:
        raise ValueError("Missing expected probe objects")
    report("inventory_passed", execution=execution, data_objects=len(expected),
           directory_markers=len(seen & markers))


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
    parser.add_argument("--check-inventory", metavar="EXECUTION",
                        help="check raw Storage object metadata (JSON array on stdin)")
    args = parser.parse_args()
    if args.check_inventory is not None:
        if any(arg is not None for arg in (args.local_root, args.local_run, args.local_task)):
            parser.error("inventory check cannot be combined with local task flags")
        try:
            check_inventory(args.check_inventory, json.load(sys.stdin))
        except ValueError as exc:
            parser.error(str(exc))
        return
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
    if not valid_execution(execution):
        parser.error("invalid execution ID")
    run(root, execution, index, timeout)


if __name__ == "__main__":
    main()
