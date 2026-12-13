"""Local stop and fault cases for check_echo_gate.py (NERA-538, part 3)."""

import contextlib
import os
from pathlib import Path
import random
import socket
import subprocess
import tempfile
import time

from check_echo_gate import client, emit, end_stream, exchange, read_exact, require, socket_fds, TIMEOUT

DRAIN_MS = 200
# Use position-sensitive data, so an exact prefix also detects dropped or repeated chunks.
PAYLOAD = random.Random(4000).randbytes(8 * 1024 * 1024)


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

    def waiting_read(self):
        deadline = time.monotonic() + TIMEOUT
        while True:
            acceptor, worker, phase, _ = self.state()
            if (acceptor, worker, phase) == ("waiting", "waiting", "reading"):
                return
            require(time.monotonic() < deadline, f"pending accept/read not observed: {acceptor} {worker} {phase}")

    def finish_stop(self, result):
        reason, actual, elapsed = self.line("server_down")
        require((reason, actual) == ("normal", result), f"stop returned {reason} {actual}")
        elapsed = int(elapsed)
        require(0 <= elapsed <= DRAIN_MS + 300, f"stop exceeded deadline allowance: {elapsed} ms")
        if result == "deadline":
            require(elapsed >= DRAIN_MS - 1, f"deadline expired early: {elapsed} ms")
        else:
            require(elapsed < DRAIN_MS, f"drain did not complete before deadline: {elapsed} ms")
        return elapsed


def refused():
    try:
        with client():
            raise AssertionError("listener accepted a new connection after stop")
    except ConnectionRefusedError:
        pass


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
            if acceptor == "waiting" and worker in ("waiting", "suspended") and phase == "sending":
                if (sent, admitted) == stable_at:
                    sock.settimeout(TIMEOUT)
                    return admitted
                stable_at = (sent, admitted)
            else:
                stable_at = None
    raise AssertionError(f"pending TCP send not observed after writing {sent} bytes")


def restart(driver, payload):
    driver.call("start", "started")
    with driver.accept(socket.socket()) as sock:
        exchange(sock, payload)
        end_stream(sock)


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


def stop_batch(driver, engine, trials, baseline, drain):
    times = []
    drained_bytes = []
    for trial in range(trials):
        driver.call("start", "started")
        with driver.accept(socket.socket()) as idle, contextlib.ExitStack() as stack:
            exchange(idle, b"idle before stop\x00")
            driver.waiting_read()
            sock = stack.enter_context(socket.socket())
            sock.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 32768)
            driver.accept(sock)
            blocked_bytes = pressure(driver, sock)
            phase, admitted = driver.call("stop", "stopping")
            admitted = int(admitted)
            require(phase == "sending" and admitted >= blocked_bytes > 0,
                    "stop did not see a pending send with admitted output")
            sock.shutdown(socket.SHUT_WR)
            refused()
            require(idle.recv(1) == b"", "pending read did not wake on stop")
            if drain:
                read_exact(sock, memoryview(PAYLOAD)[:admitted])
                require(sock.recv(1) == b"", "stop echoed input that was not admitted")
                drained_bytes.append(admitted)
            times.append(driver.finish_stop("drained" if drain else "deadline"))
            driver.returned_to(baseline)
        restart(driver, b"same port after stop\x00" + trial.to_bytes(4, "big"))
        driver.call("stop", "stopping")
        driver.finish_stop("drained")
        driver.returned_to(baseline)
    emit(engine=engine, case="drain" if drain else "drain_deadline", trials=trials,
         min_ms=min(times), max_ms=max(times), min_exact_output_bytes=min(drained_bytes, default=0),
         post_stop_exact_replies=trials, accept_refused=trials, idle_eof=trials, fd_delta=0, normal_exits=trials)


def crash_batch(driver, engine, trials, baseline):
    for trial in range(trials):
        driver.call("start", "started")
        with driver.accept(socket.socket()) as sock:
            exchange(sock, b"connection before crash\xff")
            driver.waiting_read()
            reason, result, _ = driver.call("crash", "server_down")
            require((reason, result) == ("killed", "crashed"), "crash was not separate from orderly stop")
            require(sock.recv(1) == b"", "crashed listener left its worker socket open")
            driver.returned_to(baseline)
        restart(driver, b"same port after crash\xff" + trial.to_bytes(4, "big"))
        driver.call("stop", "stopping")
        driver.finish_stop("drained")
        driver.returned_to(baseline)
    emit(engine=engine, case="restart_after_crash", trials=trials, exact_replies=trials, fd_delta=0)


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
                stop_batch(driver, engine, trials, baseline, drain=True)
                stop_batch(driver, engine, trials, baseline, drain=False)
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
