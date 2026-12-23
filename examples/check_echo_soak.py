#!/usr/bin/env python3
"""Two-lane soak of the echo example on BEAM or Nera, and the checker for its evidence; see echo_gate.md.

    check_echo_soak.py run   --engine beam|nera --nera COMPILER --out DIR [--hours 24] [--hour-seconds 3600]
    check_echo_soak.py check --out DIR --engine beam|nera [--fuzz-summary FILE]

The service lane keeps one service process up with steady connections, churn, bursts and netem windows.
The restart lane keeps one fixture process up and stops, crashes or kills a worker of its service every minute.
`--hour-seconds` compresses an hour for rehearsals; every interval of the card scales with it, counts do not.
"""

import argparse
import asyncio
import contextlib
import json
import os
from pathlib import Path
import platform
import random
import resource
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import traceback

from check_echo_fuzz import (ADDRESS, ENGINES, FIXTURE, SOURCE, build_variant, check_otp, clean_env,
                             engine_command, netem, tcp_states)
from check_echo_gate import READY, TIMEOUT, digest, emit, exchange, require, socket_fds
from check_echo_lifecycle import Driver, ListenerBusy, restart

STEADY = 32
CHURN_RATE = 100
BURST_CONNECTIONS = 1000
BURST_OPEN_SECONDS = 10
SAMPLE_SECONDS = 10
HANG_SECONDS = 10
QUIET_WAIT_SECONDS = 30
REBIND_MS = 150
FAULTS = ("stop", "crash", "worker_kill")
NOFILE = 65536
SOCKET_BUDGET = STEADY + 1
MEMORY_TREND_MIB_PER_HOUR = 0.5
MEMORY_LAST_PEAK_RATIO = 1.10
RULES = ("wrong_bytes", "hangs", "crashes", "sockets", "memory", "restarts", "fuzz_differences")


# ---------------------------------------------------------------- shared helpers

class Log:
    """Append-only JSON lines, safe to share between threads."""

    def __init__(self, path):
        self.stream = path.open("a", buffering=1)
        self.lock = threading.Lock()

    def write(self, **record):
        with self.lock:
            self.stream.write(json.dumps(record, sort_keys=True) + "\n")

    def close(self):
        self.stream.close()


def read_jsonl(path):
    if not path.exists():
        return []
    return [json.loads(line) for line in path.read_text().splitlines() if line.strip()]


def proc_status(pid):
    fields = {}
    for line in Path(f"/proc/{pid}/status").read_text().splitlines():
        key, _, value = line.partition(":")
        fields[key] = value.split()
    pss = 0
    with contextlib.suppress(OSError, ValueError):
        for line in Path(f"/proc/{pid}/smaps_rollup").read_text().splitlines():
            if line.startswith("Pss:"):
                pss = int(line.split()[1])
    return {"rss_kb": int(fields["VmRSS"][0]), "peak_rss_kb": int(fields["VmHWM"][0]),
            "threads": int(fields["Threads"][0]), "pss_kb": pss}


def descriptor_kinds(pid):
    kinds = {}
    for entry in Path(f"/proc/{pid}/fd").iterdir():
        try:
            target = os.readlink(entry)
        except FileNotFoundError:
            continue
        kind = target.split(":", 1)[0] if ":" in target and not target.startswith("/") else "file"
        kinds[kind] = kinds.get(kind, 0) + 1
    return kinds


def meminfo_available_kb():
    for line in Path("/proc/meminfo").read_text().splitlines():
        if line.startswith("MemAvailable:"):
            return int(line.split()[1])
    return None


def take_sample(lane, pid, started, counters=None):
    sample = {"lane": lane, "t": round(time.monotonic() - started, 3), "mono": time.monotonic(),
              "wall": time.time(), "tcp": tcp_states(), "mem_available_kb": meminfo_available_kb(),
              "load1": float(Path("/proc/loadavg").read_text().split()[0])}
    try:
        sample.update(proc_status(pid))
        sample["fds"] = descriptor_kinds(pid)
    except (FileNotFoundError, ProcessLookupError):
        sample["process_gone"] = True
    if counters is not None:
        sample["counters"] = dict(counters)
    return sample


class Sampler(threading.Thread):
    def __init__(self, lane, pid, started, log, counters=None):
        super().__init__(daemon=True)
        self.args = (lane, pid, started, counters)
        self.log = log
        self.stopped = threading.Event()

    def run(self):
        while not self.stopped.is_set():
            self.log.write(**take_sample(*self.args))
            self.stopped.wait(SAMPLE_SECONDS)

    def stop(self):
        self.stopped.set()
        self.join(timeout=15)


def lane_plan(args):
    """Times, in seconds from lane start, of every scheduled service-lane action."""
    scale = args.hour_seconds / 3600
    plan = []
    for hour in range(args.hours):
        base = hour * args.hour_seconds
        for minute in (5, 20, 35, 50):
            plan.append((base + minute * 60 * scale, "burst"))
        plan.append((base + 10 * 60 * scale, "netem"))
        plan.append((base + 30 * 60 * scale, "quiet"))
        plan.append(((hour + 1) * args.hour_seconds, "quiet"))
    return sorted(plan)


# ---------------------------------------------------------------- service lane

class ServiceLane:
    def __init__(self, args, work, env, out):
        self.args = args
        self.work = work
        self.env = env
        self.scale = args.hour_seconds / 3600
        self.rng = random.Random(args.seed)
        self.buffer = self.rng.randbytes(2 * 1024 * 1024 + 8)
        self.events = Log(out / "events.jsonl")
        self.samples = Log(out / "samples.jsonl")
        self.unusual = (out / "service-unusual.log").open("ab")
        self.counters = {"connections": 0, "completed": 0, "wrong": 0, "late": 0, "errors": 0,
                         "steady_exchanges": 0, "service_lines": 0, "unusual_lines": 0,
                         "bursts": 0, "netem_windows": 0, "quiet_checks": 0}
        self.steady_alive = {}
        self.inflight = set()
        self.quiet = False
        self.exclusive = None
        self.proc = None

    # ---- service process
    def start_service(self):
        command = engine_command(self.args.engine, self.args.variant, self.args.schedulers, "wire")
        self.proc = subprocess.Popen(command, cwd=self.work, env=self.env, stdout=subprocess.PIPE,
                                     stderr=subprocess.STDOUT)
        threading.Thread(target=self.drain_output, daemon=True).start()
        deadline = time.monotonic() + 10
        while self.counters["service_lines"] == 0:
            require(self.proc.poll() is None and time.monotonic() < deadline, "service did not start")
            time.sleep(0.01)

    def drain_output(self):
        """Count the service's per-connection lines and keep every other line, in memory-bounded form."""
        usual = (b"Client connected\n", b"Client disconnected\n")
        for line in self.proc.stdout:
            self.counters["service_lines"] += 1
            if line not in usual and self.counters["unusual_lines"] < 100000:
                self.counters["unusual_lines"] += 1
                self.unusual.write(line)
                self.unusual.flush()

    # ---- clients
    def error(self, tag=""):
        """Count an unexpected socket error by its type, so a campaign shows which kind it was."""
        kind = type(sys.exc_info()[1]).__name__
        self.counters["errors"] += 1
        self.counters[f"errors_{kind}"] = self.counters.get(f"errors_{kind}", 0) + 1
        if self.counters["errors"] <= 20:
            frame = [f for f in traceback.extract_tb(sys.exc_info()[2]) if f.filename == __file__][-1]
            self.events.write(event="error", kind=kind, where=f"{frame.name}:{frame.lineno}", tag=tag,
                              t=round(time.monotonic() - self.started, 3))

    def payload(self, size):
        offset = self.rng.randrange(0, len(self.buffer) - size)
        return struct.pack("!I", self.counters["connections"] & 0xffffffff) + self.buffer[offset:offset + size - 4] \
            if size >= 4 else self.buffer[offset:offset + size]

    async def connect(self, receive_buffer=None):
        self.counters["connections"] += 1
        sock = socket.socket()
        sock.setblocking(False)
        if receive_buffer:
            sock.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, receive_buffer)
        await asyncio.wait_for(asyncio.get_running_loop().sock_connect(sock, ADDRESS), HANG_SECONDS)
        reader, writer = await asyncio.open_connection(sock=sock, limit=2 ** 20)
        return reader, writer

    @staticmethod
    def linger_reset(writer):
        writer.get_extra_info("socket").setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
        writer.transport.abort()

    async def echo_exact(self, reader, writer, data, chunk=None, tag=""):
        """Send data (in chunks) and read it back; count a wrong, late or failed reply once."""
        try:
            sender = None
            if chunk:
                async def send():
                    with contextlib.suppress(OSError):
                        for start in range(0, len(data), chunk):
                            writer.write(data[start:start + chunk])
                            await writer.drain()
                sender = asyncio.create_task(send())
            else:
                writer.write(data)
            reply = await asyncio.wait_for(reader.readexactly(len(data)), HANG_SECONDS)
            if sender:
                await sender
        except asyncio.TimeoutError:
            self.counters["late"] += 1
            return False
        except asyncio.IncompleteReadError:
            self.counters["wrong"] += 1
            return False
        except OSError:
            self.error(tag)
            return False
        if reply != data:
            self.counters["wrong"] += 1
            self.events.write(event="wrong_bytes", size=len(data), t=round(time.monotonic() - self.started, 3))
            return False
        return True

    async def expect_eof(self, reader):
        try:
            tail = await asyncio.wait_for(reader.read(1), HANG_SECONDS)
        except asyncio.TimeoutError:
            self.counters["late"] += 1
            return False
        except OSError:
            self.error()
            return False
        if tail:
            self.counters["wrong"] += 1
            return False
        return True

    async def steady(self, index):
        rng = random.Random(self.args.seed * 1000 + index)
        try:
            reader, writer = await self.connect()
        except (asyncio.TimeoutError, OSError):
            self.error()
            return
        self.steady_alive[index] = (reader, writer)
        while self.steady_alive.get(index) is not None:
            if not self.steady_ready.is_set():
                await asyncio.sleep(0.1)
                continue
            data = self.payload(rng.choice((1, 64, 1024, 4096)) + 4)
            if not await self.echo_exact(reader, writer, data, tag="steady"):
                self.steady_alive[index] = None
                self.events.write(event="steady_lost", index=index, t=round(time.monotonic() - self.started, 3))
                return
            self.counters["steady_exchanges"] += 1
            await asyncio.sleep(0.5 + rng.random())

    async def churn_client(self, kind):
        try:
            reader, writer = await self.connect(64 * 1024 if kind == "slow" else None)
        except (asyncio.TimeoutError, OSError):
            self.counters["late"] += 1 if self.proc.poll() is None else 0
            if self.proc.poll() is not None:
                self.error()
            return
        ok = True
        try:
            if kind == "half_close":
                for _ in range(self.rng.randint(1, 3)):
                    ok = ok and await self.echo_exact(reader, writer, self.payload(self.rng.choice((8, 512, 4096))), tag="half_close")
                writer.write_eof()
                ok = ok and await self.expect_eof(reader)
            elif kind == "reset":
                if self.rng.random() < 0.3:
                    writer.write(self.payload(256 * 1024))
                else:
                    writer.write(self.payload(self.rng.choice((16, 4096))))
                await asyncio.sleep(self.rng.random() * 0.01)
                self.linger_reset(writer)
                return
            elif kind == "slow":
                data = self.payload(1024 * 1024)
                writer.write(data)
                received = bytearray()
                started = time.monotonic()
                while len(received) < len(data):
                    chunk = await asyncio.wait_for(reader.read(8192), HANG_SECONDS)
                    if not chunk:
                        break
                    received.extend(chunk)
                    await asyncio.sleep(8192 / (64 * 1024))
                if bytes(received) != data:
                    self.counters["wrong"] += 1
                    ok = False
                self.counters["slow_seconds"] = max(self.counters.get("slow_seconds", 0),
                                                    round(time.monotonic() - started, 1))
                writer.write_eof()
            if kind in ("half_close", "slow"):
                self.counters["completed"] += int(ok)
        except asyncio.TimeoutError:
            self.counters["late"] += 1
        except (OSError, asyncio.IncompleteReadError):
            self.error()
        finally:
            with contextlib.suppress(Exception):
                writer.close()

    async def churn(self):
        kinds = ("half_close", "reset", "connect_close", "slow")
        weights = (75, 15, 5, 5)
        next_due = time.monotonic()
        while True:
            next_due += 1 / CHURN_RATE
            delay = next_due - time.monotonic()
            if delay > 0:
                await asyncio.sleep(delay)
            elif delay < -1:
                next_due = time.monotonic()
            if self.quiet:
                next_due = time.monotonic()
                await asyncio.sleep(0.05)
                continue
            kind = self.rng.choices(kinds, weights)[0]
            if kind == "connect_close":
                task = asyncio.create_task(self.connect_close())
            else:
                task = asyncio.create_task(self.churn_client(kind))
            self.inflight.add(task)
            task.add_done_callback(self.inflight.discard)

    async def connect_close(self):
        try:
            _, writer = await self.connect()
            writer.close()
        except (asyncio.TimeoutError, OSError):
            self.counters["late"] += 1

    async def burst_client(self, delay):
        await asyncio.sleep(delay)
        try:
            reader, writer = await self.connect()
        except (asyncio.TimeoutError, OSError):
            self.counters["late"] += 1
            return
        try:
            data = self.payload(64 * 1024)
            ok = await self.echo_exact(reader, writer, data, chunk=4096, tag="burst")
            await asyncio.sleep(30 * self.scale)
            writer.write_eof()
            ok = ok and await self.expect_eof(reader)
            self.counters["completed"] += int(ok)
        except OSError:
            self.error()
        finally:
            with contextlib.suppress(Exception):
                writer.close()

    async def burst(self):
        while self.quiet:
            await asyncio.sleep(0.1)
        self.counters["bursts"] += 1
        spacing = BURST_OPEN_SECONDS / BURST_CONNECTIONS
        tasks = [asyncio.create_task(self.burst_client(i * spacing)) for i in range(BURST_CONNECTIONS)]
        for task in tasks:
            self.inflight.add(task)
            task.add_done_callback(self.inflight.discard)
        await asyncio.gather(*tasks)

    # ---- faults and checks
    async def netem_window(self):
        async with self.exclusive:
            self.counters["netem_windows"] += 1
            self.events.write(event="netem_start", t=round(time.monotonic() - self.started, 3))
            with netem({"loss": 1, "delay_ms": 10, "jitter_ms": 0, "reorder": False}):
                await asyncio.sleep(300 * self.scale)
            self.events.write(event="netem_end", t=round(time.monotonic() - self.started, 3))

    async def quiet_check(self, index):
        async with self.exclusive:
            self.quiet = True
            pending = [task for task in self.inflight if not task.done()]
            if pending:
                await asyncio.wait(pending, timeout=QUIET_WAIT_SECONDS)
            left = len([task for task in self.inflight if not task.done()])
            await asyncio.sleep(1)
            alive = sum(1 for item in self.steady_alive.values() if item is not None)
            states = tcp_states(ADDRESS[1])
            counted = sum(count for state, count in states.items() if state != "TIME_WAIT")
            self.counters["quiet_checks"] += 1
            self.events.write(event="quiet_check", index=index, t=round(time.monotonic() - self.started, 3),
                              sockets=counted, close_wait=states.get("CLOSE_WAIT", 0),
                              process_sockets=socket_fds(self.proc.pid), steady_alive=alive, inflight_left=left,
                              states=states)
            self.quiet = False

    async def schedule(self):
        quiet_index = 0
        running = []
        for due, kind in lane_plan(self.args):
            delay = self.started + due - time.monotonic()
            if delay > 0:
                await asyncio.sleep(delay)
            if kind == "burst":
                running.append(asyncio.create_task(self.burst()))
            elif kind == "netem":
                running.append(asyncio.create_task(self.netem_window()))
            else:
                quiet_index += 1
                await self.quiet_check(quiet_index)
        return running

    async def watch_service(self):
        while True:
            if self.proc.poll() is not None:
                self.events.write(event="service_exit", code=self.proc.returncode,
                                  t=round(time.monotonic() - self.started, 3))
                return
            await asyncio.sleep(0.5)

    async def main(self):
        self.exclusive = asyncio.Lock()
        self.steady_ready = asyncio.Event()
        self.started = time.monotonic()
        steady_tasks = [asyncio.create_task(self.steady(i)) for i in range(STEADY)]
        await asyncio.sleep(1)
        self.steady_ready.set()
        churn = asyncio.create_task(self.churn())
        watcher = asyncio.create_task(self.watch_service())
        scheduler = asyncio.create_task(self.schedule())
        done, _ = await asyncio.wait({scheduler, watcher}, return_when=asyncio.FIRST_COMPLETED)
        if scheduler in done:
            for task in scheduler.result():
                await task
        churn.cancel()
        alive = sum(1 for item in self.steady_alive.values() if item is not None)
        self.events.write(event="steady_final", alive=alive, t=round(time.monotonic() - self.started, 3))
        for task in steady_tasks:
            task.cancel()
        await asyncio.gather(churn, *steady_tasks, return_exceptions=True)

    def run(self):
        self.started = time.monotonic()
        self.start_service()
        sampler = Sampler("service", self.proc.pid, self.started, self.samples, self.counters)
        sampler.start()
        self.events.write(event="lane_start", lane="service", plan=len(lane_plan(self.args)),
                          nofile=resource.getrlimit(resource.RLIMIT_NOFILE)[0], pid=self.proc.pid)
        try:
            asyncio.run(self.main())
        finally:
            sampler.stop()
            self.samples.write(**take_sample("service", self.proc.pid, self.started, self.counters)) \
                if self.proc.poll() is None else None
            if self.proc.poll() is None:
                self.proc.kill()
            self.proc.wait(timeout=5)
        self.events.write(event="lane_complete", lane="service", counters=dict(self.counters))


# ---------------------------------------------------------------- restart lane

class Fixture:
    """One lifecycle fixture OS process with its driver; replaced whole after a failed fault."""

    def __init__(self, args, work, env, samples, started):
        self.log = tempfile.TemporaryFile(dir=work)
        self.reader = open(f"/proc/self/fd/{self.log.fileno()}", "rb")
        command = engine_command(args.engine, args.variant, args.schedulers, "lifecycle")
        self.proc = subprocess.Popen(command, cwd=work, env=env, stdout=self.log, stderr=self.log)
        self.sampler = Sampler("restart", self.proc.pid, started, samples)
        self.sampler.start()
        self.driver = Driver(self.proc, self.reader, work)
        for attempt in range(5):
            try:
                self.driver.line("lifecycle_ready")
                break
            except AssertionError:
                # A replacement boots while the service lane is busy; the first boot of a lane has no such load.
                require(attempt < 4 and self.proc.poll() is None, "fixture did not become ready")
        # The first start loads the service code; that cost is not a rebind, so it is paid before any fault.
        # The fixture's stop report needs one accepted worker, so the warm-up connects a client.
        self.driver.call("start", "started")
        with socket.socket() as sock:
            self.driver.accept(sock)
            exchange(sock, b"warm up\x00")
        self.driver.call("stop", "stopping")
        self.driver.finish_stop("drained")
        self.base = self.driver.fds()
        self.up_base = None

    def close(self):
        self.sampler.stop()
        if self.proc.poll() is None:
            self.proc.kill()
        self.proc.wait(timeout=5)
        self.reader.close()
        self.log.close()


def restart_lane(args, work, env, out):
    events = Log(out / "events.jsonl")
    samples = Log(out / "samples.jsonl")
    started = time.monotonic()
    period = 60 * args.hour_seconds / 3600
    total = args.hours * 60
    fixture = Fixture(args, work, env, samples, started)
    events.write(event="lane_start", lane="restart", planned=total, pid=fixture.proc.pid,
                 nofile=resource.getrlimit(resource.RLIMIT_NOFILE)[0])
    try:
        for k in range(total):
            delay = started + k * period - time.monotonic()
            if delay > 0:
                time.sleep(delay)
            if fixture.proc.poll() is not None:
                events.write(event="fixture_exit", code=fixture.proc.returncode, k=k)
                return
            driver = fixture.driver
            fault = FAULTS[k % len(FAULTS)]
            record = {"event": "fault", "k": k, "fault": fault, "t": round(time.monotonic() - started, 3)}
            try:
                if fixture.up_base is None:
                    busy, bound = restart(driver, b"restart lane start\x00")
                    fixture.up_base = _settled(driver)
                    record["start_ms"] = round(bound, 1)
                record.update(run_fault(driver, fault, k, fixture.base, fixture.up_base))
                record["ok"] = True
            except (AssertionError, ListenerBusy, OSError) as error:
                record["ok"] = False
                record["error"] = str(error)[:300]
                # The fixture's own state is unknown after a failed step, so the next fault gets a fresh one.
                fixture.close()
                fixture = Fixture(args, work, env, samples, started)
                record["fixture_replaced"] = True
            events.write(**record)
        if fixture.up_base is not None:
            fixture.driver.call("stop", "stopping")
            fixture.driver.finish_stop("drained")
        fixture.driver.call("finish", "echo_lifecycle_complete")
        exited = fixture.proc.wait(timeout=TIMEOUT) == 0
        events.write(event="lane_complete", lane="restart", faults=total, fixture_exit_clean=exited)
    finally:
        fixture.close()


def _settled(driver):
    previous = None
    for _ in range(100):
        current = driver.fds()
        if current == previous:
            return current
        previous = current
        time.sleep(0.03)
    return previous


def run_fault(driver, fault, k, base, up_base):
    """One fault on a server with two connected clients; returns the measured facts, raises on any broken rule."""
    result = {}
    with socket.socket() as first, socket.socket() as second:
        driver.accept(first)
        exchange(first, b"restart lane first\x00" + k.to_bytes(4, "big"))
        driver.accept(second)
        exchange(second, b"restart lane second\xff" + k.to_bytes(4, "big"))
        if fault == "worker_kill":
            require(driver.call("kill-worker", "worker_down") == ["killed"], "worker did not die")
            driver.returned_to(up_base + 1)
            require(second.recv(1) == b"", "killed worker did not close its socket")
            exchange(first, b"other client after worker kill\x00")
            result["survivor_echo"] = True
        elif fault == "stop":
            driver.call("stop", "stopping")
            driver.finish_stop("drained")
            require(first.recv(1) == b"" and second.recv(1) == b"", "stop did not end both clients")
            driver.returned_to(base)
            busy, bound = restart(driver, b"after stop\x00" + k.to_bytes(4, "big"))
            result.update(rebind_ms=round(bound, 1), busy=bool(busy))
        else:
            reason, outcome, _, _, _ = driver.call("crash", "server_down")
            require((reason, outcome) == ("killed", "crashed"), "crash was not separate from orderly stop")
            require(first.recv(1) == b"" and second.recv(1) == b"", "crash did not end both clients")
            driver.returned_to(base)
            busy, bound = restart(driver, b"after crash\xff" + k.to_bytes(4, "big"))
            result.update(rebind_ms=round(bound, 1), busy=bool(busy))
    driver.returned_to(up_base)
    return result


# ---------------------------------------------------------------- lane processes and the run command

def lane_main(args):
    require({name for _, name in socket.if_nameindex()} == {"lo"},
            "requires a private network namespace with loopback only")
    out = Path(args.out) / args.engine / args.lane
    out.mkdir(parents=True, exist_ok=True)
    resource.setrlimit(resource.RLIMIT_NOFILE, (NOFILE, max(NOFILE, resource.getrlimit(resource.RLIMIT_NOFILE)[1])))
    work = Path(tempfile.mkdtemp(dir=args.work, prefix=args.lane + "-"))
    env = clean_env(work, args.schedulers)
    args.variant = Path(args.variants) / "base"
    if args.lane == "service":
        ServiceLane(args, work, env, out).run()
    else:
        restart_lane(args, work, env, out)


def run_command(args):
    require((platform.system(), platform.machine()) == ("Linux", "x86_64"), "requires Linux x86-64")
    nera = args.nera.resolve(strict=True)
    engine_out = args.out / args.engine
    engine_out.mkdir(parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix="echo-soak-"))
    lanes = []
    try:
        env = clean_env(work, args.schedulers)
        otp = check_otp(work, env, args.schedulers)
        variants = work / "variants"
        variants.mkdir()
        base = build_variant(nera, variants, "base", env, lifecycle=True)
        started_wall = time.time()
        (engine_out / "meta.json").write_text(json.dumps({
            "engine": args.engine, "hours": args.hours, "hour_seconds": args.hour_seconds, "seed": args.seed,
            "schedulers": args.schedulers, "otp_erts_backend": otp, "started_wall": started_wall,
            "kernel": platform.release(), "nofile_soft": NOFILE, "source_sha256": digest(base / SOURCE.name),
            "compiler_sha256": digest(nera), "beam_sha256": digest(base / "echo_server.beam"),
            "native_sha256": digest(base / "echo_server"),
            "native_fixture_sha256": digest(base / "echo_lifecycle_fixture")}, indent=1))
        for lane in ("service", "restart"):
            command = ["unshare", "-Urn", "sh", "-ec", 'ip link set lo up; exec "$@"', "sh", sys.executable,
                       str(Path(__file__).resolve()), "lane", "--lane", lane, "--engine", args.engine,
                       "--out", str(args.out), "--work", str(work), "--variants", str(variants),
                       "--hours", str(args.hours), "--hour-seconds", str(args.hour_seconds),
                       "--seed", str(args.seed), "--schedulers", str(args.schedulers)]
            lanes.append(subprocess.Popen(command, start_new_session=True))
        codes = [lane.wait() for lane in lanes]
        emit(engine=args.engine, lanes_exit=codes, result="soak_lanes_finished")
        raise SystemExit(0 if not any(codes) else 1)
    finally:
        for lane in lanes:
            if lane.poll() is None:
                with contextlib.suppress(ProcessLookupError):
                    os.killpg(lane.pid, signal.SIGKILL)
                lane.wait()
        shutil.rmtree(work, ignore_errors=True)


# ---------------------------------------------------------------- the checker

def linear_slope(points):
    """Least-squares slope of (x, y) points."""
    if len(points) < 2:
        return None
    mean_x = sum(x for x, _ in points) / len(points)
    mean_y = sum(y for _, y in points) / len(points)
    spread = sum((x - mean_x) ** 2 for x, _ in points)
    if spread == 0:
        return None
    return sum((x - mean_x) * (y - mean_y) for x, y in points) / spread


def memory_stats(samples, hours, hour_seconds):
    """Resident-memory facts the rule judges, or None where a window has too few samples.

    Hours are counted from lane start. The trend window is hours 2 to `hours`; a window with under
    90% of its expected 10-second samples is missing evidence.
    """
    points = [(sample["t"] / hour_seconds, sample["rss_kb"] / 1024) for sample in samples
              if "rss_kb" in sample]
    trend = [(hour, mib) for hour, mib in points if 2 <= hour <= hours]
    early = [mib for hour, mib in points if 2 <= hour <= 6]
    last = [mib for hour, mib in points if hour >= hours - 4]
    expected = (hours - 2) * hour_seconds / SAMPLE_SECONDS
    if len(trend) < 0.9 * expected or not early or not last:
        return {"samples": len(trend), "expected": expected}
    return {"samples": len(trend), "expected": expected, "slope": linear_slope(trend),
            "last_peak": max(last), "early_peak": max(early), "ratio": max(last) / max(early)}


def memory_rule(samples, hours, hour_seconds):
    """Return (passed, detail): trend over hours 2 to `hours` of at most 0.5 MiB/h, and the last-4-hour
    peak within 110% of the peak of hours 2 to 6. Under ten hours, or missing samples, fail."""
    if hours < 10:
        return False, f"needs at least 10 hours of evidence, got {hours}"
    stats = memory_stats(samples, hours, hour_seconds)
    if "slope" not in stats:
        return False, (f"missing evidence: {stats['samples']} samples in hours 2 to {hours}, "
                       f"expected {stats['expected']:.0f}")
    passed = stats["slope"] <= MEMORY_TREND_MIB_PER_HOUR and stats["ratio"] <= MEMORY_LAST_PEAK_RATIO
    return passed, (f"slope={stats['slope']:.3f} MiB/h (limit {MEMORY_TREND_MIB_PER_HOUR}), last-4h peak "
                    f"{stats['last_peak']:.1f} MiB / hours 2-6 peak {stats['early_peak']:.1f} MiB = "
                    f"{stats['ratio']:.3f} (limit {MEMORY_LAST_PEAK_RATIO})")


def validity(samples, hour_seconds=None):
    """Reasons a soak is void: a clock jump, or a gap that means the guest or host paused."""
    reasons = []
    for before, after in zip(samples, samples[1:]):
        mono = after["mono"] - before["mono"]
        wall = after["wall"] - before["wall"]
        if abs(wall - mono) > 2:
            reasons.append(f"clock jump of {wall - mono:.1f}s at t={after['t']:.0f}s")
        if mono > 3 * SAMPLE_SECONDS + 5:
            reasons.append(f"sampling gap of {mono:.0f}s at t={after['t']:.0f}s")
    return reasons


def evaluate(out, engine, fuzz_summary=None):
    """Evidence on disk to [(rule, passed, detail)] plus the soak's completion and voiding facts."""
    root = Path(out) / engine
    meta = json.loads((root / "meta.json").read_text())
    hours, hour_seconds = meta["hours"], meta["hour_seconds"]
    service_events = read_jsonl(root / "service" / "events.jsonl")
    restart_events = read_jsonl(root / "restart" / "events.jsonl")
    service_samples = read_jsonl(root / "service" / "samples.jsonl")
    restart_samples = read_jsonl(root / "restart" / "samples.jsonl")
    done = {e["lane"]: e for e in service_events + restart_events if e.get("event") == "lane_complete"}
    complete = {"service", "restart"} <= set(done)
    counters = done.get("service", {}).get("counters", {})
    results = []

    wrong = counters.get("wrong", None)
    results.append(("wrong_bytes", wrong == 0, f"wrong_replies={wrong} connections={counters.get('connections')}"
                    if wrong is not None else "missing evidence: the service lane did not finish"))

    final = next((e for e in service_events if e.get("event") == "steady_final"), None)
    checks = [e for e in service_events if e.get("event") == "quiet_check"]
    late = counters.get("late")
    errors = counters.get("errors")
    if final is None or late is None:
        results.append(("hangs", False, "missing evidence: no final steady-connection count"))
    else:
        alive_all = all(check["steady_alive"] == STEADY for check in checks)
        results.append(("hangs", late == 0 and errors == 0 and final["alive"] == STEADY and alive_all,
                        f"late={late} errors={errors} steady_alive_at_end={final['alive']}/{STEADY}"))

    exits = [e for e in service_events + restart_events if e.get("event") in ("service_exit", "fixture_exit")]
    results.append(("crashes", complete and not exits,
                    f"unexplained_exits={len(exits)} lanes_complete={sorted(done)}"))

    expected_checks = 2 * hours
    bad = [c for c in checks if c["sockets"] != SOCKET_BUDGET or c["close_wait"] or c["inflight_left"]]
    process_counts = {c["process_sockets"] for c in checks}
    results.append(("sockets", len(checks) == expected_checks and not bad and len(process_counts) <= 1,
                    f"quiet_checks={len(checks)}/{expected_checks} not_{SOCKET_BUDGET}_or_close_wait={len(bad)} "
                    f"process_socket_counts={sorted(process_counts)}"))

    results.append(("memory",) + memory_rule(service_samples, hours, hour_seconds))

    faults = [e for e in restart_events if e.get("event") == "fault"]
    slow = [f for f in faults if f.get("rebind_ms", 0) > REBIND_MS]
    failed = [f for f in faults if not f["ok"]]
    results.append(("restarts", len(faults) == hours * 60 and not slow and not failed,
                    f"faults={len(faults)}/{hours * 60} failed={len(failed)} slow_rebinds={len(slow)} "
                    f"max_rebind_ms={max((f.get('rebind_ms', 0) for f in faults), default=None)}"))

    if fuzz_summary is None:
        results.append(("fuzz_differences", False, "missing evidence: no fuzz summary given"))
    else:
        summary = json.loads(Path(fuzz_summary).read_text())
        differences = len(summary["summary"]["divergences"])
        results.append(("fuzz_differences", differences == 0 and summary["summary"]["seeds"] > 0,
                        f"confirmed_differences={differences} seeds={summary['summary']['seeds']}"))
    void = validity(service_samples) + validity(restart_samples)
    return results, complete, void, meta


def check_command(args):
    results, complete, void, meta = evaluate(args.out, args.engine, args.fuzz_summary)
    for rule, passed, detail in results:
        print(f"{'PASS' if passed else 'FAIL'} {rule} {args.engine} {detail}", flush=True)
    if void:
        print(f"VOID soak {args.engine} {'; '.join(void[:5])}", flush=True)
    if complete:
        emit(engine=args.engine, result="soak_complete", hours=meta["hours"], hour_seconds=meta["hour_seconds"])
    raise SystemExit(0 if complete and not void and all(passed for _, passed, _ in results) else 1)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    for name in ("run", "lane", "check"):
        sub = commands.add_parser(name)
        sub.add_argument("--engine", choices=ENGINES, required=True)
        sub.add_argument("--out", type=Path, required=True)
        sub.add_argument("--hours", type=int, default=24)
        sub.add_argument("--hour-seconds", type=int, default=3600, help="seconds in one soak hour")
        sub.add_argument("--seed", type=int, default=1)
        sub.add_argument("--schedulers", type=int, default=4)
        if name == "run":
            sub.add_argument("--nera", type=Path, required=True, help="pinned native compiler")
        if name == "lane":
            sub.add_argument("--lane", choices=("service", "restart"), required=True)
            sub.add_argument("--work", required=True)
            sub.add_argument("--variants", required=True)
        if name == "check":
            sub.add_argument("--fuzz-summary", type=Path, help="fuzz-summary.json written by check_echo_fuzz.py")
    args = parser.parse_args()
    {"run": run_command, "lane": lane_main, "check": check_command}[args.command](args)


if __name__ == "__main__":
    main()
