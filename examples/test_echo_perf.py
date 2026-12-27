"""Tests for check_echo_perf.py.

`echo_perf_fixtures/macos-nera-run.json` holds real readings of Nera's service in the macOS arm64 rehearsal,
at `--seconds 10`: the load phase's echoes (every 200th ordinary echo, every 20th short-lived and burst
connection, and the last burst connection to close) and every 0.25 s sample of the service process over the
whole run. The live tests drive the BEAM echo service and need Erlang/OTP. Run with
`python3 -m unittest discover -s examples -p 'test_echo_*.py'`.
"""

import asyncio
import contextlib
import json
import os
from pathlib import Path
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest

import check_echo_fuzz as fuzz
import check_echo_perf as perf

RUN = json.loads(Path(__file__).with_name("echo_perf_fixtures").joinpath("macos-nera-run.json").read_text())


def subset(record, expected):
    return {name: record.get(name) for name in expected}


class Windows(unittest.TestCase):
    # Intent: NERA-731 records throughput, p50 and p99 latency, and steady and peak RSS and CPU, under ordinary
    # load and a burst; checked on real rehearsal readings.
    def test_percentiles_are_nearest_rank_in_milliseconds(self):
        latencies = [row[1] for row in RUN["load"]["ordinary"]]
        self.assertEqual(perf.latency_stats(latencies), {"count": 701, "p50_ms": 0.127, "p99_ms": 0.681,
                                                         "max_ms": 5.513})

    def test_the_load_phase_splits_into_ordinary_burst_and_settle_windows(self):
        windows = perf.load_windows(RUN["load"], [], RUN["seconds"])
        # Ordinary echoes and short-lived connections that started in the first 10 s.
        expected = {"count": 100, "echoes_per_s": 10.0, "mib_per_s": 0.013, "p50_ms": 0.112, "p99_ms": 4.3,
                    "connection_count": 50, "connection_p50_ms": 0.405, "connection_p99_ms": 5.318}
        self.assertEqual(subset(windows["ordinary"], expected), expected)
        # The burst runs from 10 s to its last close at 49.992 s; ordinary echoes in that span are its own.
        expected = {"connections": 51, "seconds": 39.992, "echo_seconds": 9.621, "count": 50, "p50_ms": 0.666,
                    "p99_ms": 1.862, "ordinary_count": 397, "ordinary_p99_ms": 0.504}
        self.assertEqual(subset(windows["burst"], expected), expected)
        # The settle window is the 10 s from 60 s, 50 s after the burst started.
        expected = {"count": 100, "echoes_per_s": 10.0, "mib_per_s": 0.015, "p99_ms": 0.768}
        self.assertEqual(subset(windows["settle"], expected), expected)

    def test_cpu_and_steady_and_peak_memory_of_a_window(self):
        # Steady memory is the median of the window's second half; the burst's connections hold ~190 MiB.
        self.assertEqual(perf.window_readings(RUN["samples"], 21, 61),
                         {"cpu_cores": 0.151, "rss_steady_mib": 187.6, "rss_peak_mib": 189.8})
        self.assertEqual(perf.window_readings(RUN["samples"], 71, 81),
                         {"cpu_cores": 0.144, "rss_steady_mib": 28.3, "rss_peak_mib": 29.0})

    def test_a_window_with_one_sample_has_no_readings_rather_than_zero(self):
        self.assertEqual(perf.window_readings(RUN["samples"], 21.0, 21.1), {})


class Voids(unittest.TestCase):
    # Intent: NERA-731 numbers from a run whose echoes failed or whose service died are not numbers of the service.
    def test_failed_clients_a_self_exit_or_a_short_burst_void_a_run(self):
        # A real rehearsal run's counters: 281 short-lived connects failed with EADDRNOTAVAIL on a shared host.
        counters = {"errors": 281, "errors_churn_OSError": 281, "late": 0, "wrong": 0}
        self.assertEqual(perf.void_reasons(counters, -signal.SIGKILL, 1000), ["errors=281"])
        clean = {"errors": 0, "late": 0, "wrong": 0}
        self.assertEqual(perf.void_reasons(clean, -signal.SIGKILL, 1000), [])
        self.assertEqual(perf.void_reasons(clean, 0, 999), ["service exited by itself with status 0",
                                                             "burst completed 999 of 1000 connections"])


class Readings(unittest.TestCase):
    # Intent: NERA-731 records the service's resident memory and CPU, sampled and at their lifetime peak.
    CHILD = """
import os, sys, time
block = bytes(range(256)) * (64 * 4096)
end = time.process_time() + 0.5
while time.process_time() < end:
    pass
used = os.times()
print(used.user + used.system, flush=True)
sys.stdin.read()
"""

    def test_a_process_that_writes_64_mib_and_spins_reads_that_memory_and_cpu(self):
        # The harness holds every echo of the runs so far while it starts the next service. On a GitHub-hosted
        # Linux runner, os.wait4 reported that memory as the service's peak: up to 701 MiB for a sampled 180 MiB.
        ballast = bytes(range(256)) * (256 * 4096)  # 256 MiB, held while the child starts
        child = subprocess.Popen([sys.executable, "-c", self.CHILD], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                 text=True)
        try:
            used = float(child.stdout.readline())
            reading = perf.process_reading(child.pid)
        finally:
            status, _, peak_kb = perf.reap(child)
            child.stdin.close()
            child.stdout.close()
        self.assertEqual(status, -signal.SIGKILL)
        self.assertGreaterEqual(reading["rss_kb"], 64 * 1024)
        self.assertLess(reading["rss_kb"], 192 * 1024)
        self.assertAlmostEqual(reading["cpu_s"], used, delta=0.05)
        self.assertGreaterEqual(peak_kb, 64 * 1024)
        self.assertLess(peak_kb, 192 * 1024)


@unittest.skipUnless(shutil.which("erl") and shutil.which("erlc"), "needs Erlang/OTP")
class LiveBeam(unittest.TestCase):
    # Intent: NERA-731 drives the echo service with load and measures it; here the BEAM service of a loopback-only
    # rehearsal copy, as on a macOS rehearsal host.
    @contextlib.contextmanager
    def service(self, source_text):
        with tempfile.TemporaryDirectory() as directory:
            folder = Path(directory)
            port = perf.free_port()
            (folder / fuzz.SOURCE.name).write_text(perf.rehearsal_source(fuzz.with_backlog(source_text), port))
            env = fuzz.clean_env(folder, 2)
            subprocess.run(["erlc", fuzz.SOURCE.name], cwd=folder, env=env, check=True, capture_output=True)
            service = perf.PipedService(fuzz.engine_command("beam", folder, 2, "wire"), folder, env)
            try:
                yield service, ("127.0.0.1", port)
            finally:
                service.stop()

    @staticmethod
    def spec(address, kind, seconds):
        return {"t0": time.monotonic() + 0.5, "address": list(address), "worker": 0, "workers": 1,
                "seconds": seconds, "burst_at": seconds, "kind": kind}

    def test_closed_loop_echoes_on_a_clean_service_give_throughput_and_cpu_per_echo(self):
        with self.service(fuzz.SOURCE.read_text()) as (service, address):
            sampler = perf.Sampler(service.proc.pid)
            sampler.start()
            spec = self.spec(address, "closed", 2.5)
            result = perf.Load(spec).run()
            sampler.stop()
        self.assertEqual(result["counters"], {"wrong": 0, "late": 0, "errors": 0})
        rows = result["latencies"]["closed"]
        self.assertEqual({size for _, _, size in rows}, {perf.THROUGHPUT_SIZE})
        window = perf.throughput_window(result["latencies"], perf.relative(sampler.samples, spec["t0"]), 2.5,
                                        [result["cpu_cores"]])
        counted = [row for row in rows if perf.RAMP_SECONDS <= row[0] < 2.5]
        self.assertEqual(window["echoes_per_s"], round(len(counted) / (2.5 - perf.RAMP_SECONDS), 1))
        self.assertGreater(window["cpu_cores"], 0)
        self.assertEqual(window["cpu_ms_per_1k"], round(window["cpu_cores"] * 1e6 / window["echoes_per_s"], 3))
        self.assertGreater(window["rss_peak_mib"], 0)

    def test_echoes_due_while_the_service_is_stopped_count_from_when_they_were_due(self):
        # One connection echoes every CONNECTIONS / ORDINARY_RATE = 32 ms; the service stops for 0.3 s at 0.5 s.
        with self.service(fuzz.SOURCE.read_text()) as (service, address):
            load = perf.Load(self.spec(address, "load", 1.5))

            def stall():
                time.sleep(load.t0 + 0.5 - time.monotonic())
                os.kill(service.proc.pid, signal.SIGSTOP)
                try:
                    time.sleep(0.3)
                finally:
                    os.kill(service.proc.pid, signal.SIGCONT)

            async def one_connection():
                reader, writer = await load.connect()
                await load.begin()
                await load.steady(0, reader, writer, load.t0 + 1.5)

            staller = threading.Thread(target=stall)
            staller.start()
            try:
                asyncio.run(one_connection())
            finally:
                staller.join()
        latencies = [row[1] for row in load.latencies["ordinary"]]
        self.assertGreaterEqual(max(latencies), 250_000)
        # Eight echoes fall due in [0.512 s, 0.736 s]; each waits until at least 0.8 s.
        self.assertGreaterEqual(sum(latency >= 50_000 for latency in latencies), 7)

    def test_a_service_that_drops_a_byte_is_counted_late_and_voids_the_run(self):
        original = perf.HANG_SECONDS
        perf.HANG_SECONDS = 1.0
        try:
            with self.service(fuzz.planted_source("drop_byte_on_4096_read")) as (_, address):
                result = perf.Load(self.spec(address, "closed", 1.0)).run()
        finally:
            perf.HANG_SECONDS = original
        # Every connection's fourth 1 KiB echo comes back one byte short.
        self.assertEqual(result["counters"], {"wrong": 0, "late": perf.CONNECTIONS, "errors": 0,
                                              "late_closed_TimeoutError": perf.CONNECTIONS})
        self.assertEqual(perf.void_reasons(result["counters"], -signal.SIGKILL, None), [f"late={perf.CONNECTIONS}"])

    def test_the_rehearsal_copy_listens_on_loopback_only(self):
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as route:
            try:
                route.connect(("192.0.2.1", 9))
            except OSError:
                self.skipTest("no route off the host, so no address other than loopback")
            other = route.getsockname()[0]
        with self.service(fuzz.SOURCE.read_text()) as (_, address):
            with socket.create_connection(address, timeout=2):
                pass
            with socket.socket() as probe:
                probe.settimeout(2)
                self.assertNotEqual(probe.connect_ex((other, address[1])), 0)


if __name__ == "__main__":
    unittest.main()
