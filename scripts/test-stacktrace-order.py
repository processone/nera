#!/usr/bin/env python3
"""Check native crash reports, entry exit status, and broken-pipe behavior.

Run after rebuilding the runtime and compiler. The Erlang regressions supply
real callback failures and nested calls at the native process boundary.
"""
import argparse
import os
from pathlib import Path
import re
import select
import subprocess
import sys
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


def run_exit_entry(compiler, work, entry):
    source = Path(__file__).resolve().parents[1] / "tests" / "entry_process_exit.erl"
    binary = work / (f"{entry}.exe" if os.name == "nt" else entry)
    subprocess.run(
        [compiler, "build", source, "-e", f"entry_process_exit:{entry}", "-o", binary],
        cwd=work, check=True, timeout=120,
    )
    result = subprocess.run(
        [binary], cwd=work, capture_output=True, text=True, timeout=30,
    )
    print(f"{entry}: status={result.returncode}, stdout={result.stdout!r}, stderr={result.stderr!r}")
    return result


def entry_process_exit(compiler, work):
    normal = run_exit_entry(compiler, work, "normal_exit")
    assert (normal.returncode, normal.stdout, normal.stderr) == (0, "", ""), normal
    for entry, reason in [("crash", "{boom,here}"), ("atom_exit", "boom")]:
        crash = run_exit_entry(compiler, work, entry)
        assert crash.returncode > 0, crash
        assert crash.stdout == "", crash
        assert re.search(rf"^Error in process <0\.\d+\.0>: exit:{re.escape(reason)}$",
                         crash.stderr, re.MULTILINE), crash


def build_budget_entry(compiler, work, entry):
    source = Path(__file__).resolve().parents[1] / "tests" / "gen_server_report_budget.erl"
    binary = work / entry
    subprocess.run(
        [compiler, "build", source, "-e", f"gen_server_report_budget:{entry}", "-o", binary],
        cwd=work, check=True, timeout=120,
    )
    return binary


def closed_stderr(compiler, work):
    binary = build_budget_entry(compiler, work, "broken_sink")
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


def macos_closed_stdout(compiler, work):
    binary = build_budget_entry(compiler, work, "broken_stdout")
    reader, writer = os.pipe()
    os.close(reader)
    try:
        result = subprocess.run(
            [binary], cwd=work, stdout=writer, stderr=subprocess.PIPE,
            restore_signals=True, text=True, timeout=30,
        )
    finally:
        os.close(writer)
    assert result.returncode == 0, result
    assert "gen_server_broken_stdout_reported" in result.stderr, result.stderr
    print("closed stdout raised an I/O error instead of terminating the macOS program")


def macos_shared_stderr(compiler, work):
    binary = build_budget_entry(compiler, work, "shared_broken_sink")
    reader, writer = os.pipe()
    children = []
    try:
        for _ in range(2):
            children.append(subprocess.Popen(
                [binary], cwd=work, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                stderr=writer, restore_signals=True,
            ))
        for child in children:
            assert select.select([child.stdout], [], [], 30)[0], "writer did not reach the barrier"
            assert child.stdout.readline() == b"gen_server_shared_sink_ready\n"
        assert all(child.poll() is None for child in children)
        os.close(reader)
        reader = None
        # Open both gates before waiting for either writer to finish.
        for child in children:
            gate, child.stdin = child.stdin, None
            with gate:
                gate.write(b"go")
        for child in children:
            stdout, _ = child.communicate(timeout=30)
            assert child.returncode == 0, child.returncode
            assert stdout == b"gen_server_broken_sink_ok\n", stdout
    finally:
        if reader is not None:
            os.close(reader)
        os.close(writer)
        for child in children:
            if child.poll() is None:
                child.kill()
            child.wait()
            if child.stdin is not None:
                child.stdin.close()
            child.stdout.close()
    print("both macOS programs sharing stderr observed their original server exit reasons")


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
        entry_process_exit(compiler, work)
        if os.name == "posix":
            closed_stderr(compiler, work)
        if sys.platform == "darwin":
            macos_closed_stdout(compiler, work)
            macos_shared_stderr(compiler, work)


if __name__ == "__main__":
    main()
