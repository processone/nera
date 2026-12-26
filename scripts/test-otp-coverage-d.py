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
NERA = sys.argv[1] if len(sys.argv) > 1 else os.path.join(ROOT, "target", "release", "nera")


# Calls that resolve but are not implemented to OTP's behavior, with what is missing.
DEFERRED = {
    "inet:getfd/1": "answers {error, enotsup}: sockets have no file descriptor to give",
    "inet_res:nnslookup/5": "answers {error, enotsup}: there is no DNS client",
    "file:script/1": "returns the last literal term; it does not evaluate expressions",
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
    unknown = sorted(set(DEFERRED) - set(mfas))
    assert not unknown, f"deferred calls not in the list: {unknown}"
    print(f"PASS: all {len(mfas)} functions resolve; a missing one is rejected")
    print(f"{len(mfas) - len(DEFERRED)} are supported; {len(DEFERRED)} are deferred:")
    for name, why in sorted(DEFERRED.items()):
        print(f"  {name}: {why}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
