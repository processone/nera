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

        # Reuse the passive line fixture's waiting-reader and local-close assertions.
        output = run(compiler, cwd, ROOT / "tests/tcp_recv_line.erl", "tcp_recv_line:test")
        if "local_close: {error,closed}" not in output or output[-1:] != ["tcp_recv_line_ok"]:
            raise SystemExit("passive line reader did not report closed and complete")


if __name__ == "__main__":
    main()
