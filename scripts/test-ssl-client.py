#!/usr/bin/env python3
"""Check Nera's ssl client against BEAM's ssl server, and against BEAM's client.

Intent (NERA-741): the ssl client calls behave as OTP's do against a local CA.
The script starts tests/ssl_e2e/server.escript on BEAM (several listeners with
their own certificates), builds tests/ssl_e2e/ssl_client_e2e.erl with Nera and
runs it, runs the same module on BEAM against the same server, and requires the
two outputs to match line for line. It then checks what the server saw: the
half-close and the dropped connection.

Needs a debug or release Nera build (cargo build -p nera), erl, erlc and escript.
Exit 0 pass, 1 mismatch, 77 skipped (a tool is missing).

    scripts/test-ssl-client.py [--nera PATH]
"""
import argparse
import difflib
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parent.parent
E2E = ROOT / "tests" / "ssl_e2e"
FIXTURES = ROOT / "tests" / "ssl_fixtures"


def find_nera(arg):
    if arg:
        return Path(arg)
    for name in ("release", "debug"):
        candidate = ROOT / "target" / name / "nera"
        if candidate.exists():
            return candidate
    return None


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--nera")
    parser.add_argument("--keep", help="write both outputs and the server log to this folder")
    args = parser.parse_args()
    nera = find_nera(args.nera)
    for tool in ("erl", "erlc", "escript"):
        if shutil.which(tool) is None:
            print(f"skipped: {tool} not found")
            return 77
    if nera is None or not nera.exists():
        print("skipped: no Nera build (cargo build -p nera)")
        return 77

    with tempfile.TemporaryDirectory(prefix="nera-ssl-") as tmp:
        tmp = Path(tmp)
        ports = tmp / "ports.txt"
        server = subprocess.Popen(
            ["escript", str(E2E / "server.escript"), str(ports), str(FIXTURES)],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        try:
            for _ in range(100):
                if ports.exists() and ports.read_text().count("\n") >= 6:
                    break
                time.sleep(0.1)
            else:
                print("the BEAM server did not start")
                return 1
            env = dict(os.environ, SSL_E2E_PORTS=str(ports), SSL_E2E_DIR=str(FIXTURES))

            subprocess.run([str(nera), "build", str(E2E / "ssl_client_e2e.erl"),
                            "-e", "ssl_client_e2e:main", "-o", str(tmp / "client")],
                           check=True, capture_output=True)
            native = subprocess.run([str(tmp / "client")], env=dict(env, SSL_E2E_NATIVE="1"), capture_output=True, text=True, timeout=120)

            subprocess.run(["erlc", "-o", str(tmp), str(E2E / "ssl_client_e2e.erl")], check=True)
            beam = subprocess.run(
                ["erl", "-noshell", "-pa", str(tmp), "-eval",
                 "ssl:start(), ssl_client_e2e:main(), halt()."],
                env=env, capture_output=True, text=True, timeout=120)
        finally:
            try:
                server_log, _ = server.communicate(timeout=10)
            except subprocess.TimeoutExpired:
                server.kill()
                server_log, _ = server.communicate()

        def lines(run):
            # BEAM's logger reports each fatal alert on standard output; Nera's
            # runtime prints its reactor statistics on exit.
            noise = ("reactor stats", "=NOTICE", "TLS client:", "TLS server:", "Description:")
            return [l for l in run.stdout.splitlines()
                    if l.strip() and not l.startswith(noise) and not l.startswith(" ") and not l.startswith("native: ")]

        failed = False
        for expected in ("native: an expired request is refused: {error,timeout}",
                         "native: and changes nothing: {ok,[{active,false}]}",
                         "native: close without time: {error,timeout}",
                         "native: an unterminated line is cut at packet_size: 100",
                         "native: a receive that ran out of time with bytes buffered is refused: {error,timeout}",
                         'native: the buffered bytes stay unread for a zero-timeout poll: {ok,<<"2\\n">>}',
                         "native: send_timeout given at connect is reported: {ok,[{send_timeout,250}]}",
                         "native: and setopts changes it: {ok,[{send_timeout,infinity}]}",
                         "native: a bad send_timeout is refused: error",
                         "native: an upgraded socket reports its inherited send_timeout: {ok,[{send_timeout,700}]}",
                         "native: and a later update reaches the TCP socket: {ok,[{send_timeout,900}]}",
                         "native: a send to a peer that stopped reading times out: {error,timeout}",
                         "native: and returns near the send_timeout: true",
                         "native: and the transport is released when send returns: error",
                         "native: and the connection ends: down",
                         "native: and later calls see it closed: {error,closed}",
                         "native: an empty send after the transport is gone is closed: {error,closed}",
                         'native: one message of an active count of one: [<<"m1\\n">>,ssl_passive]',
                         'native: then the rest and the error: [<<"m2\\n">>,<<"bye\\n">>,ssl_error]',
                         "native: an invalid header after the end is reported: invalid_packet",
                         "native: and the process finishes after the invalid header: down",
                         "native: and returns at once: true",
                         "native: a receive whose time is long past is refused: {error,timeout}",
                         'native: the data is still there for the next read: {ok,<<"kept\\n">>}',
                         "native: a send that waited past send_timeout is refused: {error,timeout}",
                         'native: and was never written: {ok,<<"next\\n">>}',
                                                  "native: the transport is released when it returns: error",
                         "native: and the connection process then finishes: down",
                         "native: a line that reaches packet_size in two records is delivered: 100",
                         "native: a mismatched key is refused: error",
                         "native: the tcp options are unchanged: {ok,[{nodelay,false}]}",
                         "native: the tcp socket is still open: ok",
                         'native: the valid records before the damaged one, then the error: [<<"m1\\n">>,<<"m2\\n">>,<<"bye\\n">>,ssl_error]',
                         'native: the rest of the last record, then the next record: [<<"\\n">>,<<"m3\\n">>]',
                         "native: the connection process finishes: down",
                         "native: an incomplete packet then a bad record reports the error: [ssl_error]",
                         "native: and the connection process finishes: down",
                         'native: active once hands over one record per message: [<<"m1\\n">>,<<"m2\\n">>,<<"m3\\n">>,<<"m4\\n">>,<<"m5\\n">>,<<"m6\\n">>]'):
            if expected not in native.stdout:
                print(f"the native client did not print: {expected}")
                failed = True
        if args.keep:
            keep = Path(args.keep)
            keep.mkdir(parents=True, exist_ok=True)
            (keep / "nera.txt").write_text(native.stdout + native.stderr)
            (keep / "beam.txt").write_text("\n".join(lines(beam)) + "\n" + beam.stderr)
            (keep / "server.log").write_text(server_log)
        if native.returncode != 0:
            print("native client failed:", native.returncode)
            print(native.stdout[-3000:], native.stderr[-3000:])
            failed = True
        if beam.returncode != 0:
            print("BEAM client failed:", beam.returncode)
            print(beam.stdout[-3000:], beam.stderr[-3000:])
            failed = True
        if lines(native) != lines(beam):
            print("native and BEAM outputs differ:")
            for diff in difflib.unified_diff(lines(beam), lines(native), "beam", "nera", lineterm=""):
                print(diff)
            failed = True
        if not lines(native) or lines(native)[-1] != "ssl_client_e2e ok":
            print("the native run did not reach its end")
            failed = True
        # Each run shuts the write side once and sees the connection dropped once.
        eofs = server_log.count("good waiteof-eof")
        if eofs < 2:
            print(f"the server saw {eofs} end-of-data events from the two shutdown calls, expected at least 2")
            print(server_log)
            failed = True
        # Each run asks for two orderly closes and two aborts; the server's own
        # log is the independent record that the two endings were different.
        for event, word in (("good closed", "orderly closes"), ("good abort", "aborts")):
            seen = server_log.count(event)
            if seen < 4:
                print(f"the server logged {seen} {word} from the two runs, expected at least 4")
                print(server_log)
                failed = True
        if failed:
            return 1
        print(f"ok: {len(lines(native))} lines match between Nera and BEAM; server saw {eofs} half-closes")
        return 0


if __name__ == "__main__":
    sys.exit(main())
