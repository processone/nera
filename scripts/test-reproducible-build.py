#!/usr/bin/env python3
"""Two fresh scripts/dist.sh builds of one commit in different folders must
produce byte-identical bin/nera and lib/libnera_runtime.a.

Usage: python3 scripts/test-reproducible-build.py [--keep]
Runs two full release builds (tens of minutes cold). Not for Windows.
"""
import argparse
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parent.parent
ARTIFACTS = ("bin/nera", "lib/libnera_runtime.a")


def build(name, work):
    folder = work / name
    folder.mkdir()
    tracked = subprocess.check_output(["git", "-C", ROOT, "ls-files", "-z"]).split(b"\0")
    for raw in filter(None, tracked):
        rel = Path(os.fsdecode(raw))
        if not (ROOT / rel).exists():
            continue
        (folder / rel).parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(ROOT / rel, folder / rel, follow_symlinks=False)
    # dist.sh derives SOURCE_DATE_EPOCH from git, so give the copy the same commit time.
    epoch = subprocess.check_output(["git", "-C", ROOT, "log", "-1", "--format=%ct"], text=True).strip()
    env = dict(os.environ, RUSTC_WRAPPER="", SOURCE_DATE_EPOCH=epoch)
    env.pop("CARGO_TARGET_DIR", None)
    env.pop("CARGO_ENCODED_RUSTFLAGS", None)
    subprocess.run(["bash", "scripts/dist.sh", "--version", "0.0.0-repro"], cwd=folder, env=env, check=True)
    dist = next(p for p in (folder / "dist").iterdir() if p.is_dir())
    return {a: hashlib.sha256((dist / a).read_bytes()).hexdigest() for a in ARTIFACTS}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--keep", action="store_true", help="keep the build folders")
    args = parser.parse_args()
    if os.name == "nt":
        sys.exit("reproducible builds are not checked on Windows")
    work = Path(tempfile.mkdtemp(prefix="nera repro "))
    try:
        first = build("first build", work)
        second = build("second", work)
    finally:
        if not args.keep:
            shutil.rmtree(work, ignore_errors=True)
    for artifact in ARTIFACTS:
        print(f"{artifact}: {first[artifact]} {second[artifact]}")
    bad = [a for a in ARTIFACTS if first[a] != second[a]]
    assert not bad, f"not reproducible: {bad}"
    print("reproducible: byte-identical")


if __name__ == "__main__":
    main()
