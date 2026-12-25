#!/usr/bin/env python3
"""Run the logger regression programs natively and on BEAM and compare output.

Each tests/logger_*.erl is built with a one-line entry module that calls its
test/0, run under TZ=Europe/Paris, and compared byte for byte (stdout and exit
status) with the same module compiled by erlc and run by erl on the installed
OTP. Helper modules named in a `%% MODULES:` line go with it. Needs a built
compiler (target/release/nera, or --nera) and erl/erlc on PATH; exits 77 and
says so when OTP is missing, never a silent pass.
"""
import argparse, os, re, shutil, subprocess, sys, tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def modules_for(source: Path):
    text = source.read_text()
    match = re.search(r"%% MODULES:(.*)", text)
    return [source.parent / name for name in match.group(1).split()] if match else []


def run_beam(source: Path, work: Path):
    beam = work / "beam"
    beam.mkdir()
    for path in [source] + modules_for(source):
        module = re.search(r"-module\(([a-z0-9_]+)\)", path.read_text()).group(1)
        shutil.copy(path, beam / f"{module}.erl")
    subprocess.run(["erlc", "-o", str(beam)] + [str(p) for p in beam.glob("*.erl")],
                   check=True, capture_output=True, text=True)
    module = source.stem
    return subprocess.run(
        ["erl", "-noshell", "-pa", str(beam), "-eval", f"{module}:test(), halt()."],
        capture_output=True, text=True, cwd=work,
        env={**os.environ, "TZ": "Europe/Paris"})


def run_native(nera: str, source: Path, work: Path):
    native = work / "native"
    native.mkdir()
    entry = native / "main.erl"
    entry.write_text(f"-module(main).\n-export([start/0]).\nstart() -> {source.stem}:test(), ok.\n")
    exe = native / "program"
    build = subprocess.run([nera, "build", str(entry), str(source)] +
                           [str(p) for p in modules_for(source)] + ["-o", str(exe)],
                           capture_output=True, text=True)
    if build.returncode != 0:
        return build
    return subprocess.run([str(exe)], capture_output=True, text=True, cwd=native,
                          env={**os.environ, "TZ": "Europe/Paris"})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--nera", default=str(ROOT / "target/release/nera"))
    parser.add_argument("names", nargs="*", help="test names; default: every logger_*")
    args = parser.parse_args()
    if not (shutil.which("erl") and shutil.which("erlc")):
        print("erl and erlc are required to compare with BEAM; not run", file=sys.stderr)
        return 77
    names = args.names or sorted(p.stem for p in (ROOT / "tests").glob("logger_*.erl"))
    failed = 0
    for name in names:
        source = ROOT / "tests" / f"{name}.erl"
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            beam = run_beam(source, work)
            native = run_native(args.nera, source, work)
        marker = re.search(r"%% EXPECT: (\S+)", source.read_text()).group(1)
        same = (beam.returncode == native.returncode and beam.stdout == native.stdout
                and marker in beam.stdout.split())
        print(f"{'PASS' if same else 'FAIL'}  {name}")
        if not same:
            failed += 1
            print("--- BEAM", beam.returncode, "\n" + beam.stdout + beam.stderr)
            print("--- native", native.returncode, "\n" + native.stdout + native.stderr)
    return 1 if failed else 0


sys.exit(main())
