#!/usr/bin/env python3
"""Differential fuzz of the echo example on BEAM and Nera; see the reliability gate in echo_gate.md."""

import argparse
import concurrent.futures
import contextlib
import functools
import json
import math
import os
from pathlib import Path
import platform
import random
import re
import resource
import select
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

from check_echo_gate import READY, SOURCE, TIMEOUT, digest, emit, indexed_bytes, require, socket_fds
from check_echo_lifecycle import Driver, ListenerBusy, restart

ADDRESS = ("127.0.0.1", 4000)
STALL_SECONDS = 5
SETTLE_SECONDS = 1
SCENARIO_DEADLINE = 120
# A fixture boots slowly under netem on BEAM (5.2 s seen against Gate 1's 3 s marker deadline), so boots wait on their own clock.
BOOT_SECONDS = 30
# After a rule miss, how long the harness keeps watching to record whether the miss clears by itself.
LATE_SECONDS = 10
# Under netem loss, the longest the harness waits for TCP to resend a dropped SYN, SYN-ACK, ACK, segment or
# FIN: three resends at Linux's 1 s initial timeout take 1 + 2 + 4 s, and two after the 3 s fallback 3 + 6 s.
RECOVERY_SECONDS = 10
# After a no_stall miss, how long the harness keeps reading the stalled connection to see whether the missing bytes arrive.
STALL_WATCH_SECONDS = 30
# Test-only: multiplies every netem scenario's loss, to check the harness at a harsher loss than its seeds draw.
LOSS_SCALE_ENV = "NERA_TEST_LOSS_SCALE"
LISTEN_BACKLOG = 1024
READY_MARKER = "lifecycle_ready"
# One-sided Fisher exact limit for calling a rare outcome a difference between engines.
RATE_ALPHA = 0.01
LOW_NOFILE = 64
RERUNS = 20
SHRINK_RUNS = 5
SHRINK_NEEDED = 3
SHRINK_ATTEMPTS = 80
SHRINK_SECONDS = 600
PLANTED_SEED_LIMIT = 2000
EXPECTED_OTP = "27.3.4.6 15.2.7.4 inet"
FIXTURE = SOURCE.with_name("echo_lifecycle_fixture.erl")
ENGINES = ("beam", "nera")
RULES = ("exact_prefix", "half_close_complete", "no_stall", "sockets_baseline", "service_up", "harness_error")
SPECIAL = (b"\x00\xff\r\n", b"\r\n\x00\xff", b"\xff\x00\xff\r")
PAYLOADS = (0, 1, 2, 3, 5, 8, 13, 16, 1263, 4095, 4096, 4097, 8448, 65536, 262144, 1048576)
SMALL_PAYLOADS = PAYLOADS[:9]

# Each planted bug is a list of (pattern, replacement) edits of echo_server.erl made on a scratch copy.
# BEAM closes a connection by itself when the peer closes or resets it (exit_on_close defaults to true),
# which hides a server that forgets to close; the two close bugs therefore also turn that option off,
# and Nera, which ignores the option, is unaffected. The byte-drop bug counts the stream's own bytes
# because how many bytes one read returns depends on the engine and on timing.
EXIT_ON_CLOSE_OFF = ("{show_econnreset, true}", "{show_econnreset, true},\n            {exit_on_close, false}")
PLANTED_BUGS = {
    "drop_byte_on_4096_read": [
        ("send_echo -> send_echo(Sock, Data, Server);",
         "send_echo -> send_echo(Sock, planted_drop_4096th_byte(Data), Server);"),
        ("\nsend_echo(Sock, Data, Server) ->",
         "\nplanted_drop_4096th_byte(Data) ->\n"
         "    Seen = case get(planted_seen) of undefined -> 0; N -> N end,\n"
         "    Total = Seen + byte_size(Data),\n"
         "    put(planted_seen, Total),\n"
         "    case Seen < 4096 andalso Total >= 4096 of\n"
         "        true ->\n"
         "            Before = 4095 - Seen,\n"
         "            After = Total - 4096,\n"
         "            <<(binary:part(Data, 0, Before))/binary, (binary:part(Data, Before + 1, After))/binary>>;\n"
         "        false -> Data\n"
         "    end.\n\nsend_echo(Sock, Data, Server) ->"),
    ],
    "no_close_after_peer_reset": [
        ("_ -> Owner ! {abort, Sock}\n    end,",
         "{echo_receive_failed, econnreset} -> ok;\n        {echo_send_failed, econnreset} -> ok;\n"
         "        _ -> Owner ! {abort, Sock}\n    end,"),
        EXIT_ON_CLOSE_OFF,
    ],
    "no_close_after_half_close": [
        ("normal -> Owner ! {close, Sock};", "normal -> ok;"),
        EXIT_ON_CLOSE_OFF,
    ],
}

# The per-engine rules each planted bug must break, and the unplanted build must not on that seed.
# A dropped byte shows as a wrong byte when more follows it and as a short echo when nothing does.
PLANTED_RULES = {
    "drop_byte_on_4096_read": {"exact_prefix", "no_stall", "half_close_complete"},
    "no_close_after_peer_reset": {"sockets_baseline"},
    "no_close_after_half_close": {"half_close_complete", "no_stall", "sockets_baseline"},
}


# ---------------------------------------------------------------- scenario generation

@functools.lru_cache(maxsize=256)
def stream_bytes(client, total):
    """Position-indexed bytes for one client, with NUL, 0xff and CRLF patterns sprinkled in.

    The first word is never overwritten, so it always names the client and a reply byte that belongs
    to another connection shows up as a different stream number.
    """
    words = (total + 3) // 4
    data = bytearray(struct.pack(f"!{words}I", *[((client & 0xff) << 24) | (4 * i) for i in range(words)]))
    del data[total:]
    for index, offset in enumerate(range(5, max(0, total - 3), 1021)):
        data[offset:offset + 4] = SPECIAL[index % len(SPECIAL)]
    return bytes(data)


def pick_size(rng):
    return rng.choice(PAYLOADS[:13] if rng.random() < 0.9 else PAYLOADS)


def generate_netem(rng):
    delay = rng.choice((0, 0, 2, 5, 10, 20))
    return {"loss": round(rng.uniform(0, 2), 2), "delay_ms": delay, "jitter_ms": delay // 2 if delay else 0,
            "reorder": bool(delay) and rng.random() < 0.5}


def generate_wire(seed):
    rng = random.Random(seed * 2)
    scenario = {"corpus": "wire", "seed": seed,
                "netem": generate_netem(rng) if rng.random() < 0.2 else None,
                "nofile": LOW_NOFILE if rng.random() < 0.05 else None, "clients": [], "storms": []}
    for cid in range(rng.randint(1, 16)):
        steps = []
        sent = 0
        for _ in range(rng.randint(1, 40) if rng.random() < 0.15 else rng.randint(1, 6)):
            kind = rng.choices(("send", "echo", "idle", "oob", "half_close", "reset"),
                               (10, 3, 1, 0.5, 1.2, 1.0))[0]
            if kind == "send":
                size = pick_size(rng)
                if size >= 262144 and sent:
                    size = rng.choice(SMALL_PAYLOADS)
                frag = rng.choice(("whole", "byte", "rand")) if size else "whole"
                if frag == "byte" and size > 64:
                    frag = "rand"
                steps.append({"op": "send", "n": size, "frag": frag,
                              "gap_ms": rng.choice((0, 0, 1, 10, 50)) if size <= 4096 else 0,
                              "nodelay": rng.random() < 0.5})
                sent += size
            elif kind == "idle":
                steps.append({"op": "idle", "ms": rng.choice((10, 100, 500, 1000))})
            elif kind in ("echo", "oob"):
                steps.append({"op": kind})
            else:
                steps.append({"op": kind})
                if kind in ("half_close", "reset"):
                    break
        scenario["clients"].append({"id": cid, "start_ms": rng.choice((0, 0, 5, 50, 200)),
                                    "slow": rng.random() < 0.1, "steps": steps})
    if rng.random() < 0.15:
        scenario["storms"].append({"id": 0, "at_ms": rng.choice((0, 20, 100)), "n": rng.randint(50, 500)})
    return scenario


def generate_lifecycle(seed):
    rng = random.Random(seed * 2 + 1)
    scenario = {"corpus": "lifecycle", "seed": seed,
                "netem": generate_netem(rng) if rng.random() < 0.2 else None,
                "nofile": LOW_NOFILE if rng.random() < 0.05 else None, "ops": []}
    up = False
    open_clients = []
    latest_open = False
    next_client = 0
    op_id = 0
    for _ in range(rng.randint(6, 20)):
        if not up:
            op = {"op": "start"}
            up = True
        else:
            choices = ["connect", "connect", "stop", "crash", "idle"]
            if open_clients:
                choices += ["half_close", "reset", "exchange"]
            if latest_open:
                choices += ["kill_worker", "kill_worker"]
            kind = rng.choice(choices)
            op = {"op": kind}
            if kind == "connect":
                op["client"] = next_client
                op["n"] = rng.choice(SMALL_PAYLOADS[1:])
                open_clients.append(next_client)
                next_client += 1
                latest_open = True
            elif kind in ("exchange", "half_close", "reset"):
                op["client"] = rng.choice(open_clients)
                op["n"] = rng.choice(SMALL_PAYLOADS[1:])
                if kind != "exchange":
                    open_clients.remove(op["client"])
                    latest_open = latest_open and op["client"] != next_client - 1
            elif kind == "idle":
                op["ms"] = rng.choice((10, 100, 500, 1000))
            elif kind == "kill_worker":
                open_clients.remove(next_client - 1)
                latest_open = False
            else:
                up = False
                open_clients = []
                latest_open = False
        op["id"] = op_id
        op_id += 1
        scenario["ops"].append(op)
    return scenario


GENERATORS = {"wire": generate_wire, "lifecycle": generate_lifecycle}


# ---------------------------------------------------------------- environment and builds

def clean_env(work, schedulers):
    env = {k: v for k, v in os.environ.items() if not k.startswith("ERL_")}
    env.update(HOME=str(work), ERL_CRASH_DUMP_SECONDS="0", NERA_SCHEDULERS=str(schedulers))
    return env


def erl_command(variant, schedulers):
    return ["erl", "+S", f"{schedulers}:{schedulers}", "+A", "1", "-noshell", "-pa", str(variant)]


def check_otp(work, env, schedulers, expected=EXPECTED_OTP):
    """The OTP version, ERTS version and TCP backend of `erl`; one other than `expected` fails, and None takes any."""
    otp = subprocess.check_output(erl_command(work, schedulers) + ["-eval", """
        Root = code:root_dir(),
        Release = erlang:system_info(otp_release),
        {ok, Version} = file:read_file(filename:join([Root, "releases", Release, "OTP_VERSION"])),
        {ok, L} = gen_tcp:listen(0, [binary, {active, false}, {packet, raw}]),
        true = is_port(L),
        ok = gen_tcp:close(L),
        io:format("~s ~s inet~n", [string:trim(Version), erlang:system_info(version)]),
        halt().
    """], cwd=work, env=env, text=True).strip()
    require(expected is None or otp == expected, f"wrong OTP/ERTS/backend: {otp}")
    return otp


def with_backlog(text):
    """The service source with a listen backlog of LISTEN_BACKLOG.

    OTP's default backlog of 5 loses connections in a connect storm under netem delay, and that breaks
    BEAM's rules for a reason that has nothing to do with Nera. The edit is made to a run-time copy so
    echo_server.erl, which Gate 1 pins, stays untouched.
    """
    pattern = "{reuseaddr, true},\n"
    require(text.count(pattern) == 1, f"{SOURCE.name}: listen option anchor not found exactly once")
    return text.replace(pattern, pattern + f"            {{backlog, {LISTEN_BACKLOG}}},\n")


def lifecycle_source(text):
    """The service source the lifecycle corpus runs: the wire copy with BEAM's exit_on_close turned off.

    Every lifecycle step that ends a connection waits for the service's socket count to drop before the
    next step. Nera, which ignores the option, closes the socket only when the service does, after the
    server has handled the worker's exit. BEAM's default closes it in the driver as soon as the worker's
    receive fails, before the server sees the exit, so a later stop could overtake that exit and read
    peer_reset (lifecycle seeds 867, 936 and 1947 on dfc30fe). With the option off, the socket drops at
    the same point of the service's own order on both engines.
    """
    pattern, replacement = EXIT_ON_CLOSE_OFF
    require(text.count(pattern) == 1, f"{SOURCE.name}: exit_on_close anchor not found exactly once")
    return text.replace(pattern, replacement)


def build_variant(compiler, root, name, env, source_text=None, lifecycle=False):
    """Compile one echo_server variant with both engines from a scratch copy that has the larger listen backlog.

    The lifecycle fixture is built only on request, in the variant's lifecycle folder, from lifecycle_source.
    """
    directory = root / name
    directory.mkdir(parents=True, exist_ok=True)
    source = directory / SOURCE.name
    source.write_text(with_backlog(SOURCE.read_text() if source_text is None else source_text))
    erlc_env = {**env, "ERL_FLAGS": "+S 1:1"}
    subprocess.run(["erlc", str(source)], cwd=directory, env=erlc_env, check=True)
    subprocess.run([str(compiler), "build", str(source), "-j", "1", "-e", "echo_server:start",
                    "-o", str(directory / "echo_server")], cwd=directory, env=env, check=True)
    if lifecycle:
        folder = directory / "lifecycle"
        folder.mkdir(exist_ok=True)
        service = folder / SOURCE.name
        service.write_text(lifecycle_source(source.read_text()))
        fixture = folder / FIXTURE.name
        fixture.write_bytes(FIXTURE.read_bytes())
        for module in (service, fixture):
            subprocess.run(["erlc", str(module)], cwd=folder, env=erlc_env, check=True)
        subprocess.run([str(compiler), "build", str(service), str(fixture), "-j", "1",
                        "-e", "echo_lifecycle_fixture:run", "-o", str(folder / "echo_lifecycle_fixture")],
                       cwd=folder, env=env, check=True)
    return directory


def planted_source(bug):
    text = SOURCE.read_text()
    for pattern, replacement in PLANTED_BUGS[bug]:
        require(text.count(pattern) == 1, f"planted bug {bug}: pattern not found exactly once in {SOURCE.name}")
        text = text.replace(pattern, replacement)
    return text


def engine_command(engine, variant, schedulers, entry):
    """Command for one engine; entry is 'wire' (echo_server) or 'lifecycle' (fixture)."""
    if entry == "wire":
        return (erl_command(variant, schedulers) + ["-eval", "echo_server:start()."] if engine == "beam"
                else [str(variant / "echo_server")])
    folder = variant / "lifecycle"
    return (erl_command(folder, schedulers) + ["-eval", "ok = echo_lifecycle_fixture:run(), halt()."]
            if engine == "beam" else [str(folder / "echo_lifecycle_fixture")])


def raise_nofile(limit=65536):
    soft, hard = resource.getrlimit(resource.RLIMIT_NOFILE)
    target = limit if hard == resource.RLIM_INFINITY else min(limit, hard)
    resource.setrlimit(resource.RLIMIT_NOFILE, (max(soft, target) if soft != resource.RLIM_INFINITY else soft, hard))


# ---------------------------------------------------------------- loopback faults and probes

@contextlib.contextmanager
def netem(config):
    if not config:
        yield
        return
    command = ["tc", "qdisc", "replace", "dev", "lo", "root", "netem"]
    if config["delay_ms"]:
        command += ["delay", f"{config['delay_ms']}ms", f"{config['jitter_ms']}ms"]
    if config["loss"]:
        scale = float(os.environ.get(LOSS_SCALE_ENV, "1"))
        command += ["loss", f"{round(config['loss'] * scale, 3)}%"]
    if config["reorder"]:
        command += ["reorder", "25%", "50%"]
    subprocess.run(command, check=True)
    try:
        yield
    finally:
        subprocess.run(["tc", "qdisc", "del", "dev", "lo", "root"], check=False)


def namespace_command(argv):
    """`argv` run in a fresh user and network namespace with loopback up and the TCP metrics cache off.

    Linux keeps one round trip per destination in each network namespace and starts later connections to
    it on a timer of 3 times that value. The engine's namespace lives for a whole campaign, so one
    lossy handshake would otherwise stretch the first resend timer of every later connection to
    127.0.0.1 from about 0.2 s to several seconds, and a resend past the stall limit reads as a stall.
    """
    setup = "echo 1 > /proc/sys/net/ipv4/tcp_no_metrics_save; ip link set lo up; exec \"$@\""
    return ["unshare", "-Urn", "sh", "-ec", setup, "sh", *argv]


def stall_limit(scenario):
    """Seconds a wire client may wait for the next echo bytes before the no_stall rule calls a stall.

    Under netem loss TCP can wait out a resend timer: 3 s for a connection whose own handshake was resent,
    doubling at each further resend. The same wait lifecycle reads already get applies; without loss it is 5 s.
    """
    lossy = bool(scenario["netem"]) and scenario["netem"]["loss"] > 0
    return RECOVERY_SECONDS if lossy else STALL_SECONDS


def ss_ends(text):
    """The connections in `ss -tinoemH` output, one dict per end, with the fields that explain a resend wait.

    `rto` is the retransmission timeout in ms, `backoff` how many times it has doubled, `rtt` the smoothed
    round trip in ms. `timer` is ss's own timer text, such as `on,1.572sec,1`.
    """
    ends = []
    for line in text.splitlines():
        if not line.strip():
            continue
        if not line[0].isspace():
            fields = line.split()
            end = {"state": fields[0], "recv_q": int(fields[1]), "send_q": int(fields[2]),
                   "local": fields[3], "peer": fields[4]}
            timer = re.search(r"timer:\(([^)]*)\)", line)
            end["timer"] = timer[1] if timer else None
            ends.append(end)
        elif ends:
            for key, pattern in (("rto", r"\brto:(\d+)"), ("backoff", r"\bbackoff:(\d+)"),
                                 ("rtt", r"\brtt:([\d.]+)")):
                found = re.search(pattern, line)
                ends[-1][key] = float(found[1]) if found and key == "rtt" else (int(found[1]) if found else None)
    return ends


def stall_reading(port):
    """Both TCP ends of the connection from client port `port`: /proc/net/tcp rows and parsed `ss -tinoem`."""
    reading = {}
    try:
        reading["rows"] = [row for row in tcp_rows() if port in (row["local"], row["remote"])]
        output = subprocess.run(["ss", "-tinoemH", f"( sport = :{port} or dport = :{port} )"],
                                capture_output=True, text=True, timeout=5, check=True).stdout
        reading["ss"] = ss_ends(output)
    except (OSError, subprocess.SubprocessError, ValueError) as error:
        reading["error"] = str(error)
    return reading


TCP_STATES = {"01": "ESTABLISHED", "02": "SYN_SENT", "03": "SYN_RECV", "04": "FIN_WAIT1", "05": "FIN_WAIT2",
              "06": "TIME_WAIT", "07": "CLOSE", "08": "CLOSE_WAIT", "09": "LAST_ACK", "0A": "LISTEN",
              "0B": "CLOSING"}
TCP_TIMERS = {"00": None, "01": "retransmit", "02": "keepalive", "03": "time_wait", "04": "probe"}


def tcp_rows():
    """Every TCP socket in this network namespace, as read from /proc/net/tcp and tcp6.

    The timer's remaining time is in clock ticks; `retransmits` is how many retransmission timeouts in a
    row the socket has had, or a SYN_RECV entry's SYN-ACK resends. A socket in CLOSE is not listed.
    """
    tick_ms = 1000 / os.sysconf("SC_CLK_TCK")
    rows = []
    for table in ("/proc/net/tcp", "/proc/net/tcp6"):
        try:
            lines = Path(table).read_text().splitlines()[1:]
        except FileNotFoundError:
            continue
        for line in lines:
            fields = line.split()
            timer, when = fields[5].split(":")
            rows.append({"local": int(fields[1].rsplit(":", 1)[1], 16), "remote": int(fields[2].rsplit(":", 1)[1], 16),
                         "state": TCP_STATES.get(fields[3], fields[3]),
                         "unacked": int(fields[4].split(":")[0], 16), "unread": int(fields[4].split(":")[1], 16),
                         "timer": TCP_TIMERS.get(timer, timer), "timer_ms": round(int(when, 16) * tick_ms),
                         "retransmits": int(fields[6], 16), "inode": int(fields[9])})
    return rows


def tcp_states(port=None):
    """Count TCP sockets by state in this network namespace, optionally for one local port."""
    counts = {}
    for row in tcp_rows():
        if port is None or row["local"] == port:
            counts[row["state"]] = counts.get(row["state"], 0) + 1
    return counts


def socket_inodes(pid):
    inodes = set()
    for fd in Path(f"/proc/{pid}/fd").iterdir():
        with contextlib.suppress(FileNotFoundError):
            link = os.readlink(fd)
            if link.startswith("socket:["):
                inodes.add(int(link[8:-1]))
    return inodes


def service_connections(pid):
    """The service port's connections, each service end beside its client's end.

    On loopback both ends live in this namespace, so the client's end shows whether its handshake, FIN or
    reset has reached the service. `held` marks the service ends the process `pid` holds a descriptor for;
    `held_unlisted` counts its sockets with no TCP entry: BEAM's non-TCP socket, or a connection the
    kernel closed after a reset that the service never released. A service that has exited holds nothing:
    once reaped its /proc entry is gone, and before that, as a zombie, reading its descriptors is refused.
    """
    port = ADDRESS[1]
    try:
        held = socket_inodes(pid)
    except (FileNotFoundError, PermissionError):
        held = set()
    rows = tcp_rows()
    clients = {row["local"]: row for row in rows if row["remote"] == port}
    fields = ("state", "unacked", "unread", "timer", "timer_ms", "retransmits")
    connections = []
    for row in rows:
        if row["local"] != port or row["state"] == "LISTEN":
            continue
        client = clients.get(row["remote"])
        connections.append({"remote": row["remote"], **{key: row[key] for key in fields}, "held": row["inode"] in held,
                            "client": None if client is None else {key: client[key] for key in fields}})
    listed = {row["inode"] for row in rows}
    # A client end with no service end is a handshake the service's kernel has not accepted yet, such as a SYN
    # still being resent.
    served = {row["remote"] for row in rows if row["local"] == port}
    unserved = [{key: row[key] for key in ("local", *fields)} for row in rows
                if row["remote"] == port and row["local"] not in served]
    return {"held": len(held), "held_unlisted": len(held - listed), "connections": connections,
            "unserved_clients": unserved}


def connection_from(connections, port):
    return next((item for item in connections if item["remote"] == port), None)


def reset_lost(connections, port):
    """True when the zero-linger reset sent from client port `port` never reached the service's kernel.

    A reset that arrives closes the service end, which then leaves the kernel's table, and TCP never
    resends a reset. So a service end still ESTABLISHED once the client end is gone is a reset netem
    dropped: the service cannot know the client left.
    """
    item = connection_from(connections, port)
    return item is not None and item["state"] == "ESTABLISHED" and item["client"] is None


def handshake_pending(connections, port):
    """True while the service's kernel still waits for the last handshake ACK from client port `port`.

    connect() returns once the client has the SYN-ACK. If netem drops the client's ACK, the service end
    stays SYN_RECV and resends its SYN-ACK after 1 s, then 2 s and 4 s; until then there is nothing to accept.
    """
    item = connection_from(connections, port)
    return item is not None and item["state"] == "SYN_RECV"


def closes_in_flight(connections):
    """Connections whose client FIN the service's kernel has not acknowledged (client end FIN_WAIT1)."""
    return sum(item["client"] is not None and item["client"]["state"] == "FIN_WAIT1" for item in connections)


def await_closes(pid, seconds=RECOVERY_SECONDS):
    """Wait until no client's FIN to the service is unacknowledged, for at most `seconds`.

    The 1 s socket check gives the service 1 s after each client's close reaches it. Under netem loss a
    dropped FIN is resent only after the client's retransmission timeout, which can pass the 1 s check:
    on a GitHub-hosted runner all 43 wire misses of the netem storm seeds had a client end still FIN_WAIT1
    or cleared within 2.1 s. A service that stops reading keeps the client's FIN queued behind its data,
    and the check after this wait still catches it.
    """
    deadline = time.monotonic() + seconds
    while closes_in_flight(service_connections(pid)["connections"]) and time.monotonic() < deadline:
        time.sleep(0.01)


def late_watch(condition, seconds=LATE_SECONDS):
    """Milliseconds after a rule miss until `condition()` held, polled for `seconds`; None if it never did.

    A miss that clears later was waiting on TCP recovery; one that never clears is still held.
    """
    started = time.monotonic()
    while time.monotonic() - started < seconds:
        if condition():
            return round((time.monotonic() - started) * 1000)
        time.sleep(0.01)
    return None


def limit_descriptors(pid, limit):
    resource.prlimit(pid, resource.RLIMIT_NOFILE, (limit, limit))


def exit_class(output):
    tail = output[-2000:].lower()
    if "emfile" in tail:
        return "emfile"
    if "accept_failed" in tail or "accept failed" in tail:
        return "accept_failed"
    return "exit"


class BootDriver(Driver):
    """Gate 1's driver with a boot wait that has its own deadline, and, under netem loss, accepts that
    wait out TCP's own recovery.

    Driver.line takes Gate 1's 3 s limit, and that file stays pinned, so the boot marker is waited
    for here with BOOT_SECONDS; every other marker keeps Gate 1's wait.
    """

    def __init__(self, process, log, work, lossy=False):
        super().__init__(process, log, work)
        self.lossy = lossy

    def accept(self, sock):
        """Connect a client and wait for the service to admit its worker.

        Under netem loss TCP's own recovery can outlast Gate 1's 3 s waits. A dropped SYN is resent after
        1 s and 3 s. A dropped handshake ACK leaves the service end in SYN_RECV until a resent SYN-ACK gets
        through, 1 s and then 3 s after the first. A connection whose handshake was resent starts with a 3 s
        retransmission timeout, so one dropped echo segment or FIN reaches the client after its 3 s read
        limit. So the client socket keeps RECOVERY_SECONDS for connect and every read, and Gate 1's wait
        for the worker marker starts once the service's kernel holds the connection.
        """
        if not self.lossy:
            return super().accept(sock)
        sock.settimeout(RECOVERY_SECONDS)
        sock.connect(ADDRESS)
        port = sock.getsockname()[1]
        deadline = time.monotonic() + RECOVERY_SECONDS
        while handshake_pending(self.connections(), port) and time.monotonic() < deadline:
            time.sleep(0.005)
        self.line("worker")
        return sock

    def connections(self):
        return service_connections(self.process.pid)["connections"]

    def line(self, marker):
        if marker != READY_MARKER:
            return super().line(marker)
        deadline = time.monotonic() + BOOT_SECONDS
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


class Service:
    """The wire service as one OS process, with its output in a private file."""

    def __init__(self, command, cwd, env):
        self.log = tempfile.TemporaryFile(dir=cwd)
        self.proc = subprocess.Popen(command, cwd=cwd, env=env, stdout=self.log, stderr=self.log)
        deadline = time.monotonic() + 10
        while READY not in self.output():
            require(self.proc.poll() is None and time.monotonic() < deadline,
                    f"service did not start: {self.output()!r}")
            time.sleep(0.01)

    def output(self):
        return os.pread(self.log.fileno(), 65536, 0)

    def stop(self):
        if self.proc.poll() is None:
            self.proc.kill()
        self.proc.wait(timeout=5)
        self.log.close()


# ---------------------------------------------------------------- wire corpus: clients

URGENT = b"U"


def common_prefix(a, b):
    low, high = 0, min(len(a), len(b))
    while low < high:
        middle = (low + high + 1) // 2
        if a[:middle] == b[:middle]:
            low = middle
        else:
            high = middle - 1
    return low


def match_stream(received, expected, urgent_sent):
    """Compare the echoed bytes with the bytes sent, allowing for urgent bytes that came back inline.

    Linux keeps a lone urgent byte out of the stream, but a second urgent send turns the earlier
    one into a normal byte, which the service then echoes. So at most `urgent_sent - 1` extra `U`
    bytes may sit anywhere in the echo. Returns (True, stream length) or (False, first bad offset).
    """
    if expected.startswith(received):
        return True, len(received)
    allowance = max(urgent_sent - 1, 0)
    states = {0}  # extra bytes taken so far; the stream position is the offset minus this
    offset = 0
    while offset < len(received):
        found = received.find(URGENT, offset)
        end = len(received) if found < 0 else found
        run = received[offset:end]
        alive = {used for used in states if expected[offset - used:end - used] == run}
        if not alive:
            return False, offset + max(common_prefix(run, expected[offset - used:]) for used in states)
        states = alive
        if found < 0:
            break
        states = {step for used in states
                  for step in ((used,) if expected[found - used:found - used + 1] == URGENT else ()) +
                  ((used + 1,) if used < allowance else ())}
        if not states:
            return False, found
        offset = found + 1
    return True, len(received) - min(states)


def stream_length(client):
    """Bytes of the echo that belong to the stream, which exclude urgent bytes that came back inline."""
    return client.get("stream_received", client["received"])

class Client:
    """One scripted client: a writer running the steps and a reader recording every reply byte."""

    def __init__(self, spec, stall_seconds=STALL_SECONDS):
        self.spec = spec
        self.stall_seconds = stall_seconds
        self.stall = None
        self.expected = stream_bytes(spec["id"], sum(s["n"] for s in spec["steps"] if s["op"] == "send"))
        self.sent = 0
        self.received = bytearray()
        self.ending = None
        self.half_closed = False
        self.self_reset = False
        self.waiting_for_eof = False
        self.progress = time.monotonic()
        self.trace = []
        self.sock = None
        self.urgent_sent = 0
        self.lock = threading.Lock()
        self.done = threading.Event()

    def note(self, event):
        if len(self.trace) < 120:
            self.trace.append(event)

    def finish(self, ending):
        with self.lock:
            if self.ending is None:
                if ending == "stall" and self.sock is not None:
                    self.stall = {"quiet_s": round(time.monotonic() - self.progress, 3), "received": len(self.received),
                                  "tcp": stall_reading(self.sock.getsockname()[1])}
                self.ending = ending
                self.note(("end", ending))

    def outstanding(self):
        if self.waiting_for_eof or self.sent > len(self.received):
            return True
        if self.urgent_sent > 1:
            received = bytes(self.received)
            ok, length = match_stream(received, self.expected, self.urgent_sent)
            return ok and length < self.sent
        return False

    def read_loop(self):
        sock = self.sock
        while self.ending is None:
            try:
                chunk = sock.recv(65536)
            except TimeoutError:
                if self.outstanding() and time.monotonic() - self.progress > self.stall_seconds:
                    self.finish("stall")
                continue
            except ConnectionResetError:
                self.finish("reset")
                break
            except OSError:
                if self.ending is None:
                    self.finish("error")
                break
            if not chunk:
                self.finish("eof")
                break
            self.note(("recv", len(chunk), round(time.monotonic() - self.progress, 3)))
            self.received.extend(chunk)
            self.progress = time.monotonic()
            if self.spec["slow"]:
                time.sleep(0.01)
        if self.ending == "stall":
            self.watch_stall(sock)

    def watch_stall(self, sock):
        """After a stall, keep reading for STALL_WATCH_SECONDS and record when the missing bytes and the EOF arrive.

        The bytes are counted apart from `received`, so the stall stays the client's outcome.
        """
        target = len(self.expected) if self.half_closed else self.sent
        have = len(self.received)
        started = time.monotonic()
        watch = {"complete_ms": None, "eof_ms": None, "late_bytes": 0}
        while time.monotonic() - started < STALL_WATCH_SECONDS:
            try:
                chunk = sock.recv(65536)
            except TimeoutError:
                continue
            except OSError:
                break
            elapsed = round((time.monotonic() - started) * 1000)
            if not chunk:
                watch["eof_ms"] = elapsed
                break
            watch["late_bytes"] += len(chunk)
            if watch["complete_ms"] is None and have + watch["late_bytes"] >= target:
                watch["complete_ms"] = elapsed
                if not self.half_closed:
                    break
        self.stall["late"] = watch

    def send_bytes(self, data, frag, gap, rng):
        view = memoryview(data)
        offset = 0
        while offset < len(view) and self.ending is None:
            size = 1 if frag == "byte" else (len(view) if frag == "whole" else
                                              rng.randint(1, 1460 if len(view) <= 4096 else 16384))
            end = min(len(view), offset + size)
            chunk = view[offset:end]
            while len(chunk) and self.ending is None:
                _, writable, _ = select.select([], [self.sock], [], 0.2)
                if writable:
                    try:
                        count = self.sock.send(chunk)
                    except (BlockingIOError, TimeoutError):
                        continue
                    except OSError:
                        self.finish("reset" if self.ending is None else self.ending)
                        return
                    chunk = chunk[count:]
                    self.note(("sent", chunk[:count].hex()))
                    self.sent += count
                    self.progress = time.monotonic()
                elif time.monotonic() - self.progress > self.stall_seconds:
                    self.finish("stall")
            offset = end
            if gap and offset < len(view):
                time.sleep(gap / 1000)

    def wait_echo(self):
        while self.ending is None and self.outstanding():
            time.sleep(0.005)

    def run(self):
        rng = random.Random(self.spec["id"] * 7919 + 1)
        time.sleep(self.spec["start_ms"] / 1000)
        try:
            sock = socket.socket()
            if self.spec["slow"]:
                sock.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 4096)
            sock.settimeout(8)
            sock.connect(ADDRESS)
        except ConnectionRefusedError:
            self.finish("refused")
            return
        except OSError as error:
            self.finish(f"connect_{type(error).__name__}")
            return
        sock.settimeout(0.2)
        self.sock = sock
        reader = threading.Thread(target=self.read_loop, daemon=True)
        reader.start()
        stream_offset = 0
        try:
            for step in self.spec["steps"]:
                if self.ending is not None:
                    break
                op = step["op"]
                self.note((op, step.get("n")))
                if op == "send":
                    sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, int(step["nodelay"]))
                    data = self.expected[stream_offset:stream_offset + step["n"]]
                    stream_offset += step["n"]
                    self.send_bytes(data, step["frag"], step["gap_ms"], rng)
                elif op == "echo":
                    self.wait_echo()
                elif op == "idle":
                    time.sleep(step["ms"] / 1000)
                elif op == "oob":
                    with contextlib.suppress(OSError):
                        sock.send(URGENT, socket.MSG_OOB)
                        self.urgent_sent += 1
                elif op == "half_close":
                    self.half_closed = True
                    self.waiting_for_eof = True
                    self.progress = time.monotonic()
                    sock.shutdown(socket.SHUT_WR)
                elif op == "reset":
                    self.self_reset = True
                    sock.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
                    self.finish("self_reset")
        except OSError:
            self.finish("error")
        if self.ending is None and not self.half_closed:
            self.wait_echo()
            self.finish("closed")
        while self.ending is None:
            time.sleep(0.01)
        reader.join(timeout=STALL_WATCH_SECONDS + 5 if self.ending == "stall" else 1)
        with contextlib.suppress(OSError):
            sock.close()

    def result(self):
        received = bytes(self.received)
        prefix_ok, measure = match_stream(received, self.expected, self.urgent_sent)
        first_bad = None if prefix_ok else measure
        stream_received = measure if prefix_ok else len(received)
        return {"id": self.spec["id"], "ending": self.ending, "expected": len(self.expected),
                "received": len(received), "stream_received": stream_received,
                "urgent_sent": self.urgent_sent, "prefix_ok": prefix_ok, "first_bad": first_bad,
                "half_closed": self.half_closed, "slow": self.spec["slow"], "trace": self.trace,
                "head": received[:16].hex(), "expected_head": self.expected[:16].hex(),
                **({"stall": self.stall} if self.stall else {})}


def storm(spec):
    """Open spec['n'] connections within 100 ms, echo a few bytes on each and close."""
    count = spec["n"]
    outcomes = []
    lock = threading.Lock()

    def one(index):
        time.sleep(index * 0.1 / count)
        payload = struct.pack("!II", index, count) + b"\x00\xff"
        try:
            with socket.create_connection(ADDRESS, timeout=8) as sock:
                sock.settimeout(5)
                sock.sendall(payload)
                reply = bytearray()
                while len(reply) < len(payload):
                    chunk = sock.recv(len(payload) - len(reply))
                    if not chunk:
                        break
                    reply.extend(chunk)
                good = bytes(reply) == payload
        except OSError:
            good = False
        with lock:
            outcomes.append(good)

    threads = [threading.Thread(target=one, args=(i,)) for i in range(count)]
    time.sleep(spec["at_ms"] / 1000)
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()
    return {"id": spec["id"], "n": count, "echoed": sum(outcomes)}


def run_wire(engine, variant, schedulers, scenario, work, env):
    command = engine_command(engine, variant, schedulers, "wire")
    with tempfile.TemporaryDirectory(dir=work) as cwd, netem(scenario["netem"]):
        service = Service(command, cwd, env)
        try:
            if scenario["nofile"]:
                limit_descriptors(service.proc.pid, scenario["nofile"])
            before = socket_fds(service.proc.pid)
            lossy = bool(scenario["netem"]) and scenario["netem"]["loss"] > 0
            clients = [Client(spec, stall_limit(scenario)) for spec in scenario["clients"]]
            threads = [threading.Thread(target=client.run) for client in clients]
            storms = []
            storm_threads = [threading.Thread(target=lambda s=spec: storms.append(storm(s)))
                             for spec in scenario["storms"]]
            for thread in threads + storm_threads:
                thread.start()
            for thread in threads + storm_threads:
                thread.join()
            if lossy:
                await_closes(service.proc.pid)
            time.sleep(SETTLE_SECONDS)
            # With netem loss, a client's zero-linger reset can be lost, and the service then
            # keeps that connection open for good; each such client may leave one socket behind.
            reset_slack = sum(client.ending == "self_reset" for client in clients) if lossy else 0
            up = service.proc.poll() is None
            after = socket_fds(service.proc.pid) if up else None
            close_wait = tcp_states(ADDRESS[1]).get("CLOSE_WAIT", 0)
            miss = None
            if up and (not 0 <= after - before <= reset_slack or close_wait):
                def settled():
                    return (0 <= socket_fds(service.proc.pid) - before <= reset_slack
                            and not tcp_states(ADDRESS[1]).get("CLOSE_WAIT", 0))
                miss = {"tcp": service_connections(service.proc.pid), "settled_after_ms": late_watch(settled)}
            output = service.output().decode(errors="replace")
        finally:
            service.stop()
    return {"corpus": "wire", "engine": engine, "seed": scenario["seed"],
            "clients": [client.result() for client in clients], "storms": storms,
            "service": {"up": up, "exit": None if up else exit_class(output), "sockets_before": before,
                        "reset_slack": reset_slack, "sockets_after": after, "close_wait": close_wait,
                        "output_tail": output[-400:], **({"miss": miss} if miss else {})}}


# ---------------------------------------------------------------- lifecycle corpus

def settle_fds(driver):
    previous = None
    deadline = time.monotonic() + 2
    while time.monotonic() < deadline:
        current = driver.fds()
        if current == previous:
            return current
        previous = current
        time.sleep(0.03)
    return previous


class LifecycleRun:
    """Execute lifecycle ops against the fixture; every op appends one normalized record."""

    def __init__(self, driver, scenario):
        self.driver = driver
        self.scenario = scenario
        self.trace = []
        self.clients = {}
        self.latest = None
        self.base = driver.fds()
        self.up_base = None
        self.op = None
        # Client ports whose reset netem dropped: the service keeps each of those connections until it ends.
        self.lost_resets = set()

    def record(self, op, **fields):
        self.trace.append({"id": op["id"], "op": op["op"], **fields})

    def payload(self, op, tag):
        return stream_bytes(op["id"] + 100, op.get("n", 1) or 1)[:max(1, op.get("n", 1))] + tag

    def start(self, op):
        busy, bound_ms = restart(self.driver, self.payload(op, b"\x00start"))
        self.up_base = settle_fds(self.driver)
        self.record(op, outcome="started", rebind_ms=round(bound_ms, 1), busy=bool(busy))

    def connect(self, op):
        sock = socket.socket()
        self.driver.accept(sock)
        self.clients[op["client"]] = sock
        self.latest = op["client"]
        from check_echo_gate import exchange
        exchange(sock, self.payload(op, b"\xffhello"))
        self.record(op, outcome="echoed")

    def exchange(self, op):
        from check_echo_gate import exchange
        sock = self.clients.get(op["client"])
        if sock is None:
            self.record(op, outcome="skipped")
            return
        try:
            exchange(sock, self.payload(op, b"\x00more"))
            self.record(op, outcome="echoed")
        except AssertionError as error:
            if "early EOF" not in str(error):
                raise
            self.record(op, outcome="peer_closed")

    def expected_sockets(self):
        return self.up_base + len(self.clients) + len(self.lost_resets)

    def half_close(self, op):
        sock = self.clients.pop(op["client"], None)
        if sock is None:
            self.record(op, outcome="skipped")
            return
        sock.shutdown(socket.SHUT_WR)
        self.record(op, outcome=("eof" if sock.recv(1) == b"" else "extra_bytes"))
        sock.close()
        self.driver.returned_to(self.expected_sockets())

    def reset(self, op):
        sock = self.clients.pop(op["client"], None)
        if sock is None:
            self.record(op, outcome="skipped")
            return
        port = sock.getsockname()[1]
        sock.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
        sock.close()
        try:
            self.driver.returned_to(self.expected_sockets())
        except AssertionError:
            if not (self.driver.lossy and reset_lost(self.driver.connections(), port)):
                raise
            self.lost_resets.add(port)
            self.driver.returned_to(self.expected_sockets())
            self.record(op, outcome="closed", reset_lost=True)
            return
        self.record(op, outcome="closed")

    def idle(self, op):
        time.sleep(op["ms"] / 1000)
        self.record(op, outcome="idled")

    def kill_worker(self, op):
        victim = self.clients.pop(self.latest, None) if self.latest is not None else None
        if victim is None:
            self.record(op, outcome="skipped")
            return
        require(self.driver.call("kill-worker", "worker_down") == ["killed"], "worker did not die")
        self.driver.returned_to(self.expected_sockets())
        ending = "eof" if victim.recv(1) == b"" else "extra_bytes"
        victim.close()
        survivors = 0
        from check_echo_gate import exchange
        for sock in self.clients.values():
            exchange(sock, b"survivor after worker loss\x00")
            survivors += 1
        self.record(op, outcome=ending, survivors_echoed=survivors)

    def end_server(self, op, command):
        self.driver.send(command)
        if command == "stop":
            self.driver.line("stopping")
        reason, result, _elapsed, _cutoff, late = self.driver.line("server_down")
        endings = []
        for sock in self.clients.values():
            try:
                endings.append("eof" if sock.recv(1) == b"" else "extra_bytes")
            except ConnectionResetError:
                endings.append("reset")
            sock.close()
        self.clients.clear()
        self.lost_resets.clear()
        self.driver.returned_to(self.base)
        self.record(op, outcome=f"{reason}:{result}", late_workers=int(late), client_endings=sorted(endings))

    def stop(self, op):
        self.end_server(op, "stop")

    def crash(self, op):
        self.end_server(op, "crash")

    def run(self):
        for op in self.scenario["ops"]:
            self.op = op
            getattr(self, op["op"])(op)
        if self.up_base is not None and self.trace and self.trace[-1]["op"] not in ("stop", "crash"):
            self.op = {"id": 10**6, "op": "stop"}
            self.stop(self.op)
        self.driver.call("finish", "echo_lifecycle_complete")


def lifecycle_miss(driver, run, failure):
    """What the harness saw at a lifecycle rule miss: the op, the service port's connections, and whether
    the socket count or the awaited marker arrived within LATE_SECONDS after the miss."""
    miss = {"op": {key: run.op[key] for key in ("id", "op")} if run.op else None}
    counts = re.fullmatch(r"socket FDs: (\d+) -> (\d+)", failure)
    marker = re.fullmatch(r"missing driver marker: (\S+)", failure)
    try:
        miss["tcp"] = service_connections(driver.process.pid)
        if counts:
            miss["settled_after_ms"] = late_watch(lambda: driver.fds() == int(counts[1]))
        elif marker:
            miss["marker_after_ms"] = late_watch(lambda: marker_seen(driver, marker[1]))
    except OSError as error:
        miss["watch_error"] = str(error)
    return miss


def marker_seen(driver, marker):
    """True once the driver's log has a complete line starting with `marker`; reads on from the driver's offset."""
    while True:
        offset = driver.log.tell()
        line = driver.log.readline()
        if not line.endswith(b"\n"):
            driver.log.seek(offset)
            return False
        words = line.decode(errors="replace").split()
        if words and words[0] == marker:
            return True


def run_lifecycle(engine, variant, schedulers, scenario, work, env):
    command = engine_command(engine, variant, schedulers, "lifecycle")
    failure = miss = None
    with tempfile.TemporaryDirectory(dir=work) as cwd_name, netem(scenario["netem"]):
        cwd = Path(cwd_name)
        with tempfile.TemporaryFile(dir=cwd) as log, open(f"/proc/self/fd/{log.fileno()}", "rb") as reader:
            proc = subprocess.Popen(command, cwd=cwd, env=env, stdout=log, stderr=log)
            run = None
            try:
                driver = BootDriver(proc, reader, cwd, lossy=bool(scenario["netem"]) and scenario["netem"]["loss"] > 0)
                driver.line(READY_MARKER)
                if scenario["nofile"]:
                    limit_descriptors(proc.pid, scenario["nofile"])
                run = LifecycleRun(driver, scenario)
                try:
                    run.run()
                except (AssertionError, OSError, ListenerBusy) as error:
                    failure = str(error) or type(error).__name__
                    miss = lifecycle_miss(driver, run, failure)
                exited = proc.poll() is not None
                if not exited and failure is None:
                    with contextlib.suppress(subprocess.TimeoutExpired):
                        exited = proc.wait(timeout=TIMEOUT) == 0
            finally:
                if proc.poll() is None:
                    proc.kill()
                proc.wait(timeout=5)
                for sock in (run.clients.values() if run else ()):
                    sock.close()
    return {"corpus": "lifecycle", "engine": engine, "seed": scenario["seed"],
            "trace": run.trace if run else [], "failure": failure, **({"miss": miss} if miss else {})}


# ---------------------------------------------------------------- normalizer and rules

def completeness(client):
    received = stream_length(client)
    if received == client["expected"]:
        return "full"
    return "none" if received == 0 else "partial"


def socket_state(service):
    """'baseline' when the service holds no more sockets than it started with, apart from the lost-reset slack."""
    held = service["sockets_after"] - service["sockets_before"]
    return "baseline" if 0 <= held <= service.get("reset_slack", 0) else "leak"


RESET_THEN_STOP = ("normal:drained", "normal:peer_reset")


def normalize(result):
    """Reduce one run to a sorted list of outcome atoms that a second run of the same engine may reproduce.

    A client that closed or reset itself keeps no byte count, because how much of its echo
    arrived before it left is timing; every other ending keeps full, partial or none.
    """
    if "harness_error" in result:
        return [("harness_error",)]
    atoms = set()
    if result["corpus"] == "wire":
        for client in result["clients"]:
            detail = "any" if client["ending"] in ("self_reset",) else completeness(client)
            atoms.add(("client", client["id"], client["ending"], detail))
            if not client["prefix_ok"]:
                atoms.add(("client", client["id"], "wrong_bytes"))
        for item in result["storms"]:
            atoms.add(("storm", item["id"], "all" if item["echoed"] == item["n"] else "short"))
        service = result["service"]
        atoms.add(("service", "up" if service["up"] else f"down_{service['exit']}"))
        if service["up"]:
            atoms.add(("sockets", socket_state(service)))
            atoms.add(("close_wait", "none" if service["close_wait"] == 0 else "present"))
    else:
        previous = None
        for step in result["trace"]:
            outcome = step["outcome"]
            # A stop right after a reset sees the worker's exit before or after the stop, depending on
            # the engine's scheduling: BEAM shows peer_reset in a minority of runs and Nera never
            # does. Either reason is a correct reading, so the two are one outcome here only.
            if step["op"] == "stop" and previous == "reset" and outcome in RESET_THEN_STOP:
                outcome = "normal:reset_or_drained"
            # A step that found its client already gone did nothing, so the reset still precedes the stop.
            if step["outcome"] != "skipped":
                previous = step["op"]
            atoms.add(("op", step["id"], step["op"], outcome, step.get("late_workers", 0) > 0,
                       ",".join(step.get("client_endings", []))))
        if result["failure"]:
            atoms.add(("failure", rule_for_failure(result["failure"])))
    return sorted(atoms, key=repr)


def rule_for_failure(message):
    if "socket FDs" in message:
        return "sockets_baseline"
    if "missing driver marker" in message or "timed out" in message or "stall" in message:
        return "no_stall"
    if "wrong echo" in message or "early EOF" in message or "unexpected EOF" in message:
        return "exact_prefix"
    if "extra bytes" in message:
        return "exact_prefix"
    return "service_up"


def failed_rules(result, scenario):
    """Rules that one engine breaks on its own, as {rule: detail}."""
    failures = {}
    if "harness_error" in result:
        return {"harness_error": result["harness_error"].strip().splitlines()[-1][:200]}
    if result["corpus"] == "lifecycle":
        if result["failure"]:
            failures[rule_for_failure(result["failure"])] = result["failure"][:200]
        for step in result["trace"]:
            if step.get("late_workers"):
                failures["service_up"] = f"op {step['id']} admitted a worker after stop"
        return failures
    service = result["service"]
    clean = not scenario["netem"] and not scenario["nofile"]
    for client in result["clients"]:
        if not client["prefix_ok"]:
            failures["exact_prefix"] = f"client {client['id']} wrong byte at {client['first_bad']}"
        if client["ending"] == "stall" and service["up"]:
            failures["no_stall"] = f"client {client['id']} stalled at {stream_length(client)}/{client['expected']}"
        if clean and client["half_closed"] and not (
                client["ending"] == "eof" and stream_length(client) == client["expected"]):
            failures.setdefault("half_close_complete",
                                f"client {client['id']} ended {client['ending']} "
                                f"{stream_length(client)}/{client['expected']}")
    if service["up"] and (socket_state(service) == "leak" or service["close_wait"]):
        failures["sockets_baseline"] = (f"sockets {service['sockets_before']} -> {service['sockets_after']}, "
                                        f"CLOSE_WAIT {service['close_wait']}")
    if not service["up"] and not scenario["nofile"]:
        failures["service_up"] = f"service exited: {service['exit']}"
    return failures


# ---------------------------------------------------------------- engine workers and the pair runner

def worker_main(args):
    require({name for _, name in socket.if_nameindex()} == {"lo"},
            "requires a private network namespace with loopback only")
    raise_nofile()
    work = Path(args.work)
    env = clean_env(work, args.schedulers)
    runners = {"wire": run_wire, "lifecycle": run_lifecycle}
    for line in sys.stdin:
        request = json.loads(line)
        scenario = request["scenario"]
        try:
            variant = Path(args.variants) / request["variant"]
            result = runners[scenario["corpus"]](args.engine_worker, variant, args.schedulers, scenario, work, env)
            reply = {"id": request["id"], "result": result}
        except Exception:
            reply = {"id": request["id"], "error": traceback.format_exc()[-2000:]}
        print(json.dumps(reply), flush=True)


class HarnessError(RuntimeError):
    """The engine worker could not produce a reading; the seed counts as that engine's miss."""


class Worker:
    """One engine process tree in its own user and network namespace, driven over stdin and stdout."""

    def __init__(self, engine, args, work):
        self.engine = engine
        self.args = args
        self.work = work
        self.proc = None
        self.next_id = 0
        self.lock = threading.Lock()

    def start(self):
        command = namespace_command([sys.executable,
                   str(Path(__file__).resolve()), "--engine-worker", self.engine, "--work", str(self.work),
                   "--variants", str(self.args.variants), "--schedulers", str(self.args.schedulers)])
        self.proc = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
                                     start_new_session=True)

    def kill(self):
        if self.proc is not None and self.proc.poll() is None:
            with contextlib.suppress(ProcessLookupError):
                os.killpg(self.proc.pid, signal.SIGKILL)
            self.proc.wait()
        self.proc = None

    def run(self, scenario, variant="base"):
        with self.lock:
            if self.proc is None:
                self.start()
            self.next_id += 1
            self.proc.stdin.write(json.dumps({"id": self.next_id, "variant": variant, "scenario": scenario}) + "\n")
            self.proc.stdin.flush()
            ready, _, _ = select.select([self.proc.stdout], [], [], SCENARIO_DEADLINE)
            if not ready:
                self.kill()
                raise HarnessError(f"{self.engine} worker exceeded {SCENARIO_DEADLINE}s on seed {scenario['seed']}")
            line = self.proc.stdout.readline()
            if not line:
                self.kill()
                raise HarnessError(f"{self.engine} worker exited on seed {scenario['seed']}")
            reply = json.loads(line)
            if "error" in reply:
                raise HarnessError(f"{self.engine} harness error on seed {scenario['seed']}: {reply['error']}")
            return reply["result"]


class Pair:
    """Both engines for one slot; a pair runs the same scenario on both engines at the same time."""

    def __init__(self, args, work):
        self.workers = {engine: Worker(engine, args, work) for engine in ENGINES}

    def run(self, scenario, variant="base"):
        """Both engines' readings; an engine whose worker fails gets a harness_error reading instead of aborting the run."""
        def reading(engine):
            try:
                return self.workers[engine].run(scenario, variant)
            except HarnessError as error:
                return {"corpus": scenario["corpus"], "engine": engine, "seed": scenario["seed"],
                        "harness_error": str(error)}
        with concurrent.futures.ThreadPoolExecutor(2) as pool:
            futures = {engine: pool.submit(reading, engine) for engine in self.workers}
            return {engine: future.result() for engine, future in futures.items()}

    def close(self):
        for worker in self.workers.values():
            worker.kill()


def atoms_of(results):
    return {engine: {tuple(atom) for atom in normalize(result)} for engine, result in results.items()}


def atom_shape(atom):
    """The atom without client or op numbers, so one race seen on many seeds is shrunk once."""
    return tuple(part for part in atom if not isinstance(part, int))


def rate_exceeds(hits, runs, other_hits, other_runs):
    """True if an outcome seen `hits` times in `runs` runs is significantly more frequent than `other_hits` in `other_runs`.

    One-sided Fisher exact test. A rare outcome that both engines can show, such as a socket held after
    a lost reset, is noise unless one engine shows it far more often.
    """
    total, positives = runs + other_runs, hits + other_hits
    if not hits or not runs or not other_runs:
        return False
    tail = sum(math.comb(positives, x) * math.comb(total - positives, runs - x)
               for x in range(hits, min(positives, runs) + 1))
    return tail / math.comb(total, runs) < RATE_ALPHA


def divergent_atoms(counts, runs):
    """Atoms whose rate on one engine is significantly higher than on the other; counts[engine][atom] over runs[engine] runs."""
    atoms = set(counts["beam"]) | set(counts["nera"])
    def higher(engine, other):
        return sorted((atom for atom in atoms if rate_exceeds(counts[engine].get(atom, 0), runs[engine],
                                                               counts[other].get(atom, 0), runs[other])), key=repr)
    return {"beam_only": higher("beam", "nera"), "nera_only": higher("nera", "beam")}


def count_runs(results_list):
    """Per-engine atom counts and run counts over readings, leaving out runs where that engine's worker failed."""
    counts = {engine: {} for engine in ENGINES}
    runs = {engine: 0 for engine in ENGINES}
    for results in results_list:
        for engine, atoms in atoms_of(results).items():
            if "harness_error" in results[engine]:
                continue
            runs[engine] += 1
            for atom in atoms:
                counts[engine][atom] = counts[engine].get(atom, 0) + 1
    return counts, runs


def confirm(pair, scenario, first_results, reruns=RERUNS):
    """Rerun the seed and return the atom counts and run counts of all runs, with the reruns' readings."""
    traces = [pair.run(scenario) for _ in range(reruns)]
    counts, runs = count_runs([first_results] + traces)
    return counts, runs, traces


def reproduces(pair, scenario, engine, atom):
    """True if `atom` shows on `engine` in at least 3 of 5 runs while the other engine never shows it."""
    other = "nera" if engine == "beam" else "beam"
    hits = 0
    for _ in range(SHRINK_RUNS):
        atoms = atoms_of(pair.run(scenario))
        if atom in atoms[other]:
            return False
        hits += atom in atoms[engine]
    return hits >= SHRINK_NEEDED


def shrink_candidates(scenario):
    if scenario["corpus"] == "wire":
        for index in range(len(scenario["clients"])):
            if len(scenario["clients"]) > 1:
                yield {**scenario, "clients": scenario["clients"][:index] + scenario["clients"][index + 1:]}
        for index in range(len(scenario["storms"])):
            yield {**scenario, "storms": scenario["storms"][:index] + scenario["storms"][index + 1:]}
        for index, client in enumerate(scenario["clients"]):
            for position in range(len(client["steps"])):
                if len(client["steps"]) > 1:
                    steps = client["steps"][:position] + client["steps"][position + 1:]
                    clients = list(scenario["clients"])
                    clients[index] = {**client, "steps": steps}
                    yield {**scenario, "clients": clients}
            for position, step in enumerate(client["steps"]):
                if step["op"] == "send" and step["n"] > 1:
                    steps = list(client["steps"])
                    steps[position] = {**step, "n": step["n"] // 2}
                    clients = list(scenario["clients"])
                    clients[index] = {**client, "steps": steps}
                    yield {**scenario, "clients": clients}
        for field in ("netem", "nofile"):
            if scenario[field]:
                yield {**scenario, field: None}
    else:
        for index in range(len(scenario["ops"])):
            yield {**scenario, "ops": scenario["ops"][:index] + scenario["ops"][index + 1:]}
        for field in ("netem", "nofile"):
            if scenario[field]:
                yield {**scenario, field: None}


def shrink(pair, scenario, engine, atom):
    attempts = 0
    changed = True
    deadline = time.monotonic() + SHRINK_SECONDS
    while changed and attempts < SHRINK_ATTEMPTS and time.monotonic() < deadline:
        changed = False
        for candidate in shrink_candidates(scenario):
            attempts += 1
            if attempts > SHRINK_ATTEMPTS or time.monotonic() > deadline:
                break
            if reproduces(pair, candidate, engine, atom):
                scenario = candidate
                changed = True
                break
    return scenario


# ---------------------------------------------------------------- campaigns

def service_starved(results):
    """True when a wire service exited on its own with accept emfile.

    The 64-descriptor storm decides which accept fails, so the exit is a race of the OS and of the
    service's own accept loop. The clients that follow it are the engines' scheduling, not a behaviour
    to compare.
    """
    return any(result["corpus"] == "wire" and "service" in result and not result["service"]["up"]
               and result["service"]["exit"] == "emfile" for result in results.values())


def miss_record(result):
    """The harness's own observation of a rule miss (connections and late watch), if it took one."""
    return result.get("miss") or result.get("service", {}).get("miss")


def run_seed(pair, corpus, seed):
    scenario = GENERATORS[corpus](seed)
    results = pair.run(scenario)
    return scenario, results


def planted_check(args, work, variants):
    """Each planted bug must break a per-engine rule on a wire seed below 2,000 on both engines."""
    env = clean_env(work, args.schedulers)
    caught = {}

    def hunt(bug, engine):
        """First seed where the planted build breaks one of the bug's rules and the unplanted build does not."""
        worker = Worker(engine, args, work)
        try:
            for seed in range(PLANTED_SEED_LIMIT):
                scenario = generate_wire(seed)
                try:
                    planted = set(failed_rules(worker.run(scenario, bug), scenario))
                    if planted & PLANTED_RULES[bug]:
                        unplanted = set(failed_rules(worker.run(scenario, "base"), scenario))
                        new = (planted - unplanted) & PLANTED_RULES[bug]
                        if new:
                            return seed, sorted(new)
                except HarnessError:
                    continue
        finally:
            worker.kill()
        return None, []

    for bug in PLANTED_BUGS:
        build_variant(args.nera, variants, bug, env, planted_source(bug))
    with concurrent.futures.ThreadPoolExecutor(2 * len(PLANTED_BUGS)) as pool:
        futures = {(bug, engine): pool.submit(hunt, bug, engine) for bug in PLANTED_BUGS for engine in ENGINES}
        for (bug, engine), future in futures.items():
            seed, rules = future.result()
            caught[f"{bug}:{engine}"] = {"seed": seed, "rules": rules}
            emit(planted_bug=bug, engine=engine, caught_at_seed=seed, rules=rules)
    return caught


def campaign(args, work, out):
    """Run both corpora over the seed range; stop at the first confirmed difference."""
    pairs = [Pair(args, work) for _ in range(args.jobs)]
    free = list(pairs)
    free_lock = threading.Lock()
    counts = {engine: {rule: 0 for rule in RULES} for engine in ENGINES}
    detail = {engine: {} for engine in ENGINES}
    summary = {"seeds": 0, "divergences": [], "not_comparable": [], "per_corpus": {}}
    stop = threading.Event()
    lock = threading.Lock()
    shapes = set()

    def one(corpus, seed):
        if stop.is_set():
            return
        with free_lock:
            pair = free.pop()
        try:
            scenario, results = run_seed(pair, corpus, seed)
            seen = atoms_of(results)
            errored = any("harness_error" in result for result in results.values())
            starved = not errored and service_starved(results)
            row = {"corpus": corpus, "seed": seed, "failed": {}}
            for engine, result in results.items():
                failures = failed_rules(result, scenario)
                row["failed"][engine] = sorted(failures)
                if failures:
                    row.setdefault("detail", {})[engine] = failures
                    seen_miss = miss_record(result)
                    if seen_miss:
                        row.setdefault("miss", {})[engine] = seen_miss
                with lock:
                    for rule, text in failures.items():
                        counts[engine][rule] += 1
                        detail[engine].setdefault(rule, f"{corpus} seed {seed}: {text}")
            # A seed where an engine's worker failed has no reading to compare; it stays a miss for that engine.
            if starved:
                row["not_comparable"] = "service_emfile"
                with lock:
                    summary["not_comparable"].append({"corpus": corpus, "seed": seed})
            if seen["beam"] != seen["nera"] and not errored and not starved:
                counts_all, runs_all, traces = confirm(pair, scenario, results)
                diff = divergent_atoms(counts_all, runs_all)
                row["divergence"] = {**diff, "runs": runs_all}
                if diff["beam_only"] or diff["nera_only"]:
                    engine, atom = (("beam", diff["beam_only"][0]) if diff["beam_only"]
                                    else ("nera", diff["nera_only"][0]))
                    shape = (corpus, engine, atom_shape(atom))
                    with lock:
                        known = shape in shapes
                        shapes.add(shape)
                    entry = {"seed": seed, "corpus": corpus, "engine": engine, "atom": list(atom)}
                    if known:
                        entry["same_shape_as_earlier"] = True
                    else:
                        minimal = shrink(pair, scenario, engine, atom)
                        record = {**entry, "divergence": diff, "scenario": minimal,
                                  "original_scenario": scenario, "traces": pair.run(minimal),
                                  "first_runs": results}
                        (out / f"divergence-{corpus}-{seed}.json").write_text(json.dumps(record, indent=1))
                    with lock:
                        summary["divergences"].append(entry)
                    if not args.keep_going:
                        stop.set()
            with lock:
                summary["seeds"] += 1
                summary["per_corpus"][corpus] = summary["per_corpus"].get(corpus, 0) + 1
                with (out / "results.jsonl").open("a") as stream:
                    stream.write(json.dumps(row) + "\n")
                if summary["seeds"] % 50 == 0:
                    print(f"progress seeds={summary['seeds']} divergences={len(summary['divergences'])}",
                          flush=True)
        finally:
            with free_lock:
                free.append(pair)

    corpora = ("wire", "lifecycle") if args.corpus == "both" else (args.corpus,)
    jobs = [(corpus, seed) for corpus in corpora
            for seed in range(args.seed_start, args.seed_start + args.seeds)]
    try:
        with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
            for future in [pool.submit(one, *job) for job in jobs]:
                future.result()
    finally:
        for pair in pairs:
            pair.close()
    return counts, detail, summary


def verdict_lines(counts, detail, summary, planted):
    lines = []
    for engine in ENGINES:
        for rule in RULES:
            failed = counts[engine][rule]
            note = ""
            if failed:
                note = f" {failed} seeds, first: {detail[engine][rule]}"
                if engine == "beam":
                    note += " (BEAM breaks this rule: report the rule as a harness problem)"
            lines.append(f"{'FAIL' if failed else 'PASS'} {rule} {engine}{note}")
    differences = len(summary["divergences"])
    lines.append(f"{'FAIL' if differences else 'PASS'} confirmed_differences both {differences}")
    skipped = summary.get("not_comparable", [])
    if skipped:
        lines.append(f"NOTE not_comparable both {len(skipped)} seeds (service exit emfile): "
                     + ",".join(str(item["seed"]) for item in skipped[:20]))
    if planted is not None:
        missed = [key for key, item in planted.items() if item["seed"] is None]
        lines.append(f"{'FAIL' if missed else 'PASS'} planted_bugs both caught={len(planted) - len(missed)}"
                     f"/{len(planted)}{' missed=' + ','.join(missed) if missed else ''}")
    return lines


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--nera", type=Path, help="pinned native compiler")
    parser.add_argument("--seeds", type=int, default=0, help="seeds per corpus")
    parser.add_argument("--seed-start", type=int, default=0)
    parser.add_argument("--corpus", choices=("wire", "lifecycle", "both"), default="both")
    parser.add_argument("--schedulers", type=int, default=4, help="BEAM +S and NERA_SCHEDULERS value")
    parser.add_argument("--jobs", type=int, default=1, help="engine pairs run in parallel")
    parser.add_argument("--planted-bugs", action="store_true", help="first prove the harness catches three planted bugs")
    parser.add_argument("--keep-going", action="store_true",
                        help="rehearsal only: continue after a confirmed difference; later ones with a known shape"
                             " are counted but not shrunk")
    parser.add_argument("--out", type=Path, default=Path("echo-fuzz-out"))
    parser.add_argument("--engine-worker", choices=ENGINES, help=argparse.SUPPRESS)
    parser.add_argument("--work", help=argparse.SUPPRESS)
    parser.add_argument("--variants", type=Path, help=argparse.SUPPRESS)
    args = parser.parse_args()
    require((platform.system(), platform.machine()) == ("Linux", "x86_64"), "requires Linux x86-64")
    if args.engine_worker:
        worker_main(args)
        return
    if args.nera is None:
        parser.error("--nera is required")
    args.nera = args.nera.resolve(strict=True)
    args.out.mkdir(parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix="echo-fuzz-"))
    try:
        env = clean_env(work, args.schedulers)
        (work / "variants").mkdir()
        args.variants = work / "variants"
        otp = check_otp(work, env, args.schedulers)
        base = build_variant(args.nera, args.variants, "base", env, lifecycle=args.corpus != "wire")
        emit(otp_erts_backend=otp, schedulers=args.schedulers, source_sha256=digest(base / SOURCE.name),
             compiler_sha256=digest(args.nera), beam_sha256=digest(base / "echo_server.beam"),
             native_sha256=digest(base / "echo_server"), seeds=args.seeds, corpus=args.corpus)
        planted = planted_check(args, work, args.variants) if args.planted_bugs else None
        counts = {engine: {rule: 0 for rule in RULES} for engine in ENGINES}
        detail = {engine: {} for engine in ENGINES}
        summary = {"seeds": 0, "divergences": [], "not_comparable": [], "per_corpus": {}}
        if args.seeds:
            counts, detail, summary = campaign(args, work, args.out)
        lines = verdict_lines(counts, detail, summary, planted)
        print("\n".join(lines), flush=True)
        (args.out / "fuzz-summary.json").write_text(json.dumps(
            {"summary": summary, "rule_failures": counts, "planted": planted, "lines": lines,
             "schedulers": args.schedulers, "otp_erts_backend": otp}, indent=1))
        ok = not any(line.startswith("FAIL") for line in lines)
        if args.seeds or planted:
            emit(result="fuzz_complete", seeds=summary["seeds"], passed=ok,
                 stopped_early=bool(summary["divergences"]))
        raise SystemExit(0 if ok else 1)
    finally:
        shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    main()
