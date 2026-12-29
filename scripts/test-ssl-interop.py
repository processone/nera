#!/usr/bin/env python3
"""Exercise Nera and BEAM as each other's TLS client and server.

Intent (NERA-742): server handshakes, client authentication and ClientHello
pause work across runtimes, not only between two instances of one runtime.
Intent (NERA-824): a server that shuts down its write side keeps reading until
the client closes, at TLS 1.2 and TLS 1.3.
"""
import os
from pathlib import Path
import queue
import shutil
import subprocess
import sys
import tempfile
import threading

ROOT = Path(__file__).resolve().parent.parent
FIXTURE = ROOT / "tests/ssl_e2e/ssl_cross_peer.erl"
NERA = ROOT / "target/release/nera"


def run_pair(server_cmd, client_cmd, mode, env):
    server_env = dict(env, SSL_INTEROP_ROLE="server", SSL_INTEROP_MODE=mode)
    server = subprocess.Popen(server_cmd, env=server_env, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE, text=True, bufsize=1)
    first_line = queue.Queue(maxsize=1)
    reader = threading.Thread(target=lambda: first_line.put(server.stdout.readline()), daemon=True)
    reader.start()
    try:
        line = first_line.get(timeout=15).strip()
        if not line.startswith("PORT "):
            raise RuntimeError(f"server did not announce a port: {line!r}")
        port = int(line.removeprefix("PORT "))
        client_env = dict(env, SSL_INTEROP_ROLE="client", SSL_INTEROP_MODE=mode,
                          SSL_INTEROP_PORT=str(port))
        client = subprocess.run(client_cmd, env=client_env, capture_output=True, text=True, timeout=25)
        output, error = server.communicate(timeout=25)
        if (client.returncode or server.returncode or f"CLIENT {mode}" not in client.stdout.splitlines()
                or f"SERVER {mode}" not in output.splitlines()):
            raise RuntimeError(f"{mode}: client {client.returncode} {client.stdout} {client.stderr}; "
                               f"server {server.returncode} {output} {error}")
        return f"SERVER {mode}; CLIENT {mode}"
    finally:
        if server.poll() is None:
            server.kill()
            server.wait()
        reader.join(timeout=5)


def main():
    if not NERA.exists() or not all(shutil.which(x) for x in ("erl", "erlc")):
        print("missing release Nera, erl or erlc")
        return 77
    with tempfile.TemporaryDirectory(prefix="nera-ssl-cross-") as temp:
        binary = Path(temp) / "cross-peer"
        subprocess.run([str(NERA), "build", str(FIXTURE), "-e", "ssl_cross_peer:main",
                        "-o", str(binary)], check=True)
        subprocess.run(["erlc", "-o", temp, str(FIXTURE)], check=True)
        beam = ["erl", "+S", "2", "-noshell", "-pa", temp, "-eval", "ssl_cross_peer:main(), halt()."]
        native = [str(binary)]
        env = dict(os.environ, SSL_E2E_DIR=str(ROOT / "tests/ssl_fixtures"),
                   ERL_CRASH_DUMP=str(Path(temp) / "erl_crash.dump"))
        for server_name, server_cmd, client_name, client_cmd in (
                ("Nera", native, "BEAM", beam), ("BEAM", beam, "Nera", native)):
            for mode in ("basic", "auth", "reject", "auth13", "reject13", "pause",
                         "halfclose12", "halfclose13"):
                proof = run_pair(server_cmd, client_cmd, mode, env)
                print(f"{server_name} server, {client_name} client: {proof}", flush=True)
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (RuntimeError, subprocess.SubprocessError, queue.Empty) as error:
        print(f"interop failed: {error}", file=sys.stderr)
        sys.exit(1)
