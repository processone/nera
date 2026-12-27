#!/usr/bin/env python3
"""Every OTP function in scripts/otp-coverage-files-sockets.txt must resolve.

Builds a probe module that calls each listed function and runs `nera check`
on it, as NERA-716's coverage report did. A control probe that adds a call to
a function that does not exist must fail, so a passing run cannot come from a
check that accepts anything.

A passing run states that the names resolve, not that every call works: the
DEFERRED calls resolve but answer `{error, enotsup}` or do less than OTP, and
the report lists them so the result is not read as full support.

usage: scripts/test-otp-coverage-d.py [path/to/nera]
"""
import os
import subprocess
import sys
import tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
LIST = os.path.join(ROOT, "scripts", "otp-coverage-files-sockets.txt")
# The check runs in a temporary folder, so a relative path must be made absolute first.
NERA = os.path.abspath(sys.argv[1]) if len(sys.argv) > 1 else os.path.join(ROOT, "target", "release", "nera")


# Calls that resolve but are not implemented to OTP's behavior, with what is missing.
DEFERRED = {
    "inet:getfd/1": "answers {error, enotsup}: sockets have no file descriptor to give",
    "inet_res:nnslookup/5": "answers {error, enotsup}: there is no DNS client",
    "file:script/1": "returns the last literal term; it does not evaluate expressions",
}


# Calls that work with a stated limit; each is a documented difference from OTP,
# not a stub. The static probe cannot tell them from full support.
PARTIAL = {
    "file:consult/1": "literal terms only; no expressions",
    "file:open/2": "every handle is raw; the sync and compressed modes are rejected",
    "inet:getifaddrs/0": "IPv4 addresses on Unix only; {error, enotsup} elsewhere",
    "inet:getstat/1": "recv_max, recv_dvi, send_max and send_pend are always 0",
    "inet:getstat/2": "recv_max, recv_dvi, send_max and send_pend are always 0",
    "inet_res:getbyname/2": "address records only, through the system resolver",
    "inet_res:getbyname/3": "address records only; the timeout bounds the caller's wait, not the lookup",
    "filelib:wildcard/2": "only * and ? in patterns; Unix paths",
    "file:pwrite/3": "append-mode handles write at the end on Linux and are rejected on Windows",
    "gen_tcp:connect/4": "IPv4 only; the timeout bounds the caller's whole wait, but a system name lookup already running is not interrupted",
    "gen_udp:open/1": "passive IPv4 sockets only",
    "gen_udp:open/2": "passive IPv4 sockets only",
    "net:getaddrinfo/2": "IPv4 only; named services are not resolved on Windows",
}


def listed():
    with open(LIST) as f:
        return [l.strip() for l in f if l.strip() and not l.startswith("#")]


def probe(mfas):
    lines = ["-module(probe).", "-compile(export_all).", "-compile(nowarn_export_all)."]
    for i, mfa in enumerate(mfas):
        name, arity = mfa.rsplit("/", 1)
        args = ", ".join(f"X{n}" for n in range(1, int(arity) + 1))
        lines.append(f"c{i}({args}) -> {name}({args}).")
    return "\n".join(lines) + "\n"


def check(mfas):
    with tempfile.TemporaryDirectory() as tmp:
        path = os.path.join(tmp, "probe.erl")
        with open(path, "w") as f:
            f.write(probe(mfas))
        run = subprocess.run([NERA, "check", "--no-warnings", path], capture_output=True, text=True, cwd=tmp)
        return run.returncode, run.stdout + run.stderr


def main():
    mfas = listed()
    assert len(mfas) == 92, f"expected the report's 92 functions, found {len(mfas)}"
    code, out = check(mfas)
    if code != 0:
        print(out)
        print("FAIL: listed functions do not resolve")
        return 1
    control_code, _ = check(mfas + ["nera_no_such_module:nothing/0"])
    if control_code == 0:
        print("FAIL: the check accepted a call to a missing module")
        return 1
    unknown = sorted((set(DEFERRED) | set(PARTIAL)) - set(mfas))
    assert not unknown, f"deferred or partial calls not in the list: {unknown}"
    full = len(mfas) - len(DEFERRED) - len(PARTIAL)
    print(f"PASS: all {len(mfas)} functions resolve; a missing one is rejected")
    print("Resolving is all this probe shows. By the notes in FEATURES.md:")
    print(f"{len(DEFERRED)} are deferred and {len(PARTIAL)} have a limit listed here; "
          f"for the other {full} this probe records no limit, and FEATURES.md is the inventory of each call's limits.")
    for title, group in (("With a limit", PARTIAL), ("Deferred", DEFERRED)):
        print(f"{title}:")
        for name, why in sorted(group.items()):
            print(f"  {name}: {why}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
