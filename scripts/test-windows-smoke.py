#!/usr/bin/env python3
"""Compile, link and execute Stage 1 fixtures with a native compiler."""

import argparse
import os
from pathlib import Path
import shutil
import stat
import subprocess
import tempfile


ROOT = Path(__file__).resolve().parents[1]


def run(compiler, cwd, source, entry):
    program = cwd / (source.stem + (".exe" if os.name == "nt" else ""))
    subprocess.run(
        [str(compiler), "build", str(source), "--entry", entry, "-o", str(program)],
        cwd=cwd,
        check=True,
        timeout=120,
    )
    result = subprocess.run(
        [str(program)], cwd=cwd, stdout=subprocess.PIPE, text=True, timeout=30
    )
    print(result.stdout, end="", flush=True)
    result.check_returncode()
    return result.stdout.splitlines()


def run_path_dependency(compiler, cwd):
    fixture = ROOT / "tests/integration/windows/path-dependency"
    shutil.copytree(fixture, cwd, dirs_exist_ok=True)
    project = cwd / "app"
    subprocess.run([str(compiler), "deps", "get"], cwd=project, check=True, timeout=30)
    link = project / ".nera/deps/path_dep_lib"
    if os.name == "nt" and link.lstat().st_reparse_tag != stat.IO_REPARSE_TAG_MOUNT_POINT:
        raise SystemExit("local path dependency must use a junction, not a privileged symlink")

    program = project / ("path_dep_app.exe" if os.name == "nt" else "path_dep_app")
    subprocess.run(
        [str(compiler), "build", "-o", str(program)], cwd=project, check=True, timeout=120
    )
    output = subprocess.check_output([str(program)], cwd=project, text=True, timeout=30)
    print(output, end="", flush=True)
    if output != "loaded from the local library\n":
        raise SystemExit(f"path dependency: unexpected app output {output!r}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--path-dependency-only", action="store_true")
    args = parser.parse_args()
    compiler = args.compiler.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="nera path dependency ") as work:
        run_path_dependency(compiler, Path(work))
    if args.path_dependency_only:
        return

    with tempfile.TemporaryDirectory(prefix="nera native smoke ") as work:
        cwd = Path(work)
        output = run(
            compiler, cwd, ROOT / "tests/integration/windows/windows_smoke.erl",
            "windows_smoke:start",
        )
        expected = [
            "Hello from nera!",
            "process message received",
            "receive timeout fired",
            "file round trip: ready",
            "tcp echo: STATUS",
        ]
        if output != expected:
            raise SystemExit(f"native smoke: expected {expected!r}, got {output!r}")

        for name in (ROOT / "scripts/windows-tcp-fixtures.txt").read_text().splitlines():
            source = ROOT / "tests" / f"{name}.erl"
            marker = next((line.removeprefix("%% EXPECT:").strip()
                           for line in source.read_text(encoding="utf-8").splitlines()
                           if line.startswith("%% EXPECT:")), None)
            if not marker:
                raise SystemExit(f"native smoke: {name} has no EXPECT completion marker")
            output = run(compiler, cwd, source, f"{name}:test")
            if output[-1:] != [marker]:
                raise SystemExit(f"native smoke: {name} did not reach {marker!r}")
            if name == "tcp_recv_line" and "local_close: {error,closed}" not in output:
                raise SystemExit("passive line reader did not report closed")
            print(f"PASS {name}", flush=True)


if __name__ == "__main__":
    main()
