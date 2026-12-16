#!/usr/bin/env python3
"""Drive native TCP reset assertions with an abortive loopback peer."""

import argparse
import os
from pathlib import Path
import socket
import struct
import subprocess
import tempfile


ROOT = Path(__file__).resolve().parent.parent


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--macos-fallback", action="store_true",
                        help="expect the finite-read reset result measured on the macOS std fallback")
    args = parser.parse_args()
    compiler = args.compiler.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="nera tcp peer reset ") as work:
        exe = Path(work) / ("tcp_peer_reset.exe" if os.name == "nt" else "tcp_peer_reset")
        subprocess.run(
            [str(compiler), "build", str(ROOT / "tests/tcp_peer_reset.erl"),
             "-j", "1", "-o", str(exe), "-e", "tcp_peer_reset:test"],
            cwd=ROOT, timeout=60, check=True,
        )
        with socket.socket() as listener:
            listener.bind(("127.0.0.1", 0))
            listener.listen(2)
            listener.settimeout(8)
            env = dict(os.environ, NERA_TEST_TCP_RESET_PORT=str(listener.getsockname()[1]))
            env.pop("NERA_TEST_TCP_RESET_MACOS_FALLBACK", None)
            if args.macos_fallback:
                env["NERA_TEST_TCP_RESET_MACOS_FALLBACK"] = "1"
            with subprocess.Popen([str(exe)], stdout=subprocess.PIPE, text=True, env=env) as run:
                try:
                    for marker in (b"P", b"A"):
                        peer, _ = listener.accept()
                        with peer:
                            peer.settimeout(5)
                            if peer.recv(1) != marker:
                                raise RuntimeError(f"missing ready marker {marker!r}")
                            # Winsock's linger members are unsigned shorts; POSIX uses ints.
                            fmt = "HH" if os.name == "nt" else "ii"
                            peer.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack(fmt, 1, 0))
                    stdout, _ = run.communicate(timeout=10)
                finally:
                    if run.poll() is None:
                        run.kill()
                print(stdout, end="")
                if run.returncode != 0 or "tcp_peer_reset_ok" not in stdout.splitlines():
                    raise SystemExit(f"native peer reset fixture failed: exit {run.returncode}")


if __name__ == "__main__":
    main()
