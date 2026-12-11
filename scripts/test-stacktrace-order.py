#!/usr/bin/env python3
"""Check native crash report order, depth, and closed stderr behavior.

Run after rebuilding the runtime and compiler. The Erlang regressions supply
real callback failures and nested calls at the native process boundary.
"""
import argparse
import os
from pathlib import Path
import re
import subprocess
import tempfile


def crash_frames(compiler, work, module):
    """Build and run Module:crash/0; return the module's frames from stderr."""
    source = Path(__file__).resolve().parents[1] / "tests" / f"{module}.erl"
    binary = work / (f"{module}.exe" if os.name == "nt" else module)
    subprocess.run(
        [compiler, "build", source, "-e", f"{module}:crash", "-o", binary],
        cwd=work, check=True, timeout=120,
    )
    result = subprocess.run(
        [binary], cwd=work, capture_output=True, text=True, timeout=30,
    )
    print(result.stderr, end="")
    assert result.returncode == 1, result
    assert "error:boom" in result.stderr, result.stderr
    assert "Stacktrace (most recent call first):" in result.stderr, result.stderr
    pattern = rf"^  {module}:([^/]+)/\d+"
    return re.findall(pattern, result.stderr, re.MULTILINE)


def closed_stderr(compiler, work):
    source = Path(__file__).resolve().parents[1] / "tests" / "gen_server_report_budget.erl"
    binary = work / "closed-stderr"
    subprocess.run(
        [compiler, "build", source, "-e", "gen_server_report_budget:broken_sink", "-o", binary],
        cwd=work, check=True, timeout=120,
    )
    reader, writer = os.pipe()
    os.close(reader)
    try:
        result = subprocess.run(
            [binary], cwd=work, stdout=subprocess.PIPE, stderr=writer,
            restore_signals=True, text=True, timeout=30,
        )
    finally:
        os.close(writer)
    assert result.returncode == 0, result
    assert result.stdout == "gen_server_broken_sink_ok\n", result.stdout
    print("closed stderr preserved the original server exit reason")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--nera", type=Path, default=Path("target/release/nera"))
    parser.add_argument("--temp-parent", type=Path)
    args = parser.parse_args()
    compiler = args.nera.resolve()
    with tempfile.TemporaryDirectory(prefix="nera stacktrace order ", dir=args.temp_parent) as temporary:
        work = Path(temporary)
        frames = crash_frames(compiler, work, "stacktrace_order")
        assert frames == ["inner", "middle", "outer", "crash"], frames
        print("uncaught stacktrace order ok")
        # The report prints the captured trace: the eight innermost of the
        # thirteen calls in tests/stacktrace_depth.erl, as BEAM keeps them.
        frames = crash_frames(compiler, work, "stacktrace_depth")
        assert frames == [f"l{n}" for n in range(12, 4, -1)], frames
        print("uncaught stacktrace depth ok")
        if os.name == "posix":
            closed_stderr(compiler, work)


if __name__ == "__main__":
    main()
