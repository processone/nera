#!/usr/bin/env python3
"""Compare the server ownership and handshake journey on Nera and BEAM.

Intent (NERA-742): transport ownership may move before ssl:handshake/3.
"""
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parent.parent
FIXTURE = ROOT / "tests/ssl_e2e/ssl_server_e2e.erl"
NERA = ROOT / "target/release/nera"


def main():
    if not NERA.exists() or not all(shutil.which(x) for x in ("erl", "erlc")):
        print("missing release Nera, erl or erlc")
        return 77
    env = dict(os.environ, SSL_E2E_DIR=str(ROOT / "tests/ssl_fixtures"))
    with tempfile.TemporaryDirectory(prefix="nera-ssl-server-") as temp:
        binary = Path(temp) / "server-test"
        subprocess.run([str(NERA), "build", str(FIXTURE), "-e", "ssl_server_e2e:main",
                        "-o", str(binary)], check=True)
        subprocess.run(["erlc", "-o", temp, str(FIXTURE)], check=True)
        commands = ([str(binary)], ["erl", "+S", "2", "-noshell", "-pa", temp,
                                    "-eval", "ssl_server_e2e:main(), halt()."])
        for name, command in zip(("Nera", "BEAM"), commands):
            result = subprocess.run(command, env=env, capture_output=True, text=True, timeout=30)
            if result.returncode or "ssl_server_e2e ok" not in result.stdout.splitlines():
                print(f"{name} failed ({result.returncode}):\n{result.stdout}\n{result.stderr}")
                return 1
            print(f"{name}: ssl_server_e2e ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())
