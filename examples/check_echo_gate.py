#!/usr/bin/env python3
"""Exercise the shared echo example on isolated Linux loopback; see echo_gate.md."""

import argparse
import contextlib
import hashlib
import json
import os
from pathlib import Path
import platform
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import time

SOURCE = Path(__file__).with_name("echo_server.erl").resolve()
TRIALS = 100
TIMEOUT = 3
RUN_DEADLINE = 90
LIFECYCLE_TRIAL_BUDGET = 5
NETNS = Path("/proc/self/ns/net")
READY = b"Listening on port 4000\n"


def require(condition, detail):
    if not condition:
        raise AssertionError(detail)


def emit(**record):
    print(json.dumps(record, sort_keys=True), flush=True)


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


@contextlib.contextmanager
def listener(command, work, env):
    with tempfile.TemporaryFile(dir=work) as log:
        proc = subprocess.Popen(command, cwd=work, env=env, stdout=log, stderr=log)
        try:
            deadline = time.monotonic() + 5
            while True:
                output = os.pread(log.fileno(), 4096, 0)
                require(proc.poll() is None and time.monotonic() < deadline,
                        f"listener did not start: {output!r}")
                if READY in output:
                    break
                time.sleep(0.01)
            yield proc.pid
            require(proc.poll() is None, "listener exited unexpectedly")
        except Exception:
            print(os.pread(log.fileno(), 4096, 0).decode(errors="replace"), flush=True)
            raise
        finally:
            if proc.poll() is None:
                proc.kill()
            proc.wait(timeout=5)


def client():
    return socket.create_connection(("127.0.0.1", 4000), timeout=TIMEOUT)


def read_exact(sock, expected):
    reply = bytearray()
    while len(reply) < len(expected):
        chunk = sock.recv(len(expected) - len(reply))
        require(chunk, f"early EOF at byte {len(reply)} of {len(expected)}")
        reply.extend(chunk)
    require(reply == expected, f"wrong echo for {len(expected)} bytes")


def exchange(sock, payload):
    sock.sendall(payload)
    read_exact(sock, payload)


def end_stream(sock, expected=b""):
    sock.shutdown(socket.SHUT_WR)
    read_exact(sock, expected)
    require(sock.recv(1) == b"", "expected EOF without extra bytes")


def indexed_bytes(size, stream):
    # Each aligned word identifies both its stream and its position, including at 4 KiB boundaries.
    return b"".join(struct.pack("!I", (stream << 24) | offset)
                    for offset in range(0, size, 4))[:size]


def wire(engine):
    early = (b"\x00", b"\xff\r\n")
    trailing = (b"\x00echo", indexed_bytes(8448, 8))
    with client() as sock:
        for part in early:
            exchange(sock, part)
        for part in trailing:
            sock.sendall(part)
        end_stream(sock, b"".join(trailing))
    emit(engine=engine, case="fragmented", writes=len(early + trailing),
         exact_bytes=sum(map(len, early + trailing)), eof=True)

    with contextlib.ExitStack() as stack:
        clients = [stack.enter_context(client()) for _ in range(8)]
        payloads = [indexed_bytes(1263, index) for index in range(len(clients))]
        for sock, payload in zip(clients, payloads):
            sock.sendall(payload)
        for sock, payload in zip(clients, payloads):
            read_exact(sock, payload)
        for sock in clients:
            end_stream(sock)
    emit(engine=engine, case="concurrent", clients=len(clients), exact_bytes=sum(map(len, payloads)), eof=True)

    with client() as idle, client() as live:
        exchange(idle, b"before idle\x00")
        idle.settimeout(0.1)
        try:
            unexpected = idle.recv(1)
        except TimeoutError:
            pass
        else:
            raise AssertionError(f"idle connection should remain quiet and open, got {unexpected!r}")
        exchange(live, b"other client\xff")
        idle.settimeout(TIMEOUT)
        exchange(idle, b"after idle\xff")
        end_stream(live)
        end_stream(idle)
    emit(engine=engine, case="idle_resumption", idle_check_ms=100, other_client=True, exact_reply=True)


def socket_fds(pid):
    count = 0
    for fd in Path(f"/proc/{pid}/fd").iterdir():
        try:
            count += os.readlink(fd).startswith("socket:[")
        except FileNotFoundError:
            continue
    return count


def churn(engine, pid, reset, expected_delta=0):
    with client() as healthy:
        exchange(healthy, b"healthy before churn\x00")
        before = socket_fds(pid)
        require(before >= 2, "baseline must include the listener and healthy socket")
        for trial in range(TRIALS):
            with client() as sock:
                payload = struct.pack("!I", trial) + b"\x00\xffloopback echo check"
                if reset:
                    exchange(sock, payload)
                    sock.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
                else:
                    sock.sendall(payload)
                    end_stream(sock, payload)
        # Match the one-second observation window of the original reset retest.
        time.sleep(1)
        after = socket_fds(pid)
        exchange(healthy, b"same connection after churn\xff")
        with client() as replacement:
            exchange(replacement, b"replacement connection\x00\xff")
            end_stream(replacement)
        end_stream(healthy)
    delta = after - before
    emit(engine=engine, case="reset" if reset else "half_close", trials=TRIALS,
         exact_replies=TRIALS, before=before, after_at_one_second=after, delta=delta,
         healthy_client=True, replacement_client=True)
    require(delta == expected_delta, f"{engine}: socket FD delta {delta}, expected {expected_delta}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--nera", required=True, type=Path, help="pinned native compiler")
    parser.add_argument("--nera-reset-delta", type=int, default=0,
                        help="expected Nera socket FD delta after 100 resets (default: 0)")
    parser.add_argument("--lifecycle-trials", type=int, default=0, metavar="N",
                        help="also run N trials of each local lifecycle fault per engine")
    parser.add_argument("--schedulers", type=int, default=2, choices=(1, 2),
                        help="use this scheduler count on both engines")
    parser.add_argument("--inside", nargs=2, metavar=("WORK", "PARENT_NETNS"), help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.lifecycle_trials < 0:
        parser.error("--lifecycle-trials must be nonnegative")
    require((platform.system(), platform.machine()) == ("Linux", "x86_64"), "requires Linux x86-64")
    compiler = args.nera.resolve(strict=True)
    if args.inside:
        work, parent_netns = args.inside
        require(str(NETNS.readlink()) != parent_netns, "probe did not enter a new network namespace")
        require({name for _, name in socket.if_nameindex()} == {"lo"},
                "requires a private network namespace with loopback only")
        probe(Path(work), compiler, args.nera_reset_delta, args.lifecycle_trials, args.schedulers)
        return

    proc = None
    cancelled = False

    def stop_worker():
        if proc is not None and proc.returncode is None:
            with contextlib.suppress(ProcessLookupError):
                os.killpg(proc.pid, signal.SIGKILL)

    def cancel(_signum, _frame):
        nonlocal cancelled
        cancelled = True
        stop_worker()

    signal.signal(signal.SIGTERM, cancel)
    # Keep temporary-file cleanup outside the process group that the deadline can kill.
    with tempfile.TemporaryDirectory(prefix="echo-gate-") as work:
        command = ["unshare", "-Urn", "sh", "-ec", 'ip link set lo up; exec "$@"', "sh",
                   sys.executable, str(Path(__file__).resolve()), "--inside", work, str(NETNS.readlink()),
                   "--nera", str(compiler), "--nera-reset-delta", str(args.nera_reset_delta),
                   "--lifecycle-trials", str(args.lifecycle_trials), "--schedulers", str(args.schedulers)]
        proc = subprocess.Popen(command, start_new_session=True)
        # SIGTERM can arrive before Popen returns ownership of the new group.
        if cancelled:
            stop_worker()
        deadline = RUN_DEADLINE + args.lifecycle_trials * LIFECYCLE_TRIAL_BUDGET
        try:
            status = proc.wait(timeout=deadline)
        except subprocess.TimeoutExpired:
            print(f"echo gate exceeded its {deadline}-second deadline", file=sys.stderr)
            status = 124
        finally:
            stop_worker()
            proc.wait()
    raise SystemExit(128 + signal.SIGTERM if cancelled else status)


def probe(work, compiler, nera_reset_delta, lifecycle_trials, schedulers):
    env = {k: v for k, v in os.environ.items() if not k.startswith("ERL_")}
    env.update(HOME=str(work), ERL_CRASH_DUMP_SECONDS="0", NERA_SCHEDULERS=str(schedulers))
    source = work / SOURCE.name
    source.write_bytes(SOURCE.read_bytes())
    erl = ["erl", "+S", f"{schedulers}:{schedulers}", "+A", "1", "-noshell", "-pa", str(work)]
    otp = subprocess.check_output(erl + ["-eval", """
        Root = code:root_dir(),
        Release = erlang:system_info(otp_release),
        {ok, Version} = file:read_file(filename:join([Root, "releases", Release, "OTP_VERSION"])),
        {ok, L} = gen_tcp:listen(0, [binary, {active, false}, {packet, raw}]),
        true = is_port(L),
        ok = gen_tcp:close(L),
        {ok, echo_server} = compile:file("echo_server.erl"),
        io:format("~s ~s inet~n", [string:trim(Version), erlang:system_info(version)]),
        halt().
    """], cwd=work, env=env, text=True).strip()
    require(otp == "27.3.4.6 15.2.7.4 inet", f"wrong OTP/ERTS/backend: {otp}")
    native = work / "echo_server"
    subprocess.run([str(compiler), "build", str(source), "-j", "1", "-e", "echo_server:start",
                    "-o", str(native)], cwd=work, env=env, check=True)
    beam = work / "echo_server.beam"
    emit(platform=platform.machine(), kernel=platform.release(), otp_erts_backend=otp,
         schedulers=schedulers, source_sha256=digest(source), compiler_sha256=digest(compiler),
         beam_sha256=digest(beam), native_sha256=digest(native))
    for engine, command, delta in (
        ("beam", erl + ["-eval", "echo_server:start()."], 0),
        ("nera", [str(native)], nera_reset_delta),
    ):
        with listener(command, work, env):
            wire(engine)
        with listener(command, work, env) as pid:
            churn(engine, pid, reset=False, expected_delta=0)
        with listener(command, work, env) as pid:
            churn(engine, pid, reset=True, expected_delta=delta)
        emit(engine=engine, result="echo_gate_complete")
    if lifecycle_trials:
        from check_echo_lifecycle import lifecycle

        fixture = work / "echo_lifecycle_fixture.erl"
        fixture.write_bytes(SOURCE.with_name(fixture.name).read_bytes())
        subprocess.run(["erlc", str(fixture)], cwd=work, env={**env, "ERL_FLAGS": "+S 1:1"}, check=True)
        executable = work / "echo_lifecycle_fixture"
        subprocess.run([str(compiler), "build", str(source), str(fixture), "-j", "1",
                        "-e", "echo_lifecycle_fixture:run", "-o", str(executable)], cwd=work, env=env, check=True)
        emit(fixture_sha256=digest(fixture), native_fixture_sha256=digest(executable),
             beam_fixture_sha256=digest(fixture.with_suffix(".beam")))
        lifecycle("beam", erl + ["-eval", "ok = echo_lifecycle_fixture:run(), halt()."], work, env, lifecycle_trials)
        lifecycle("nera", [str(executable)], work, env, lifecycle_trials)


if __name__ == "__main__":
    main()
