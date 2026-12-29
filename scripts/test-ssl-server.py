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
        expected = [
            "proof: ownership transfer, h2 and bidirectional data",
            "proof: trust ca.pem required true client cert true result accepted",
            "proof: trust ca.pem required true client cert false result rejected",
            "proof: trust ca.pem required default client cert false result rejected",
            "proof: trust ca.pem required false client cert false result accepted_without_cert",
            "proof: trust other_ca.pem required true client cert true result rejected",
            "proof: hello continue",
            "proof: hello deferred",
            "proof: hello cancel",
            "proof: missing identity reported",
            "proof: oversized record rejected",
        ]
        for name, command in zip(("Nera", "BEAM"), commands):
            run_env = dict(env, SSL_E2E_NATIVE="1") if name == "Nera" else env
            result = subprocess.run(command, env=run_env, capture_output=True, text=True, timeout=30)
            lines = result.stdout.splitlines()
            proof = [line for line in lines if line.startswith("proof:")]
            if result.returncode or "ssl_server_e2e ok" not in lines or proof != expected:
                print(f"{name} failed ({result.returncode}):\n{result.stdout}\n{result.stderr}")
                return 1
            print(f"{name}: ssl_server_e2e ok")
            print("\n".join(proof))
    return 0


if __name__ == "__main__":
    sys.exit(main())
