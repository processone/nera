#!/usr/bin/env python3
"""Measure how late a native timer fires.

The fixtures wait on `receive after N` or on an `erlang:start_timer/3`
message; the runtime's timer thread fires both. Each fixture reads
`erlang:monotonic_time(microsecond)` just before it starts waiting and again
once the timer has fired, and prints the first reading on a marker line and the
second on its final line. The lateness is the difference minus the requested
wait, so it does not depend on when this probe's reader is scheduled. Startup,
compilation and exit are excluded.

As a cross-check, the probe also timestamps every stdout chunk as it arrives
and records the delay from the marker line to the final line. When both lines
arrive in one read, the pipe shows no delay at all: that sample is counted in
same_read_samples and has no pipe wait, rather than a zero-length one.

On macOS every case also runs at utility and background priority (through
taskpolicy), where the kernel may postpone ordinary timed waits by up to
75 ms and 100 ms (timer coalescing).

Run on runtime changes after building runtime then compiler in release mode.
This is an opt-in performance probe, not a maximum-latency guarantee: each
case's median in-program lateness must be within --budget-ms and no sample may
resume more than --early-ms before N; p95, maximum, the pipe cross-check and
every sample are recorded. On a busy machine, macOS may hold a
background-priority thread for tens of milliseconds, which shows in the tail
rather than the median.
Every sample must produce complete expected output and exit normally.
"""
import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import re
import statistics
import subprocess
import tempfile
import threading
import time

NOW = "erlang:monotonic_time(microsecond)"
MARKER = re.compile(r"waiting -?\d+\n")

# name: (start/0 body, final line's label, total requested wait in ms)
FIXTURES = {
    "main_after": (
        f'T1 = {NOW}, io:format("waiting ~p~n", [T1]), receive after 37 -> ok end, '
        f'T2 = {NOW}, io:format("timer done ~p~n", [T2])',
        "timer done", 37),
    "child_after": (
        f'spawn(fun() -> T1 = {NOW}, io:format("waiting ~p~n", [T1]), '
        f'receive after 37 -> T2 = {NOW}, io:format("child done ~p~n", [T2]) end end), ok',
        "child done", 37),
    # Back-to-back waits: each one registers a new timer right after the
    # previous one fired, while the timer thread is computing its next sleep.
    "loop_after": (
        f'T1 = {NOW}, io:format("waiting ~p~n", [T1]), '
        'lists:foreach(fun(_) -> receive after 10 -> ok end end, lists:seq(1, 5)), '
        f'T2 = {NOW}, io:format("loop done ~p~n", [T2])',
        "loop done", 50),
    # A start_timer/send_after message, delivered by the same timer thread.
    "start_timer": (
        f'T1 = {NOW}, io:format("waiting ~p~n", [T1]), Ref = erlang:start_timer(37, self(), fired), '
        f'receive {{timeout, Ref, fired}} -> T2 = {NOW}, io:format("message done ~p~n", [T2]) end',
        "message done", 37),
}


# name: command prefix that starts the program at that priority
PRIORITIES = {"normal": []}
if platform.system() == "Darwin":
    PRIORITIES["utility"] = ["taskpolicy", "-c", "utility"]
    PRIORITIES["background"] = ["taskpolicy", "-b"]


def measure(binary, prefix, env, final):
    """Run once; return the in-program wait and the pipe timings in ms."""
    expected = re.compile(rf"waiting (-?\d+)\n{re.escape(final)} (-?\d+)\n")
    with tempfile.TemporaryFile() as err:
        start = time.perf_counter_ns()
        process = subprocess.Popen(prefix + [str(binary)], cwd=binary.parent, env=env,
                                   stdout=subprocess.PIPE, stderr=err)
        killed = threading.Event()

        def kill():
            killed.set()
            process.kill()

        watchdog = threading.Timer(5, kill)
        watchdog.start()
        output = b""
        marker_at = None
        done_at = None
        reads = 0
        try:
            while True:
                data = os.read(process.stdout.fileno(), 65536)
                observed = time.perf_counter_ns()
                if not data:
                    break
                reads += 1
                output += data
                text = output.decode(errors="replace")
                if marker_at is None and MARKER.match(text):
                    marker_at = observed
                if done_at is None and expected.fullmatch(text):
                    done_at = observed
            code = process.wait()
        finally:
            watchdog.cancel()
            watchdog.join()
            process.stdout.close()
        err.seek(0)
        stderr = err.read().decode(errors="replace")
        stdout = output.decode(errors="replace")
        readings = expected.fullmatch(stdout)
        if killed.is_set() or code != 0 or not readings:
            raise RuntimeError((binary.name, code, killed.is_set(), stdout, stderr))
        same_read = marker_at == done_at
        return dict(program_wait_ms=(int(readings[2]) - int(readings[1])) / 1000,
                    pipe_wait_ms=None if same_read else (done_at - marker_at) / 1e6,
                    same_read=same_read, reads=reads,
                    marker_ms=(marker_at - start) / 1e6,
                    output_ms=(done_at - start) / 1e6)


def percentile(values, fraction):
    ordered = sorted(values)
    return ordered[math.ceil(fraction * len(ordered)) - 1]


def lateness(values, prefix=""):
    if not values:
        return {f"{prefix}{key}_late_ms": None for key in ("median", "p95", "max", "min")}
    return {f"{prefix}median_late_ms": statistics.median(values),
            f"{prefix}p95_late_ms": percentile(values, .95),
            f"{prefix}max_late_ms": max(values), f"{prefix}min_late_ms": min(values)}


def revision(root):
    head = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip()
    changed = subprocess.check_output(["git", "status", "--porcelain"], cwd=root, text=True)
    return dict(revision=head, uncommitted=changed.splitlines())


def main():
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--nera", type=Path, default=Path("target/release/nera"))
    parser.add_argument("--runs", type=int, default=30)
    parser.add_argument("--budget-ms", type=float, default=5)
    parser.add_argument("--early-ms", type=float, default=2)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--temp-parent", type=Path)
    args = parser.parse_args()
    if args.runs < 30:
        parser.error("at least 30 runs are required")
    root = Path(__file__).resolve().parent.parent
    compiler = args.nera.resolve()
    env = dict(os.environ)
    env.pop("NERA_SCHED_STATS", None)
    env.pop("NERA_SCHEDULERS", None)
    results = dict(platform=platform.platform(), runs=args.runs, **revision(root),
                   compiler_sha256=hashlib.sha256(compiler.read_bytes()).hexdigest(),
                   budget_ms=args.budget_ms, early_ms=args.early_ms,
                   load_average=os.getloadavg() if hasattr(os, "getloadavg") else None,
                   cases=[])
    failed = False
    with tempfile.TemporaryDirectory(prefix="nera timer ", dir=args.temp_parent) as directory:
        work = Path(directory)
        for name, (body, final, wait_ms) in FIXTURES.items():
            source = work / f"{name}.erl"
            source.write_text(f'-module({name}).\n-export([start/0]).\nstart() -> {body}.\n')
            binary = work / (name + (".exe" if os.name == "nt" else ""))
            subprocess.run([compiler, "build", source, "-e", f"{name}:start", "-o", binary],
                           cwd=work, env=env, check=True, timeout=120)
            for priority, prefix in PRIORITIES.items():
                for schedulers in ["default", "1"]:
                    run_env = dict(env)
                    if schedulers != "default":
                        run_env["NERA_SCHEDULERS"] = schedulers
                    rows = [measure(binary, prefix, run_env, final) for _ in range(args.runs)]
                    late = [row["program_wait_ms"] - wait_ms for row in rows]
                    pipe_late = [row["pipe_wait_ms"] - wait_ms for row in rows
                                 if row["pipe_wait_ms"] is not None]
                    summary = dict(name=name, priority=priority, schedulers=schedulers,
                                   requested_ms=wait_ms, **lateness(late),
                                   **lateness(pipe_late, "pipe_"),
                                   same_read_samples=sum(row["same_read"] for row in rows),
                                   median_output_ms=statistics.median(r["output_ms"] for r in rows))
                    summary["passed"] = (summary["median_late_ms"] <= args.budget_ms
                                         and summary["min_late_ms"] >= -args.early_ms)
                    failed |= not summary["passed"]
                    results["cases"].append(dict(**summary, samples=rows))
                    print(json.dumps(summary), flush=True)
    args.out.write_text(json.dumps(results, indent=2) + "\n")
    if failed:
        raise SystemExit("FAIL: native timer lateness exceeds budget")


if __name__ == "__main__":
    main()
