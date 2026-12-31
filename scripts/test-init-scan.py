#!/usr/bin/env python3
"""Exercise the restart and standard-input scanner on native Nera and OTP."""
import argparse
import os
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
RESTART = ROOT / "tests/restart_fixtures/init_restart_compat.erl"
SCANNER = ROOT / "tests/scan_fixtures/stdin_driver.erl"
INPUT = (ROOT / "tests/scan_fixtures/stdin_input.txt").read_bytes()


def run(command, *, cwd, env=None, data=None):
    return subprocess.run(command, cwd=cwd, env=env, input=data,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                          timeout=120, check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--nera", default=str(ROOT / "target/release/nera"))
    args = parser.parse_args()
    compiler = str(Path(args.nera).resolve())
    with tempfile.TemporaryDirectory(prefix="nera-init-scan-") as temporary:
        work = Path(temporary)
        suffix = ".exe" if os.name == "nt" else ""
        native_restart = work / ("restart" + suffix)
        native_scanner = work / ("scanner" + suffix)
        for source, entry, binary in ((RESTART, "init_restart_compat:start", native_restart),
                                      (SCANNER, "stdin_driver:test", native_scanner)):
            run([compiler, "build", "-j", "1", str(source), "-e", entry, "-o", str(binary)], cwd=work)
        run(["erlc", "-o", str(work), str(RESTART), str(SCANNER)], cwd=work)
        for runtime, command in (("native", [str(native_restart)]),
                                 ("OTP", ["erl", "+S", "2:2", "-noshell", "-pa", str(work),
                                          "-s", "init_restart_compat", "start"])):
            marker = work / (runtime + "-restart-marker")
            env = dict(os.environ, NERA_RESTART_MARKER=str(marker))
            result = run(command, cwd=work, env=env)
            assert result.stdout == b"restart completed in the original OS process\n", result.stdout
            assert not marker.exists() and not Path(str(marker) + ".stopped").exists()
            print(f"{runtime}: restart passed", flush=True)
        for runtime, command in (("native", [str(native_scanner)]),
                                 ("OTP", ["erl", "+S", "2:2", "-noshell", "-pa", str(work),
                                          "-eval", "ok=stdin_driver:test(),halt()."])):
            result = run(command, cwd=work, data=INPUT)
            assert result.stdout == b"", result.stdout
            print(f"{runtime}: standard-input scanner passed", flush=True)


if __name__ == "__main__":
    main()
