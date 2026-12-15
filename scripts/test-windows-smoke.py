#!/usr/bin/env python3
"""Compile, link and execute Stage 1 fixtures with a native compiler."""

import argparse
import os
from pathlib import Path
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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    compiler = parser.parse_args().compiler.resolve(strict=True)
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
