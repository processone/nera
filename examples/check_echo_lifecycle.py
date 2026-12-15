"""Local stop and fault cases for check_echo_gate.py (NERA-538, part 3)."""

import array
from collections import Counter
from contextlib import ExitStack
import fcntl
import os
from pathlib import Path
import random
import socket
import struct
import subprocess
import tempfile
import termios
import time

from check_echo_gate import client, emit, end_stream, exchange, read_exact, require, socket_fds, TIMEOUT

DRAIN_MS = 200
CUTOFF_JITTER_MS = 25
REBIND_MS = 150
# Use position-sensitive data, so an exact prefix also detects dropped or repeated chunks.
PAYLOAD = random.Random(4000).randbytes(8 * 1024 * 1024)


class ListenerBusy(AssertionError):
    pass


class Driver:
    def __init__(self, process, log, work):
        self.process = process
        self.log = log
        self.command = work / "lifecycle-command"
        self.pending = work / "lifecycle-command.pending"

    def line(self, marker):
        deadline = time.monotonic() + TIMEOUT
        while time.monotonic() < deadline:
            offset = self.log.tell()
            line = self.log.readline()
            if line.endswith(b"\n"):
                words = line.decode(errors="replace").split()
                if words and words[0] == marker:
                    return words[1:]
                if marker == "started" and words and words[0] == "server_down":
                    if words[1] == "{listen_failed,eaddrinuse}":
                        raise ListenerBusy("same-port bind failed: eaddrinuse")
                    raise AssertionError(f"server exited before listening: {' '.join(words[1:])}")
            else:
                require(self.process.poll() is None, f"driver exited while waiting for {marker}")
                self.log.seek(offset)
                time.sleep(0.001)
        raise AssertionError(f"missing driver marker: {marker}")

    def send(self, command):
        self.pending.write_text(command)
        self.pending.rename(self.command)

    def call(self, command, marker):
        self.send(command)
        return self.line(marker)

    def accept(self, sock):
        sock.settimeout(TIMEOUT)
        sock.connect(("127.0.0.1", 4000))
        self.line("worker")
        return sock

    def fds(self):
        return socket_fds(self.process.pid)

    def returned_to(self, baseline):
        deadline = time.monotonic() + 1
        while True:
            actual = self.fds()
            if actual == baseline:
                return actual
            require(time.monotonic() < deadline, f"socket FDs: {baseline} -> {actual}")
            time.sleep(0.002)

    def state(self):
        acceptor, worker, phase, admitted = self.call("state", "state")
        return acceptor, worker, phase, int(admitted)

    def waiting_read(self, admitted_bytes=None):
        deadline = time.monotonic() + TIMEOUT
        while True:
            acceptor, worker, phase, admitted = self.state()
            if (acceptor, worker, phase) == ("socket_io", "socket_io", "reading") and (
                    admitted_bytes is None or admitted == admitted_bytes):
                return
            require(time.monotonic() < deadline, f"pending accept/read not observed: {acceptor} {worker} {phase}")

    def finish_stop(self, result):
        reason, actual, elapsed, cutoff, late_workers = self.line("server_down")
        late_workers = int(late_workers)
        require(late_workers == 0, f"service admitted {late_workers} worker(s) after local stop")
        require((reason, actual) == ("normal", result), f"stop returned {reason} {actual}")
        elapsed = int(elapsed)
        require(0 <= elapsed <= DRAIN_MS + 300, f"normal exit took {elapsed} ms")
        if result == "deadline":
            cutoff = int(cutoff)
            require(DRAIN_MS - 1 <= cutoff <= DRAIN_MS + CUTOFF_JITTER_MS,
                    f"stalled send abandoned at {cutoff} ms, expected {DRAIN_MS} ms")
        else:
            require(cutoff == "none", "stop aborted its sockets at the cutoff")
        return elapsed, cutoff, late_workers


def probe_listener(sock):
    sock.settimeout(TIMEOUT)
    try:
        sock.connect(("127.0.0.1", 4000))
    except ConnectionRefusedError:
        return "refused", False
    except ConnectionResetError:
        return "reset", False
    try:
        sock.sendall(b"post-stop connection must not echo\x00")
    except ConnectionResetError:
        return "connected", True
    except BrokenPipeError:
        pass
    return "connected", False


def probe_no_output(sock, write_reset):
    try:
        reply = sock.recv(1)
    except ConnectionResetError:
        return "reset"
    require(reply == b"", "stopping service produced output on a new socket")
    # The write may already have consumed the reset, leaving recv to report EOF.
    return "reset" if write_reset else "eof"


def pressure(driver, sock):
    deadline = time.monotonic() + TIMEOUT
    payload = memoryview(PAYLOAD)
    sock.setblocking(False)
    sent = 0
    stable_at = None
    while time.monotonic() < deadline:
        try:
            sent += sock.send(payload[sent:])
            stable_at = None
            require(sent < len(payload), "test stream did not create backpressure")
        except BlockingIOError:
            acceptor, worker, phase, admitted = driver.state()
            if (acceptor, worker, phase) == ("socket_io", "socket_io", "sending"):
                if (sent, admitted) == stable_at:
                    sock.settimeout(TIMEOUT)
                    return admitted
                stable_at = (sent, admitted)
            else:
                stable_at = None
    raise AssertionError(f"pending TCP send not observed after writing {sent} bytes")


def restart(driver, payload):
    start = time.monotonic()
    busy = 0
    while True:
        try:
            driver.call("start", "started")
            bound_ms = (time.monotonic() - start) * 1000
            break
        except ListenerBusy:
            busy += 1
            require((time.monotonic() - start) * 1000 < REBIND_MS,
                    f"listener still owns the port after {REBIND_MS} ms")
    require(bound_ms <= REBIND_MS, f"rebind took {bound_ms:.1f} ms")
    with socket.socket() as sock:
        driver.accept(sock)
        exchange(sock, payload)
        end_stream(sock)
    return busy, bound_ms


def worker_batch(driver, engine, trials, pending):
    driver.call("start", "started")
    with driver.accept(socket.socket()) as healthy:
        exchange(healthy, b"healthy before worker loss\x00")
        baseline = driver.fds()
        for trial in range(trials):
            with socket.socket() as victim:
                if pending == "send":
                    victim.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 32768)
                driver.accept(victim)
                if pending == "send":
                    pressure(driver, victim)
                else:
                    exchange(victim, b"victim" + trial.to_bytes(4, "big"))
                    driver.waiting_read()
                require(driver.call("kill-worker", "worker_down") == ["killed"], "worker did not die")
                driver.returned_to(baseline)
                if pending == "receive":
                    require(victim.recv(1) == b"", "killed worker did not close its socket")
            exchange(healthy, b"same connection after worker loss\xff" + trial.to_bytes(4, "big"))
        after = driver.returned_to(baseline)
        with driver.accept(socket.socket()) as replacement:
            exchange(replacement, b"new connection after worker loss\x00\xff")
            end_stream(replacement)
        end_stream(healthy)
    driver.call("stop", "stopping")
    driver.finish_stop("drained")
    emit(engine=engine, case=f"worker_loss_during_{pending}", trials=trials, healthy_replies=trials,
         new_connection=True, before=baseline, after=after, fd_delta=after - baseline)


def queued_output(driver, sock, size=512 * 1024):
    sock.sendall(memoryview(PAYLOAD)[:size])
    driver.waiting_read(admitted_bytes=size)
    readable = array.array("i", [0])
    fcntl.ioctl(sock, termios.FIONREAD, readable)
    require(0 < readable[0] < size, "warm read must still have admitted output in flight")
    return size


def stop_batch(driver, engine, trials, baseline, case):
    exit_times = []
    cutoffs = []
    drained_bytes = []
    driver_backlogs = []
    first_probes = Counter()
    connected_probes = Counter()
    application_accepts = first_bind_busy = 0
    rebind_times = []
    result = {"drain": "drained", "warm_read_drain": "drained",
              "drain_deadline": "deadline", "drain_interrupted": "interrupted",
              "drain_reset": "peer_reset", "warm_read_reset": "peer_reset",
              "warm_quiet_drain": "drained", "warm_driver_deadline": "deadline",
              "warm_paused_deadline": "deadline", "warm_queued_deadline": "deadline"}[case]
    for trial in range(trials):
        driver.call("start", "started")
        with socket.socket() as idle, socket.socket() as sock, socket.socket() as stop_probe:
            driver.accept(idle)
            driver.waiting_read()
            sock.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 32768)
            # Saturate the server's output without putting megabytes of extra input
            # behind the cooperative client's delayed reads.
            sock.setsockopt(socket.SOL_SOCKET, socket.SO_SNDBUF, 32768)
            driver.accept(sock)
            warm = case.startswith("warm_")
            if case in ("warm_driver_deadline", "warm_paused_deadline", "warm_queued_deadline"):
                driver.call("limit-driver-buffer", "driver_buffer_limited")
                in_flight = queued_output(driver, sock, size=128 * 1024)
                (backlog,) = driver.call("driver-backlog", "driver_backlog")
                require(int(backlog) > 0, "parked reader has no pending inet driver output")
                driver_backlogs.append(int(backlog))
            else:
                in_flight = queued_output(driver, sock) if warm else pressure(driver, sock)
            phase, admitted = driver.call("stop", "stopping")
            admitted = int(admitted)
            require(phase == ("reading" if warm else "sending") and admitted >= in_flight > 0,
                    "stop did not see the expected I/O phase with admitted output")
            if case == "warm_read_drain":
                sock.sendall(b"input past the local stop must not echo\x00")
            first_probe, write_reset = probe_listener(stop_probe)
            first_probes[first_probe] += 1
            require(idle.recv(1) == b"", "pending read did not wake on stop")
            if result == "drained":
                read_exact(sock, memoryview(PAYLOAD)[:admitted])
                require(sock.recv(1) == b"", "stop echoed input that was not admitted")
                drained_bytes.append(admitted)
            elif result == "interrupted":
                require(driver.call("kill-worker", "worker_down") == ["killed"], "worker did not die in drain")
            elif result == "peer_reset":
                sock.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
                sock.close()
            if case == "warm_paused_deadline":
                driver.call("pause-stop", "stop_paused")
                try:
                    driver.returned_to(baseline)
                finally:
                    driver.call("resume-stop", "stop_resumed")
            if case == "warm_queued_deadline":
                driver.call(f"pause-owner:{DRAIN_MS}", "owner_paused")
                driver.line("owner_resumed_with_close_queued")
            elapsed, cutoff, late_workers = driver.finish_stop(result)
            application_accepts += late_workers
            exit_times.append(elapsed)
            if result == "deadline":
                cutoffs.append(cutoff)
            busy, elapsed = restart(driver, b"same port after stop\x00" + trial.to_bytes(4, "big"))
            first_bind_busy += bool(busy)
            rebind_times.append(elapsed)
            if first_probe == "connected":
                connected_probes[probe_no_output(stop_probe, write_reset)] += 1
        driver.call("stop", "stopping")
        driver.finish_stop("drained")
        driver.returned_to(baseline)
    emit(engine=engine, case=case, trials=trials, stop_result=result,
         max_exit_ms=max(exit_times), min_cutoff_ms=min(cutoffs, default=None),
         max_cutoff_ms=max(cutoffs, default=None), min_exact_output_bytes=min(drained_bytes, default=0),
         post_stop_exact_replies=trials, application_accepts_after_stop=application_accepts,
         first_probe_refused=first_probes["refused"], first_probe_reset=first_probes["reset"],
         first_probe_connected=first_probes["connected"], connected_probe_eof=connected_probes["eof"],
         connected_probe_reset=connected_probes["reset"], first_bind_busy=first_bind_busy,
         max_rebind_ms=round(max(rebind_times), 1),
         min_driver_backlog=min(driver_backlogs, default=None), idle_eof=trials, fd_delta=0, normal_exits=trials)


def bounded_admission_batch(driver, engine, trials, baseline):
    peers_per_trial = 4
    for _ in range(trials):
        driver.call("start", "started")
        driver.call("pause-admission", "admission_paused")
        with ExitStack() as peers:
            try:
                sockets = [peers.enter_context(client()) for _ in range(peers_per_trial)]
                deadline = time.monotonic() + TIMEOUT
                while True:
                    acceptor_state = driver.call("admission-state", "admission_state")
                    accepted = driver.fds() - baseline - 1
                    require(accepted <= 1, f"admission retained more than one accepted socket: {accepted}")
                    if acceptor_state == ["mailbox"] and accepted == 1:
                        break
                    require(time.monotonic() < deadline, "acceptor did not park with one pending socket")
            finally:
                driver.call("resume-stop", "stop_resumed")
            for i, peer in enumerate(sockets):
                exchange(peer, b"echo after admission resumes\x00" + bytes([i]))
                end_stream(peer)
        driver.call("stop", "stopping")
        driver.finish_stop("drained")
        driver.returned_to(baseline)
    emit(engine=engine, case="bounded_admission", trials=trials, pending_accepted=1,
         exact_replies=trials * peers_per_trial, fd_delta=0)


def crash_batch(driver, engine, trials, baseline):
    first_bind_busy = 0
    rebind_times = []
    for trial in range(trials):
        driver.call("start", "started")
        with socket.socket() as idle, socket.socket() as stalled:
            driver.accept(idle)
            exchange(idle, b"connection before crash\xff")
            driver.waiting_read()
            stalled.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 32768)
            driver.accept(stalled)
            pressure(driver, stalled)
            reason, result, _, _, _ = driver.call("crash", "server_down")
            require((reason, result) == ("killed", "crashed"), "crash was not separate from orderly stop")
            busy, elapsed = restart(driver, b"same port after crash\xff" + trial.to_bytes(4, "big"))
            first_bind_busy += bool(busy)
            rebind_times.append(elapsed)
            require(idle.recv(1) == b"", "crashed listener left its idle worker socket open")
            driver.call("stop", "stopping")
            driver.finish_stop("drained")
            driver.returned_to(baseline)
    emit(engine=engine, case="restart_after_crash", trials=trials, exact_replies=trials,
         first_bind_busy=first_bind_busy, max_rebind_ms=round(max(rebind_times), 1),
         stalled_peer_open_at_fd_check=True, fd_delta=0)


def lifecycle(engine, command, work: Path, env, trials):
    with tempfile.TemporaryFile(dir=work) as log:
        # The reader needs an independent offset from the writer inherited by the fixture.
        with open(f"/proc/self/fd/{log.fileno()}", "rb") as reader:
            proc = subprocess.Popen(command, cwd=work, env=env, stdout=log, stderr=log)
            try:
                driver = Driver(proc, reader, work)
                driver.line("lifecycle_ready")
                baseline = driver.fds()
                worker_batch(driver, engine, trials, pending="receive")
                driver.returned_to(baseline)
                worker_batch(driver, engine, trials, pending="send")
                driver.returned_to(baseline)
                for case in ("drain", "warm_read_drain", "warm_quiet_drain", "drain_deadline",
                         "drain_interrupted", "drain_reset", "warm_read_reset"):
                    stop_batch(driver, engine, trials, baseline, case)
                if engine == "beam":
                    stop_batch(driver, engine, trials, baseline, "warm_driver_deadline")
                    stop_batch(driver, engine, trials, baseline, "warm_paused_deadline")
                    stop_batch(driver, engine, trials, baseline, "warm_queued_deadline")
                    bounded_admission_batch(driver, engine, trials, baseline)
                crash_batch(driver, engine, trials, baseline)
                driver.call("finish", "echo_lifecycle_complete")
                require(proc.wait(timeout=TIMEOUT) == 0, "fixture did not exit normally")
                emit(engine=engine, result="echo_lifecycle_complete")
            except Exception:
                reader.seek(0, os.SEEK_END)
                reader.seek(max(0, reader.tell() - 6000))
                print(reader.read().decode(errors="replace"), flush=True)
                raise
            finally:
                if proc.poll() is None:
                    proc.kill()
                proc.wait(timeout=5)
