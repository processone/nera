#!/usr/bin/env python3
"""Gate 3 measurements of the echo example on BEAM and Nera under ordinary load and bursts; see echo_gate.md.

    check_echo_perf.py run --native ARTIFACT --source SOURCE --expect-native-sha256 SHA --out DIR
    check_echo_perf.py run --nera COMPILER --out DIR --rehearsal
    check_echo_perf.py check --out DIR

Each run starts one engine's service fresh and drives it through a warm-up, an idle window, ordinary load
with a connection burst and a settle window, closed-loop throughput and a bulk stream. Runs alternate
engines inside one private network namespace with only loopback. The check command judges the
service-fit budgets against the recorded medians.
"""

import argparse
import asyncio
import contextlib
import gzip
import json
import math
import os
from pathlib import Path
import platform
import random
import resource
import shutil
import signal
import socket
import statistics
import struct
import subprocess
import sys
import tempfile
import threading
import time

from check_echo_fuzz import (ADDRESS, ENGINES, EXPECTED_OTP, SOURCE, build_variant, check_otp, clean_env,
                             engine_command, erl_command, raise_nofile)
from check_echo_gate import READY, digest, emit, exchange, require
from check_echo_soak import proc_status

# Ordinary load: persistent connections that each echo on a fixed schedule, plus short-lived connections.
CONNECTIONS = 64
ORDINARY_RATE = 2000
ORDINARY_SIZES = (64, 512, 1024, 4096)
CHURN_RATE = 100
CHURN_SIZE = 1024
# The Gate 2 soak's burst, during ordinary load: 1,000 connections opened over 10 s, each echoing 64 KiB in
# 4 KiB writes, held 30 s, then half-closed.
BURST_CONNECTIONS = 1000
BURST_OPEN_SECONDS = 10
BURST_BYTES = 64 * 1024
BURST_WRITE = 4096
BURST_HOLD_SECONDS = 30
# The settle window starts this long after the burst starts: the burst's 40 s and 10 s for its closes.
BURST_WINDOW_SECONDS = 50
WARMUP_SECONDS = 3
IDLE_SECONDS = 5
THROUGHPUT_SIZE = 1024
# Closed-loop echoes in the first second are ramp-up, not throughput.
RAMP_SECONDS = 1
# The bulk stream of benchmarks/bench_tcp_throughput.erl: 10,000 chunks of 10 KiB on one connection.
BULK_CHUNKS = 10000
BULK_CHUNK = 10240
HANG_SECONDS = 10
ERRORS_KEPT = 10
USUAL_LINES = (b"Client connected\n", b"Client disconnected\n")
SAMPLE_SECONDS = 0.25
CLIENT_WORKERS = 4
# Client workers are separate Python processes; they start before the phase clock so their imports cost nothing.
WORKER_START_SECONDS = 1.5
PHASE_SLACK_SECONDS = 60
# A client worker busy for this share of one core may be what limits closed-loop throughput.
CLIENT_BOUND = 0.9
HEADLINE = (
    ("ordinary", "echoes_per_s"), ("ordinary", "p50_ms"), ("ordinary", "p99_ms"),
    ("ordinary", "connection_p99_ms"), ("ordinary", "cpu_cores"), ("ordinary", "rss_steady_mib"),
    ("burst", "p50_ms"), ("burst", "p99_ms"), ("burst", "ordinary_p99_ms"), ("burst", "cpu_cores"),
    ("burst", "rss_peak_mib"),
    ("settle", "p99_ms"), ("settle", "cpu_cores"), ("settle", "rss_steady_mib"),
    ("idle", "cpu_cores"), ("idle", "rss_steady_mib"),
    ("throughput", "echoes_per_s"), ("throughput", "p50_ms"), ("throughput", "p99_ms"),
    ("throughput", "cpu_ms_per_1k"),
    ("bulk", "mib_per_s"),
    ("process", "peak_rss_mib"),
)


# ---------------------------------------------------------------- readings of the service process

def proc_cpu_seconds(stat, ticks):
    """User plus system CPU seconds from a /proc/<pid>/stat line: fields 14 and 15, in clock ticks."""
    fields = stat.rsplit(")", 1)[1].split()
    return (int(fields[11]) + int(fields[12])) / ticks


def parse_ps(output):
    """macOS `ps -o rss=,time=` output: resident KiB, and CPU time as minutes:seconds, minutes past 59 included."""
    rss, cpu = output.split()
    minutes, seconds = cpu.split(":")
    return {"rss_kb": int(rss), "cpu_s": int(minutes) * 60 + float(seconds)}


def process_reading(pid):
    """Resident memory in KiB and CPU seconds used so far by one process."""
    if sys.platform == "linux":
        return {"rss_kb": proc_status(pid)["rss_kb"],
                "cpu_s": proc_cpu_seconds(Path(f"/proc/{pid}/stat").read_text(), os.sysconf("SC_CLK_TCK"))}
    return parse_ps(subprocess.check_output(["ps", "-o", "rss=,time=", "-p", str(pid)], text=True))


def reap(proc):
    """Kill a child process and reap it; return its exit status, resource usage and peak resident KiB.

    On Linux the peak is the kernel's high-water mark, read before the kill, or None if the child had already
    exited. The peak `os.wait4` reports there also counts the harness's own memory: the child starts as a
    copy of the harness, and exec keeps that copy's peak. On macOS `os.wait4` reports the child's own peak,
    in bytes.
    """
    peak_kb = None
    if sys.platform == "linux":
        with contextlib.suppress(OSError, KeyError):
            peak_kb = proc_status(proc.pid)["peak_rss_kb"]
    with contextlib.suppress(ProcessLookupError):
        proc.kill()
    _, status, usage = os.wait4(proc.pid, 0)
    proc.returncode = os.waitstatus_to_exitcode(status)
    if sys.platform != "linux":
        peak_kb = usage.ru_maxrss // 1024
    return proc.returncode, usage, peak_kb


class Sampler(threading.Thread):
    def __init__(self, pid):
        super().__init__(daemon=True)
        self.pid = pid
        self.samples = []
        self.stopped = threading.Event()

    def run(self):
        while not self.stopped.is_set():
            with contextlib.suppress(OSError, subprocess.CalledProcessError, ValueError):
                self.samples.append({"t": time.monotonic(), **process_reading(self.pid)})
            self.stopped.wait(SAMPLE_SECONDS)

    def stop(self):
        self.stopped.set()
        self.join(timeout=5)


# ---------------------------------------------------------------- statistics

def nearest_rank(ordered, fraction):
    return ordered[math.ceil(len(ordered) * fraction) - 1]


def latency_stats(latencies_us, prefix=""):
    """Nearest-rank p50 and p99 and the maximum, in milliseconds."""
    if not latencies_us:
        return {f"{prefix}count": 0}
    ordered = sorted(latencies_us)
    return {f"{prefix}count": len(ordered), f"{prefix}p50_ms": nearest_rank(ordered, 0.50) / 1000,
            f"{prefix}p99_ms": nearest_rank(ordered, 0.99) / 1000, f"{prefix}max_ms": ordered[-1] / 1000}


def rows_in(rows, start, end):
    """Rows of [start second, latency µs, bytes] whose exchange started in [start, end)."""
    return [row for row in rows if start <= row[0] < end]


def echo_window(rows, start, end):
    """Echo rate, echoed MiB per second and latency of the exchanges that started in [start, end)."""
    inside = rows_in(rows, start, end)
    seconds = end - start
    return {"echoes_per_s": round(len(inside) / seconds, 1),
            "mib_per_s": round(sum(row[2] for row in inside) / seconds / 2 ** 20, 3),
            **latency_stats([row[1] for row in inside])}


def window_readings(samples, start, end):
    """The service's CPU cores, steady RSS (median of the window's second half) and peak RSS over [start, end].

    CPU is the change between the first and last samples inside the window, over the time between them.
    """
    inside = [sample for sample in samples if start <= sample["t"] <= end]
    if len(inside) < 2 or inside[-1]["t"] == inside[0]["t"]:
        return {}
    first, last = inside[0], inside[-1]
    late = [sample["rss_kb"] for sample in inside if sample["t"] >= (start + end) / 2]
    return {"cpu_cores": round((last["cpu_s"] - first["cpu_s"]) / (last["t"] - first["t"]), 3),
            "rss_steady_mib": round(statistics.median(late) / 1024, 1),
            "rss_peak_mib": round(max(sample["rss_kb"] for sample in inside) / 1024, 1)}


def relative(samples, t0):
    return [{**sample, "t": sample["t"] - t0} for sample in samples]


def load_windows(latencies, samples, seconds):
    """The ordinary, burst and settle windows of one load phase; times are seconds from its start."""
    ordinary, churn, burst, closes = (latencies.get(kind, []) for kind in ("ordinary", "churn", "burst", "burst_close"))
    settle_start = seconds + BURST_WINDOW_SECONDS
    end = settle_start + seconds
    result = {"ordinary": {"offered_per_s": ORDINARY_RATE, **echo_window(ordinary, 0, seconds),
                           **latency_stats([row[1] for row in rows_in(churn, 0, seconds)], "connection_"),
                           **window_readings(samples, 0, seconds)}}
    burst_end = max((row[0] + row[1] / 1e6 for row in closes), default=None)
    if burst_end is None:
        result["burst"] = {"connections": 0}
    else:
        echo_end = max(row[0] + row[1] / 1e6 for row in burst)
        result["burst"] = {"connections": len(closes), "seconds": round(burst_end - seconds, 3),
                           "echo_seconds": round(echo_end - seconds, 3),
                           "mib_per_s": round(sum(row[2] for row in burst) / (echo_end - seconds) / 2 ** 20, 3),
                           **latency_stats([row[1] for row in burst]),
                           **latency_stats([row[1] for row in rows_in(ordinary, seconds, burst_end)], "ordinary_"),
                           **window_readings(samples, seconds, burst_end)}
    result["settle"] = {**echo_window(ordinary, settle_start, end), **window_readings(samples, settle_start, end)}
    return result


def throughput_window(latencies, samples, seconds, client_cores):
    result = {**echo_window(latencies.get("closed", []), RAMP_SECONDS, seconds),
              **window_readings(samples, RAMP_SECONDS, seconds),
              "client_cpu_cores": round(max(client_cores), 3), "client_bound": max(client_cores) >= CLIENT_BOUND}
    if result.get("cpu_cores") is not None and result["echoes_per_s"]:
        result["cpu_ms_per_1k"] = round(result["cpu_cores"] * 1e6 / result["echoes_per_s"], 3)
    return result


def bulk_window(latencies, samples):
    rows = latencies.get("bulk", [])
    if not rows:
        return {}
    start, latency_us, size = rows[0]
    seconds = latency_us / 1e6
    return {"mib": round(size / 2 ** 20, 1), "seconds": round(seconds, 3),
            "mib_per_s": round(size / seconds / 2 ** 20, 1), **window_readings(samples, start, start + seconds)}


def flatten(record):
    return {f"{section}.{name}": record[section][name] for section, name in HEADLINE
            if isinstance(record.get(section, {}).get(name), (int, float))}


def summarize(records):
    """Median of each headline metric over each engine's valid runs, and Nera's median over BEAM's."""
    medians, valid = {}, {}
    for engine in ENGINES:
        runs = [flatten(record) for record in records if record["engine"] == engine and not record["void"]]
        valid[engine] = len(runs)
        medians[engine] = {metric: round(statistics.median(run[metric] for run in runs if metric in run), 3)
                           for metric in sorted({metric for run in runs for metric in run})}
    ratios = {metric: round(medians["nera"][metric] / medians["beam"][metric], 3)
              for metric in medians["beam"] if metric in medians["nera"] and medians["beam"][metric]}
    return {"valid_runs": valid, "medians": medians, "nera_over_beam": ratios,
            "void": [{"engine": r["engine"], "run": r["run"], "reasons": r["void"]} for r in records if r["void"]]}


def void_reasons(counters, exit_status, burst_connections):
    reasons = [f"{name}={counters[name]}" for name in ("wrong", "late", "errors") if counters.get(name)]
    if exit_status is not None and exit_status != -signal.SIGKILL:
        reasons.append(f"service exited by itself with status {exit_status}")
    if burst_connections is not None and burst_connections != BURST_CONNECTIONS:
        reasons.append(f"burst completed {burst_connections} of {BURST_CONNECTIONS} connections")
    return reasons


# ---------------------------------------------------------------- client workers

class WrongBytes(Exception):
    pass


class Load:
    """One client worker process: its share of a phase's connections, and what it measured."""

    def __init__(self, spec):
        self.spec = spec
        self.t0 = spec["t0"]
        self.address = tuple(spec["address"])
        self.mine = range(spec["worker"], CONNECTIONS, spec["workers"])
        rng = random.Random(spec["worker"])
        self.base = rng.randbytes(max(*ORDINARY_SIZES, THROUGHPUT_SIZE, CHURN_SIZE, BULK_CHUNK))
        self.burst_base = rng.randbytes(BURST_BYTES)
        self.latencies = {}
        self.counters = {"wrong": 0, "late": 0, "errors": 0}
        self.errors_seen = []
        self.cpu_start = None

    def add(self, kind, start, done, size):
        self.latencies.setdefault(kind, []).append([round(start - self.t0, 4), round((done - start) * 1e6), size])

    def count(self, name, label, error=None):
        """Count a failed client by what went wrong; keep the first few failures whole, so a run shows its cause."""
        self.counters[name] = self.counters.get(name, 0) + 1
        if error is not None:
            key = f"{name}_{label}_{type(error).__name__}"
            self.counters[key] = self.counters.get(key, 0) + 1
            if len(self.errors_seen) < ERRORS_KEPT:
                self.errors_seen.append(f"{label}: {type(error).__name__}: {error}"[:200])

    async def guarded(self, client, label):
        try:
            await client
        except TimeoutError as error:
            self.count("late", label, error)
        except (WrongBytes, asyncio.IncompleteReadError) as error:
            self.count("wrong", label, error)
        except OSError as error:
            self.count("errors", label, error)

    async def begin(self):
        """Wait for the phase clock, then start counting this worker's CPU."""
        await asyncio.sleep(max(0.0, self.t0 - time.monotonic()))
        self.cpu_start = cpu_seconds()

    async def connect(self):
        return await asyncio.wait_for(asyncio.open_connection(*self.address, limit=2 ** 20), HANG_SECONDS)

    async def exchange(self, reader, writer, payload, kind, start):
        writer.write(payload)
        reply = await asyncio.wait_for(reader.readexactly(len(payload)), HANG_SECONDS)
        done = time.monotonic()
        if reply != payload:
            raise WrongBytes(f"the echo of {len(payload)} bytes differs")
        if kind:
            self.add(kind, start, done, len(payload))

    @staticmethod
    async def end_stream(reader, writer):
        writer.write_eof()
        if await asyncio.wait_for(reader.read(1), HANG_SECONDS):
            raise WrongBytes("bytes after the echo instead of EOF")
        return time.monotonic()

    # ---- closed loop: warm-up and throughput
    async def closed(self):
        streams = await asyncio.gather(*(self.connect() for _ in self.mine))
        await self.begin()
        end = self.t0 + self.spec["seconds"]

        async def loop(index, reader, writer):
            try:
                k = 0
                while (start := time.monotonic()) < end:
                    payload = struct.pack("!II", index, k) + self.base[8:THROUGHPUT_SIZE]
                    await self.exchange(reader, writer, payload, "closed", start)
                    k += 1
                await self.end_stream(reader, writer)
            finally:
                writer.close()

        await asyncio.gather(*(self.guarded(loop(i, *s), "closed") for i, s in zip(self.mine, streams)))

    # ---- ordinary load with a burst
    async def steady(self, index, reader, writer, end):
        """Echo on a fixed schedule. An echo held back by the previous one counts from when it was due."""
        interval = CONNECTIONS / ORDINARY_RATE
        due = self.t0 + interval * index / CONNECTIONS
        k = 0
        try:
            while due < end:
                now = time.monotonic()
                if now < due:
                    await asyncio.sleep(due - now)
                    start = time.monotonic()
                else:
                    start = due
                size = ORDINARY_SIZES[k % len(ORDINARY_SIZES)]
                await self.exchange(reader, writer, struct.pack("!II", index, k) + self.base[8:size], "ordinary",
                                    start)
                due += interval
                k += 1
            await self.end_stream(reader, writer)
        finally:
            writer.close()

    async def short_lived(self, index):
        start = time.monotonic()
        reader, writer = await self.connect()
        try:
            await self.exchange(reader, writer, struct.pack("!I", index) + self.base[4:CHURN_SIZE], None, start)
            self.add("churn", start, await self.end_stream(reader, writer), CHURN_SIZE)
        finally:
            writer.close()

    async def burst_client(self, index):
        start = time.monotonic()
        reader, writer = await self.connect()
        payload = struct.pack("!I", index) + self.burst_base[4:]

        async def send():
            for offset in range(0, len(payload), BURST_WRITE):
                writer.write(payload[offset:offset + BURST_WRITE])
                await writer.drain()

        sender = asyncio.create_task(send())
        try:
            reply = await asyncio.wait_for(reader.readexactly(len(payload)), HANG_SECONDS)
            await sender
            if reply != payload:
                raise WrongBytes(f"the echo of {len(payload)} bytes differs")
            self.add("burst", start, time.monotonic(), len(payload))
            await asyncio.sleep(BURST_HOLD_SECONDS)
            self.add("burst_close", start, await self.end_stream(reader, writer), len(payload))
        finally:
            sender.cancel()
            writer.close()

    async def open_loop(self, dues, client, label):
        started = []
        for index, due in dues:
            await asyncio.sleep(max(0.0, due - time.monotonic()))
            started.append(asyncio.create_task(self.guarded(client(index), label)))
        await asyncio.gather(*started)

    async def load(self):
        seconds, burst_at = self.spec["seconds"], self.spec["burst_at"]
        worker, workers = self.spec["worker"], self.spec["workers"]
        streams = await asyncio.gather(*(self.connect() for _ in self.mine))
        await self.begin()
        end = self.t0 + seconds
        churn = [(j, self.t0 + j / CHURN_RATE) for j in range(worker, int(seconds * CHURN_RATE), workers)]
        burst = [(b, self.t0 + burst_at + b * BURST_OPEN_SECONDS / BURST_CONNECTIONS)
                 for b in range(worker, BURST_CONNECTIONS, workers)]
        await asyncio.gather(*(self.guarded(self.steady(i, *s, end), "ordinary") for i, s in zip(self.mine, streams)),
                             self.open_loop(churn, self.short_lived, "churn"),
                             self.open_loop(burst, self.burst_client, "burst"))

    # ---- bulk stream
    def bulk(self):
        stream = memoryview(b"".join(struct.pack("!I", k) + self.base[4:BULK_CHUNK] for k in range(BULK_CHUNKS)))
        received = bytearray(len(stream))
        view = memoryview(received)
        try:
            with socket.create_connection(self.address, timeout=HANG_SECONDS) as sock:
                failed = []

                def send():
                    try:
                        for k in range(BULK_CHUNKS):
                            sock.sendall(stream[k * BULK_CHUNK:(k + 1) * BULK_CHUNK])
                    except OSError as error:
                        failed.append(error)

                time.sleep(max(0.0, self.t0 - time.monotonic()))
                self.cpu_start = cpu_seconds()
                start = time.monotonic()
                sender = threading.Thread(target=send)
                sender.start()
                got = 0
                while got < len(received):
                    size = sock.recv_into(view[got:])
                    if not size:
                        break
                    got += size
                done = time.monotonic()
                sender.join()
                if failed:
                    raise failed[0]
                sock.shutdown(socket.SHUT_WR)
                tail = sock.recv(1)
        except TimeoutError as error:
            self.count("late", "bulk", error)
            return
        except OSError as error:
            self.count("errors", "bulk", error)
            return
        if got != len(received) or received != stream or tail:
            self.count("wrong", "bulk", WrongBytes(f"{got} of {len(received)} bytes back"))
            return
        self.add("bulk", start, done, got)

    def run(self):
        if self.spec["kind"] == "bulk":
            self.bulk()
        else:
            asyncio.run(self.closed() if self.spec["kind"] == "closed" else self.load())
        busy = cpu_seconds() - (self.cpu_start if self.cpu_start is not None else cpu_seconds())
        wall = max(time.monotonic() - self.t0, 1e-9)
        return {"latencies": self.latencies, "counters": self.counters, "errors_seen": self.errors_seen,
                "cpu_cores": round(busy / wall, 3)}


def cpu_seconds():
    usage = resource.getrusage(resource.RUSAGE_SELF)
    return usage.ru_utime + usage.ru_stime


def client_main(args):
    print(json.dumps(Load(json.loads(args.spec)).run()), flush=True)


# ---------------------------------------------------------------- the coordinator

def phase(kind, workers, **spec):
    """Run one phase in `workers` client processes; return its start on the monotonic clock and the merged results."""
    t0 = time.monotonic() + WORKER_START_SECONDS
    procs = [subprocess.Popen([sys.executable, str(Path(__file__).resolve()), "client", json.dumps(
        {**spec, "kind": kind, "t0": t0, "worker": worker, "workers": workers})], stdout=subprocess.PIPE)
        for worker in range(workers)]
    merged = {"latencies": {}, "counters": {}, "client_cores": [], "errors_seen": []}
    try:
        for proc in procs:
            out, _ = proc.communicate(timeout=WORKER_START_SECONDS + spec.get("seconds", 0) + PHASE_SLACK_SECONDS)
            require(proc.returncode == 0, f"{kind} client worker exited with status {proc.returncode}")
            result = json.loads(out)
            for name, rows in result["latencies"].items():
                merged["latencies"].setdefault(name, []).extend(rows)
            for name, value in result["counters"].items():
                merged["counters"][name] = merged["counters"].get(name, 0) + value
            merged["client_cores"].append(result["cpu_cores"])
            merged["errors_seen"] += result["errors_seen"]
    finally:
        for proc in procs:
            if proc.poll() is None:
                proc.kill()
                proc.wait()
    return t0, merged


def require_port_free(address):
    with socket.socket() as probe:
        require(probe.connect_ex(address) != 0, f"something already listens on {address[0]}:{address[1]}")


class PipedService:
    """The wire service as one OS process whose output a thread drains from a pipe, as a supervisor would.

    The service writes a line per connection. Written to a regular file on a macOS host, each line cost about
    14 ms, which held the service near 100 accepted connections per second on both engines.
    """

    def __init__(self, command, cwd, env):
        self.proc = subprocess.Popen(command, cwd=cwd, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        self.lines = 0
        self.unusual = []
        self.listening = False
        self.ready = threading.Event()
        self.drain = threading.Thread(target=self.read, daemon=True)
        self.drain.start()
        require(self.ready.wait(10) and self.listening, f"service did not start: {self.unusual}")

    def read(self):
        for line in self.proc.stdout:
            self.lines += 1
            if line == READY:
                self.listening = True
                self.ready.set()
            elif line not in USUAL_LINES and len(self.unusual) < ERRORS_KEPT:
                self.unusual.append(line.decode(errors="replace").rstrip())
        self.ready.set()

    def stop(self):
        """Kill the service and reap it; return its exit status, resource usage and peak resident KiB."""
        stopped = reap(self.proc)
        self.drain.join(timeout=5)
        self.proc.stdout.close()
        return stopped


def idle_window(address, seconds):
    """Hold CONNECTIONS admitted connections open with no traffic; return when that started and ended."""
    with contextlib.ExitStack() as stack:
        socks = [stack.enter_context(socket.create_connection(address, timeout=HANG_SECONDS))
                 for _ in range(CONNECTIONS)]
        for index, sock in enumerate(socks):
            exchange(sock, struct.pack("!I", index) + b"\x00idle\xff")
        start = time.monotonic()
        time.sleep(seconds)
        return start, time.monotonic()


def measure_run(engine, run, variant, address, args, work, env):
    """One fresh service process of one engine through every phase; returns the run's record and raw readings."""
    seconds = args.seconds
    record = {"engine": engine, "run": run, "load1": os.getloadavg()[0], "void": [], "phase_starts": {}}
    raw = {}
    counters = {}
    require_port_free(address)
    service = PipedService(engine_command(engine, variant, args.schedulers, "wire"), work, env)
    sampler = Sampler(service.proc.pid)
    sampler.start()
    started = time.monotonic()
    burst_connections = None
    try:
        phases = (("warmup", "closed", {"seconds": WARMUP_SECONDS}),
                  ("idle", None, {}),
                  ("load", "load", {"seconds": 2 * seconds + BURST_WINDOW_SECONDS, "burst_at": seconds}),
                  ("throughput", "closed", {"seconds": max(5, seconds // 2)}),
                  ("bulk", "bulk", {}))
        for name, kind, spec in phases:
            if kind is None:
                start, end = idle_window(address, IDLE_SECONDS)
                record["phase_starts"][name] = round(start - started, 3)
                record["idle"] = window_readings(relative(sampler.samples, start), 0.5, end - start)
                continue
            t0, merged = phase(kind, 1 if kind == "bulk" else args.client_workers, address=address, **spec)
            record["phase_starts"][name] = round(t0 - started, 3)
            raw[name] = merged["latencies"]
            for key, value in merged["counters"].items():
                counters[key] = counters.get(key, 0) + value
            record["errors_seen"] = (record.get("errors_seen", []) + merged["errors_seen"])[:ERRORS_KEPT]
            samples = relative(sampler.samples, t0)
            if name == "load":
                record.update(load_windows(merged["latencies"], samples, seconds))
                burst_connections = record["burst"]["connections"]
            elif name == "throughput":
                record["throughput"] = throughput_window(merged["latencies"], samples, spec["seconds"],
                                                         merged["client_cores"])
            elif name == "bulk":
                record["bulk"] = bulk_window(merged["latencies"], samples)
    except (AssertionError, OSError, subprocess.SubprocessError, ValueError) as error:
        record["void"].append(f"harness error: {error}"[:300])
    finally:
        sampler.stop()
        status, usage, peak_kb = service.stop()
    record["process"] = {"start_rss_mib": round(sampler.samples[0]["rss_kb"] / 1024, 1) if sampler.samples else None,
                         "peak_rss_mib": round(peak_kb / 1024, 1) if peak_kb is not None else None,
                         "cpu_s": round(usage.ru_utime + usage.ru_stime, 2),
                         "seconds": round(time.monotonic() - started, 1)}
    record["counters"] = counters
    record["service_output"] = {"lines": service.lines, "unusual": service.unusual}
    record["void"] += void_reasons(counters, status, burst_connections)
    return record, raw, relative(sampler.samples, started)


def rehearsal_source(text, port):
    """The service source listening on 127.0.0.1 and `port` only, for a rehearsal outside a network namespace.

    Outside a namespace the pinned source would listen on every interface of the host, and another program
    of the host may already hold port 4000.
    """
    for pattern in ("gen_tcp:listen(4000, [", "{reuseaddr, true},\n"):
        require(text.count(pattern) == 1, f"{SOURCE.name}: listen anchor {pattern!r} not found exactly once")
    text = text.replace("gen_tcp:listen(4000, [", f"gen_tcp:listen({port}, [")
    return text.replace("{reuseaddr, true},\n", "{reuseaddr, true},\n            {ip, {127, 0, 0, 1}},\n")


def free_port():
    """A loopback port near 4000 that nothing holds; below the ephemeral range, so no client takes it later."""
    for port in range(4001, 4100):
        with socket.socket() as probe:
            with contextlib.suppress(OSError):
                probe.bind(("127.0.0.1", port))
                return port
    raise AssertionError("no free loopback port in 4001-4099")


def prepare(args, work, env):
    """The variant folder both engines run from, the address it listens on, and the facts the results record."""
    if args.native:
        variant = work / "given"
        variant.mkdir()
        shutil.copyfile(args.source, variant / SOURCE.name)
        subprocess.run(["erlc", SOURCE.name], cwd=variant, env={**env, "ERL_FLAGS": "+S 1:1"}, check=True)
        shutil.copy2(args.native, variant / "echo_server")
        facts = {"artifact": "given", "native_path": str(args.native.resolve())}
        address = ADDRESS
    else:
        address = ADDRESS if sys.platform == "linux" else ("127.0.0.1", free_port())
        source_text = None if address == ADDRESS else rehearsal_source(SOURCE.read_text(), address[1])
        variant = build_variant(args.nera.resolve(strict=True), work, "built", env, source_text=source_text)
        facts = {"artifact": "built", "compiler_sha256": digest(args.nera.resolve())}
    native_sha256 = digest(variant / "echo_server")
    if args.expect_native_sha256:
        require(native_sha256 == args.expect_native_sha256,
                f"native artifact sha256 {native_sha256}, expected {args.expect_native_sha256}")
    return variant, address, {**facts, "source_sha256": digest(variant / SOURCE.name),
                              "beam_sha256": digest(variant / "echo_server.beam"), "native_sha256": native_sha256,
                              "address": list(address), "pinned_listen": address == ADDRESS}


def measure(args):
    out = args.out
    out.mkdir(parents=True, exist_ok=True)
    (out / "latencies").mkdir(exist_ok=True)
    raise_nofile()
    work = Path(tempfile.mkdtemp(prefix="echo-perf-"))
    try:
        env = clean_env(work, args.schedulers)
        otp = check_otp(work, env, args.schedulers, expected=None if args.rehearsal else EXPECTED_OTP)
        variant, address, facts = prepare(args, work, env)
        meta = {"qualifying": not args.rehearsal, "platform": platform.platform(), "kernel": platform.release(),
                "cpus": os.cpu_count(), "python": platform.python_version(), "otp_erts_backend": otp,
                "erl": erl_command(variant, args.schedulers), "namespace": sys.platform == "linux",
                "schedulers": args.schedulers, "runs": args.runs, "seconds": args.seconds,
                "client_workers": args.client_workers, "started_wall": time.time(), **facts,
                "load": {"connections": CONNECTIONS, "ordinary_rate": ORDINARY_RATE, "ordinary_sizes": ORDINARY_SIZES,
                         "churn_rate": CHURN_RATE, "churn_size": CHURN_SIZE, "burst_connections": BURST_CONNECTIONS,
                         "burst_open_seconds": BURST_OPEN_SECONDS, "burst_bytes": BURST_BYTES,
                         "burst_write": BURST_WRITE, "burst_hold_seconds": BURST_HOLD_SECONDS,
                         "burst_window_seconds": BURST_WINDOW_SECONDS,
                         "throughput_size": THROUGHPUT_SIZE, "bulk_chunks": BULK_CHUNKS, "bulk_chunk": BULK_CHUNK}}
        (out / "meta.json").write_text(json.dumps(meta, indent=1) + "\n")
        emit(**{k: meta[k] for k in ("qualifying", "platform", "otp_erts_backend", "artifact", "native_sha256",
                                     "beam_sha256", "source_sha256", "schedulers")})
        records = []
        with (out / "results.jsonl").open("w") as results, (out / "samples.jsonl").open("w") as samples:
            for run in range(1, args.runs + 1):
                for engine in (ENGINES if run % 2 else ENGINES[::-1]):
                    record, raw, readings = measure_run(engine, run, variant, address, args, work, env)
                    records.append(record)
                    results.write(json.dumps(record, sort_keys=True) + "\n")
                    results.flush()
                    samples.write(json.dumps({"engine": engine, "run": run, "samples": readings}) + "\n")
                    with gzip.open(out / "latencies" / f"{engine}-{run}.json.gz", "wt") as stream:
                        json.dump(raw, stream)
                    emit(engine=engine, run=run, result="run_complete", void=record["void"],
                         **{metric: value for metric, value in flatten(record).items()
                            if metric in ("ordinary.p99_ms", "throughput.echoes_per_s", "process.peak_rss_mib")})
        summary = summarize(records)
        (out / "summary.json").write_text(json.dumps(summary, indent=1) + "\n")
        report(summary, records)
        emit(result="perf_complete", qualifying=meta["qualifying"], valid_runs=summary["valid_runs"])
        raise SystemExit(0 if not summary["void"] else 1)
    finally:
        shutil.rmtree(work, ignore_errors=True)


def report(summary, records):
    for section, name in HEADLINE:
        metric = f"{section}.{name}"
        values = " ".join(f"{engine}={summary['medians'][engine].get(metric, 'missing')}" for engine in ENGINES)
        ratio = summary["nera_over_beam"].get(metric)
        print(f"METRIC {metric} {values}" + (f" nera/beam={ratio}" if ratio is not None else ""), flush=True)
    for record in records:
        if record.get("throughput", {}).get("client_bound"):
            print(f"NOTE run {record['run']} {record['engine']} closed-loop client worker used "
                  f"{record['throughput']['client_cpu_cores']} of a core; throughput may be the client's", flush=True)
        if record["void"]:
            print(f"VOID run {record['run']} {record['engine']} {'; '.join(record['void'])}", flush=True)


def check_command(args):
    try:
        summary = json.loads((args.out / "summary.json").read_text())
        meta = json.loads((args.out / "meta.json").read_text())
    except (OSError, ValueError) as error:
        print(f"FAIL input: {error}")
        return 1

    failures = 0

    def verdict(name, passed, detail):
        nonlocal failures
        print(f"{'PASS' if passed else 'FAIL'} {name}: {detail}")
        failures += not passed

    def number(value):
        return type(value) in (int, float) and math.isfinite(value) and value >= 0

    def metric(name, limit, relation="<=", reference=None):
        nera = summary.get("medians", {}).get("nera", {}).get(name)
        beam = summary.get("medians", {}).get("beam", {}).get(name) if reference else None
        ceiling = beam * limit if reference and number(beam) else limit if not reference else None
        valid = number(nera) and number(ceiling)
        passed = valid and (nera >= ceiling if relation == ">=" else nera == ceiling if relation == "="
                            else nera <= ceiling)
        verdict(name, passed, f"Nera={nera}, {relation} {limit}"
                + (f" x BEAM={beam} (limit={ceiling})" if reference else ""))

    verdict("qualifying run", meta.get("qualifying") is True, str(meta.get("qualifying")))
    valid_runs = summary.get("valid_runs", {})
    verdict("valid runs", all(valid_runs.get(engine) == 5 for engine in ENGINES), str(valid_runs))
    void = summary.get("void")
    verdict("no void runs", void == [], str(void))
    offered = meta.get("load", {}).get("ordinary_rate")
    verdict("offered rate", offered == ORDINARY_RATE, f"{offered}, expected {ORDINARY_RATE} echoes/s")
    metric("ordinary.echoes_per_s", offered if number(offered) else None, "=")
    metric("throughput.echoes_per_s", 50000, ">=")
    for name in ("ordinary.p99_ms", "burst.ordinary_p99_ms", "settle.p99_ms"):
        metric(name, 1)
    metric("throughput.p99_ms", 5)
    for name in ("ordinary.connection_p99_ms", "burst.p99_ms"):
        metric(name, 1.25, reference=True)
    for name in ("idle.rss_steady_mib", "ordinary.rss_steady_mib", "settle.rss_steady_mib"):
        metric(name, 1.0, reference=True)
    for name in ("burst.rss_peak_mib", "process.peak_rss_mib"):
        metric(name, 256)
    for name in ("ordinary.cpu_cores", "burst.cpu_cores", "settle.cpu_cores", "throughput.cpu_ms_per_1k"):
        metric(name, 1.0, reference=True)
    metric("idle.cpu_cores", 0.05)
    return int(bool(failures))


def run_command(args):
    if args.native and sys.platform != "linux":
        raise SystemExit("--native takes the Linux artifact; elsewhere a rehearsal builds a loopback-only copy "
                         "with --nera")
    if not args.rehearsal:
        require((platform.system(), platform.machine()) == ("Linux", "x86_64"),
                "a qualifying run needs Linux x86-64; pass --rehearsal to rehearse elsewhere")
        require(args.native is not None and args.expect_native_sha256 is not None,
                "a qualifying run measures the exact Gate 2 artifact: pass --native, --source and "
                "--expect-native-sha256")
    if sys.platform != "linux":
        require(sys.platform == "darwin", "runs on Linux, or on macOS as a rehearsal")
        measure(args)
        return
    proc = subprocess.Popen(["unshare", "-Urn", "sh", "-ec", 'ip link set lo up; exec "$@"', "sh", sys.executable,
                             str(Path(__file__).resolve()), "inside", *sys.argv[2:]], start_new_session=True)
    try:
        raise SystemExit(proc.wait())
    finally:
        if proc.poll() is None:
            with contextlib.suppress(ProcessLookupError):
                os.killpg(proc.pid, signal.SIGKILL)
            proc.wait()


def inside_command(args):
    require({name for _, name in socket.if_nameindex()} == {"lo"},
            "requires a private network namespace with loopback only")
    measure(args)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    for name in ("run", "inside"):
        sub = commands.add_parser(name)
        artifact = sub.add_mutually_exclusive_group(required=True)
        artifact.add_argument("--native", type=Path, help="the exact native echo_server artifact to measure")
        artifact.add_argument("--nera", type=Path, help="compiler that builds a fresh artifact (rehearsals)")
        sub.add_argument("--source", type=Path, help="the echo_server.erl the native artifact was built from")
        sub.add_argument("--expect-native-sha256", help="refuse to run unless the native artifact has this sha256")
        sub.add_argument("--out", type=Path, required=True)
        sub.add_argument("--runs", type=int, default=5, help="runs per engine (default: 5)")
        sub.add_argument("--seconds", type=int, default=60,
                         help="length of the ordinary and settle windows; throughput runs half as long (default: 60)")
        sub.add_argument("--schedulers", type=int, default=4, help="scheduler count on both engines (default: 4)")
        sub.add_argument("--client-workers", type=int, default=CLIENT_WORKERS,
                         help=f"client processes per phase (default: {CLIENT_WORKERS})")
        sub.add_argument("--rehearsal", action="store_true",
                         help="allow another platform, OTP release or a fresh build; the results are not qualifying")
    check = commands.add_parser("check", help="judge the service-fit budgets")
    check.add_argument("--out", type=Path, required=True)
    client = commands.add_parser("client")
    client.add_argument("spec")
    args = parser.parse_args()
    if args.command == "check":
        raise SystemExit(check_command(args))
    if args.command == "client":
        client_main(args)
        return
    if args.native and args.source is None:
        parser.error("--native needs --source, the echo_server.erl it was built from")
    if args.runs < 1 or args.seconds < 10 or args.client_workers < 1:
        parser.error("--runs and --client-workers must be at least 1, and --seconds at least 10")
    {"run": run_command, "inside": inside_command}[args.command](args)


if __name__ == "__main__":
    main()
