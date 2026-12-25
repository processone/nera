#!/usr/bin/env python3
"""Run the Gate 4 deploy and rollback sequence on a clean Linux x86-64 target; see echo_gate.md."""

import argparse
import json
import os
from pathlib import Path
import platform
import shutil
import socket
import sys
import tempfile
import time
import traceback

# The bundle's kit directory may be writable; a __pycache__ there would no longer match the manifest.
sys.dont_write_bytecode = True
import echo_deploy as kit  # noqa: E402

# A restart replaces the process: SIGTERM, exit, a new boot to the ready line. Both engines boot well under this.
GAP_LIMIT_MS = 5000
IDLE_END_SECONDS = 2
EMFILE_REASON = "{acceptor_stopped,{accept_failed,emfile}}"


def require(condition, detail):
    if not condition:
        raise AssertionError(detail)


def os_release():
    try:
        for line in Path("/etc/os-release").read_text().splitlines():
            if line.startswith("PRETTY_NAME="):
                return line.split("=", 1)[1].strip('"')
    except FileNotFoundError:
        pass
    return None


def running_executable(pid, slot, manifest):
    """The live process runs the manifest's exact file: compare the bytes /proc maps for it."""
    exe = os.readlink(f"/proc/{pid}/exe")
    require(exe == slot["main"], f"service runs {exe}, not {slot['main']}")
    expected = manifest["files"][manifest["engines"][slot["engine"]]["main"]]["sha256"]
    digest = kit.sha256(f"/proc/{pid}/exe")
    require(digest == expected, f"running executable sha256 {digest} differs from the manifest's {expected}")
    return {"pid": pid, "exe": exe, "sha256": digest}


def mapped_paths(pid):
    paths = set()
    for line in Path(f"/proc/{pid}/maps").read_text().splitlines():
        fields = line.split(maxsplit=5)
        if len(fields) == 6 and fields[5].startswith("/"):
            paths.add(fields[5])
    return sorted(paths)


def exchanged_client():
    sock = socket.create_connection(("127.0.0.1", kit.PORT), timeout=kit.HEALTH_SECONDS)
    payload = b"before restart\x00\xff\r\n"
    sock.sendall(payload)
    got = kit.receive(sock, time.monotonic() + kit.HEALTH_SECONDS, len(payload), "idle client")
    require(got == payload, "idle client: wrong echo before restart")
    return sock


def idle_ending(sock):
    """How an idle connection ends when its service process is replaced: EOF or reset, no bytes, no hang."""
    sock.settimeout(IDLE_END_SECONDS)
    try:
        data = sock.recv(1)
    except ConnectionResetError:
        return "reset"
    except socket.timeout:
        raise AssertionError(f"idle client still open {IDLE_END_SECONDS} s after the restart") from None
    finally:
        sock.close()
    require(data == b"", f"idle client received {data!r} after the restart")
    return "eof"


class Gate:
    def __init__(self, bundle, prefix, out, expect_native):
        self.bundle = bundle
        self.paths = kit.Paths(prefix)
        self.out = out
        self.expect_native = expect_native
        self.manifest = kit.load_manifest(bundle)
        self.results = []

    def step(self, name, function):
        started = time.monotonic()
        try:
            detail = function()
            verdict = "PASS"
        except (AssertionError, kit.DeployError, OSError) as error:
            detail = {"error": str(error), "trace": traceback.format_exc()}
            verdict = "FAIL"
        record = {"step": name, "verdict": verdict, "seconds": round(time.monotonic() - started, 3), "detail": detail}
        self.results.append(record)
        kit.emit(**record)
        return verdict == "PASS"

    def slot(self):
        return kit.current_slot(self.paths)

    def clean_target(self):
        require((platform.system(), platform.machine()) == ("Linux", "x86_64"), "requires Linux x86-64")
        beam = kit.find_beam()
        require(not beam, f"target already has Erlang/OTP: {beam}")
        compiler = shutil.which("nera")
        require(compiler is None, f"target has the nera compiler at {compiler}")
        require(not self.paths.current.exists(), f"{self.paths.prefix} already has an installation")
        return {"os": os_release(), "kernel": platform.release(), "glibc": kit.version_text(kit.glibc_version()),
                "python": platform.python_version(), "beam_found": beam, "nera_found": compiler}

    def bundle_matches(self):
        problems = kit.verify_files(self.bundle, self.manifest)
        require(not problems, f"bundle differs from its manifest: {problems}")
        require(self.manifest["dependencies"] is not None, "bundle was packaged without runtime dependencies")
        inputs = self.manifest["inputs"]
        if self.expect_native:
            require(inputs["native_sha256"] == self.expect_native,
                    f"native artifact {inputs['native_sha256']} is not the expected {self.expect_native}")
        native = self.manifest["dependencies"]["native/echo_server"]
        beam = self.manifest["dependencies"][f"beam/erts-{kit.ERTS_VERSION}/bin/beam.smp"]
        return {"inputs": inputs, "built": self.manifest["built"], "glibc_required": self.manifest["glibc_required"],
                "native_needs": native["needed"], "native_interpreter": native["interpreter"],
                "beam_needs": beam["needed"], "files": len(self.manifest["files"])}

    def tampered_bundle_refused(self):
        with tempfile.TemporaryDirectory(prefix="echo-tampered-") as scratch:
            copy = Path(scratch) / "bundle"
            shutil.copytree(self.bundle, copy)
            target = copy / "native" / "echo_server"
            data = bytearray(target.read_bytes())
            data[len(data) // 2] ^= 0x01
            target.write_bytes(bytes(data))
            prefix = kit.Paths(Path(scratch) / "prefix")
            try:
                kit.install(copy, prefix)
            except kit.DeployError as error:
                require("native/echo_server: sha256 differs" in str(error), f"refused for another reason: {error}")
                require(not prefix.current.exists(), "a refused install left an installation")
                return {"refused": str(error)}
        raise AssertionError("install accepted a bundle whose native artifact was changed")

    def install(self):
        result = kit.install(self.bundle, self.paths)
        require(result["engine"] == "nera", f"first install points at {result['engine']}")
        return result

    def start_native(self):
        started = kit.start(self.paths)
        probe = kit.health()
        slot = self.slot()
        running = running_executable(started["pid"], slot, self.manifest)
        beam_root = str(self.paths.releases / slot["release_id"] / "beam")
        maps = mapped_paths(started["pid"])
        require(not [m for m in maps if m.startswith(beam_root)], "native service maps files of the BEAM release")
        return {"start": started, "health": probe, "running": running, "mapped": maps}

    def graceful_restart(self, engine):
        require(self.slot()["engine"] == engine, f"expected {engine} to be current")
        idle = exchanged_client()
        restarted = kit.restart(self.paths)
        ending = idle_ending(idle)
        old = restarted["old"]
        require(old["requested"] == "restart", f"old process exit was not requested: {old}")
        require(not old["killed"], "old process needed SIGKILL")
        require(not old["leftovers"], "old process left processes in its group")
        require(old["signal"] == "SIGTERM" or old["code"] == 0, f"old process ended with {old}")
        require(restarted["gap_ms"] <= GAP_LIMIT_MS, f"restart took {restarted['gap_ms']} ms")
        probe = kit.health()
        running = running_executable(restarted["pid"], self.slot(), self.manifest)
        require(running["pid"] != old["pid"], "restart kept the same process")
        return {"restart": restarted, "idle_client": ending, "health": probe, "running": running}

    def crash(self, engine, mode):
        require(self.slot()["engine"] == engine, f"expected {engine} to be current")
        result = kit.crash_check(self.paths, mode)
        crashed = result["crashed"]
        require(crashed["requested"] is None, "crash was recorded as requested")
        if mode == "emfile":
            require(crashed["code"] not in (None, 0), f"crashed service exited with {crashed}")
            require(result["runtime_report"] == EMFILE_REASON,
                    f"runtime report {result['runtime_report']!r}, expected {EMFILE_REASON}")
            if engine == "beam":
                require(result["crash_dump"] and Path(result["crash_dump"]).stat().st_size > 0, "BEAM wrote no crash dump")
        else:
            require(crashed["signal"] == "SIGKILL", f"killed service ended with {crashed}")
        pid = kit.service_pid(self.paths)
        require(pid != crashed["pid"], "no new process after the crash")
        running = running_executable(pid, self.slot(), self.manifest)
        result["running"] = running
        return result

    def switch(self, engine):
        switched = kit.switch(self.paths, engine)
        require(switched["engine"] == engine and "restart" in switched, f"switch did not restart: {switched}")
        old = switched["restart"]["old"]
        require(not old["killed"] and old["requested"] == "restart", f"switch stopped the old process with {old}")
        probe = kit.health()
        slot = self.slot()
        running = running_executable(switched["restart"]["pid"], slot, self.manifest)
        return {"switch": switched, "health": probe, "running": running}

    def stop(self):
        pid = kit.service_pid(self.paths)
        stopped = kit.stop(self.paths)
        require(stopped["stopped"] and not stopped["exit"]["killed"], f"stop result {stopped}")
        require(not os.path.exists(f"/proc/{pid}"), "service process still exists")
        with socket.socket() as probe:
            probe.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            probe.bind(("0.0.0.0", kit.PORT))
        return stopped

    def run(self):
        steps = [
            ("clean_target", self.clean_target),
            ("bundle_matches_manifest", self.bundle_matches),
            ("tampered_bundle_refused", self.tampered_bundle_refused),
            ("install", self.install),
            ("start_native", self.start_native),
            ("graceful_restart_native", lambda: self.graceful_restart("nera")),
            ("crash_report_native_emfile", lambda: self.crash("nera", "emfile")),
            ("crash_report_native_kill", lambda: self.crash("nera", "kill")),
            ("rollback_to_beam", lambda: self.switch("beam")),
            ("graceful_restart_beam", lambda: self.graceful_restart("beam")),
            ("crash_report_beam_emfile", lambda: self.crash("beam", "emfile")),
            ("crash_report_beam_kill", lambda: self.crash("beam", "kill")),
            ("forward_to_native", lambda: self.switch("nera")),
            ("stop", self.stop),
        ]
        try:
            for name, function in steps:
                if not self.step(name, function) and name in ("clean_target", "bundle_matches_manifest", "install"):
                    break
        finally:
            if kit.supervisor_pid(self.paths):
                kit.stop(self.paths)
            self.out.mkdir(parents=True, exist_ok=True)
            if self.paths.log.exists():
                shutil.copytree(self.paths.log, self.out / "logs", dirs_exist_ok=True)
            (self.out / "deploy-results.json").write_text(json.dumps(self.results, indent=1, sort_keys=True) + "\n")
        failed = [r["step"] for r in self.results if r["verdict"] == "FAIL"]
        for record in self.results:
            print(f"{record['verdict']} {record['step']}", flush=True)
        if len(self.results) < len(steps):
            print(f"FAIL not run: {', '.join(name for name, _ in steps[len(self.results):])}", flush=True)
            return 1
        if failed:
            return 1
        print("deploy_complete", flush=True)
        return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bundle", required=True, type=Path, help="bundle made by echo_deploy.py package")
    parser.add_argument("--prefix", required=True, type=Path, help="empty installation directory")
    parser.add_argument("--out", required=True, type=Path, help="directory for results and copied logs")
    parser.add_argument("--expect-native-sha256", help="the sha256 the native artifact must have (the Gate 2 artifact)")
    args = parser.parse_args()
    sys.exit(Gate(args.bundle.resolve(strict=True), args.prefix, args.out, args.expect_native_sha256).run())


if __name__ == "__main__":
    main()
