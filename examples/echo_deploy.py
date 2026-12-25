#!/usr/bin/env python3
"""Package, install, run and roll back the echo service on one target; see Gate 4 in echo_gate.md.

The build host packages the exact native artifact with a BEAM release of the same source and a
manifest. The target needs Linux x86-64 and Python 3.9 or later, and nothing from Erlang/OTP or Nera.
"""

import argparse
import fcntl
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import resource
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import time

HERE = Path(__file__).resolve().parent
PORT = 4000
READY = b"Listening on port 4000\n"
OTP_VERSION = "27.3.4.6"
ERTS_VERSION = "15.2.7.4"
MANIFEST = "manifest.json"
MANIFEST_FORMAT = 1
KIT_FILES = ("echo_deploy.py", "check_echo_deploy.py")
ENGINES = ("nera", "beam")
BOOT_SECONDS = 10
STOP_GRACE_SECONDS = 5
RESTART_DELAY_SECONDS = 1
# systemd's default start limit: five failed starts within ten seconds stop the restarts.
CRASH_BURST = 5
CRASH_WINDOW_SECONDS = 10
HEALTH_SECONDS = 5
# Larger than 4,096 so a service that loses a byte at a 4 KiB read boundary fails the probe.
HEALTH_BYTES = 8448
CRASH_LOG_BYTES = 64 * 1024
EMFILE_HEADROOM = 4
EMFILE_CLIENTS = 200
BEAM_NAMES = ("erl", "erlc", "escript", "erlexec", "beam.smp")
BEAM_DIRS = ("/usr/lib/erlang", "/usr/lib64/erlang", "/usr/local/lib/erlang", "/opt/erlang")
NERA_REPORT = re.compile(r"^Error in process <[\d.]+>: (?:throw|error|exit):(.*)$", re.M)
BEAM_REPORT = re.compile(r"^Runtime terminating during boot \((.*)\)$", re.M)
GLIBC_VERSION = re.compile(r"^GLIBC_(\d+(?:\.\d+)*)$")


class DeployError(Exception):
    pass


class HealthError(DeployError):
    pass


def require(condition, detail):
    if not condition:
        raise DeployError(detail)


def emit(**record):
    print(json.dumps(record, sort_keys=True), flush=True)


def sha256(path):
    digest = hashlib.sha256()
    with open(path, "rb") as stream:
        for block in iter(lambda: stream.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def wall():
    return round(time.time(), 3)


# ---------------------------------------------------------------- manifest and runtime dependencies

def is_elf(path):
    with open(path, "rb") as stream:
        return stream.read(4) == b"\x7fELF"


def parse_readelf(text):
    """Dependencies from `readelf -W -h -l -d -V` output: what the dynamic loader must provide."""
    found = {"class": None, "machine": None, "interpreter": None, "needed": [], "runpath": [], "versions": {}}
    needs = False
    library = None
    for line in text.splitlines():
        item = line.strip()
        if item.startswith("Class:"):
            found["class"] = item.split(":", 1)[1].strip()
        elif item.startswith("Machine:"):
            found["machine"] = item.split(":", 1)[1].strip()
        elif item.startswith("[Requesting program interpreter:"):
            found["interpreter"] = item.split(":", 1)[1].strip().rstrip("]")
        elif "(NEEDED)" in item:
            found["needed"].append(re.search(r"\[(.*)\]", item).group(1))
        elif "(RUNPATH)" in item or "(RPATH)" in item:
            found["runpath"].extend(re.search(r"\[(.*)\]", item).group(1).split(":"))
        elif item.startswith("Version needs section"):
            needs = True
        elif item.startswith("Version ") and " section " in item:
            needs = False
        elif needs and "File:" in item:
            library = re.search(r"File: (\S+)", item).group(1)
            found["versions"].setdefault(library, [])
        elif needs and library and "Name:" in item:
            found["versions"][library].append(re.search(r"Name: (\S+)", item).group(1))
    return found


def version_text(version):
    return ".".join(map(str, version)) if version else None


def glibc_required(dependencies):
    """The newest GLIBC_x.y symbol version any of these files needs, as a tuple, or None."""
    newest = None
    for found in dependencies.values():
        for names in (found.get("versions") or {}).values():
            for name in names:
                match = GLIBC_VERSION.match(name)
                if match:
                    version = tuple(int(part) for part in match.group(1).split("."))
                    newest = version if newest is None or version > newest else newest
    return newest


def elf_dependencies(path):
    text = subprocess.run(["readelf", "-W", "-h", "-l", "-d", "-V", str(path)], check=True,
                          capture_output=True, text=True, env={**os.environ, "LC_ALL": "C"}).stdout
    return parse_readelf(text)


def file_entries(root):
    entries = {}
    for path in sorted(root.rglob("*")):
        relative = path.relative_to(root).as_posix()
        if relative == MANIFEST:
            continue
        require(not path.is_symlink(), f"{relative}: bundles hold no symbolic links")
        if path.is_file():
            entries[relative] = {"sha256": sha256(path), "size": path.stat().st_size,
                                 "executable": os.access(path, os.X_OK)}
    return entries


def verify_files(root, manifest):
    """Every difference between a bundle or installed release and its manifest, as (path, problem)."""
    problems = []
    expected = manifest["files"]
    actual = {}
    for path in sorted(root.rglob("*")):
        relative = path.relative_to(root).as_posix()
        if relative != MANIFEST and (path.is_file() or path.is_symlink()):
            actual[relative] = path
    for relative, entry in sorted(expected.items()):
        path = actual.get(relative)
        if path is None:
            problems.append((relative, "missing"))
        elif path.is_symlink():
            problems.append((relative, "is a symbolic link"))
        elif path.stat().st_size != entry["size"] or sha256(path) != entry["sha256"]:
            problems.append((relative, "sha256 differs"))
        elif entry["executable"] and not os.access(path, os.X_OK):
            problems.append((relative, "not executable"))
    problems.extend((relative, "not in manifest") for relative in sorted(set(actual) - set(expected)))
    return problems


def load_manifest(root):
    manifest = json.loads((root / MANIFEST).read_text())
    require(manifest.get("format") == MANIFEST_FORMAT, f"unknown manifest format {manifest.get('format')}")
    return manifest


# ---------------------------------------------------------------- package (build host)

def otp_versions(erl):
    text = subprocess.check_output([str(erl), "-noshell", "-eval", """
        Root = code:root_dir(),
        {ok, Version} = file:read_file(filename:join([Root, "releases", erlang:system_info(otp_release), "OTP_VERSION"])),
        io:format("~s ~s~n", [string:trim(Version), erlang:system_info(version)]),
        halt().
    """], text=True, env=clean_erl_env()).split()
    return text[0], text[1]


def clean_erl_env():
    return {key: value for key, value in os.environ.items() if not key.startswith("ERL_")}


# A library application holds echo_server; the release boots kernel and stdlib from its own ERTS and
# starts the service with -eval, as the Gate 1 and Gate 2 checks start it on BEAM.
RELEASE_SCRIPT = r"""
[Source, Ebin, Work, Out] = init:get_plain_arguments(),
{ok, echo_server} = compile:file(Source, [{outdir, Ebin}, report]),
App = {application, echo, [{description, "Passive TCP echo service"}, {vsn, "1"},
                           {modules, [echo_server]}, {registered, []}, {applications, [kernel, stdlib]}]},
ok = file:write_file(filename:join(Ebin, "echo.app"), io_lib:format("~p.~n", [App])),
_ = application:load(stdlib),
Vsn = fun (Name) -> {ok, V} = application:get_key(Name, vsn), V end,
Rel = {release, {"echo", "1"}, {erts, erlang:system_info(version)},
       [{kernel, Vsn(kernel)}, {stdlib, Vsn(stdlib)}, {echo, "1"}]},
Base = filename:join(Work, "echo"),
ok = file:write_file(Base ++ ".rel", io_lib:format("~p.~n", [Rel])),
Options = [{path, [Ebin]}, {outdir, Work}, silent],
{ok, _, _} = systools:make_script(Base, Options),
{ok, _, _} = systools:make_tar(Base, [{erts, code:root_dir()} | Options]),
ok = erl_tar:extract(Base ++ ".tar.gz", [{cwd, Out}, compressed]),
halt().
"""


def build_beam_release(erl, source, out):
    with tempfile.TemporaryDirectory(prefix="echo-release-") as work:
        ebin = Path(work) / "lib" / "echo-1" / "ebin"
        ebin.mkdir(parents=True)
        out.mkdir()
        subprocess.run([str(erl), "-noshell", "-eval", RELEASE_SCRIPT, "-extra",
                        str(source), str(ebin), work, str(out)], check=True, env=clean_erl_env())
    require((out / "releases" / "1" / "start.boot").is_file(), "release has no releases/1/start.boot")
    require((out / f"erts-{ERTS_VERSION}" / "bin" / "erlexec").is_file(), f"release has no ERTS {ERTS_VERSION}")


def engines():
    bindir = f"@/beam/erts-{ERTS_VERSION}/bin"
    return {
        "nera": {"main": "native/echo_server", "argv": ["@/native/echo_server"], "env": {}},
        # erlexec is what OTP's erl script runs once ROOTDIR, BINDIR, EMU and PROGNAME are set.
        "beam": {"main": f"beam/erts-{ERTS_VERSION}/bin/beam.smp",
                 "argv": [f"{bindir}/erlexec", "-boot", "@/beam/releases/1/start", "-noshell",
                          "-eval", "echo_server:start()."],
                 "env": {"ROOTDIR": "@/beam", "BINDIR": bindir, "EMU": "beam", "PROGNAME": "erl"}},
    }


def package(native, source, compiler, runtime, out, erl=None):
    out = out.resolve()
    require(not out.exists(), f"{out} already exists")
    native, source = native.resolve(strict=True), source.resolve(strict=True)
    compiler, runtime = compiler.resolve(strict=True), runtime.resolve(strict=True)
    erl = erl or shutil.which("erl")
    require(erl, "no erl to build the BEAM release; pass --erl")
    otp, erts = otp_versions(erl)
    require((otp, erts) == (OTP_VERSION, ERTS_VERSION),
            f"the BEAM release needs OTP {OTP_VERSION} with ERTS {ERTS_VERSION}, found OTP {otp} with ERTS {erts}")
    staging = Path(tempfile.mkdtemp(prefix=".echo-kit-", dir=out.parent))
    try:
        for directory in ("native", "source", "kit"):
            (staging / directory).mkdir()
        shutil.copyfile(native, staging / "native" / "echo_server")
        (staging / "native" / "echo_server").chmod(0o755)
        shutil.copyfile(source, staging / "source" / "echo_server.erl")
        for name in KIT_FILES:
            shutil.copyfile(HERE / name, staging / "kit" / name)
        build_beam_release(erl, staging / "source" / "echo_server.erl", staging / "beam")
        files = file_entries(staging)
        native_sha256 = sha256(native)
        require(files["native/echo_server"]["sha256"] == native_sha256, "native artifact changed while copying")
        inspected = platform.system() == "Linux"
        dependencies = ({name: elf_dependencies(staging / name) for name in files if is_elf(staging / name)}
                        if inspected else None)
        manifest = {
            "format": MANIFEST_FORMAT,
            "service": "echo_server",
            "release_id": native_sha256[:12],
            "built": {"system": platform.system(), "machine": platform.machine(), "kernel": platform.release(),
                      "otp": otp, "erts": erts, "wall": wall()},
            "inputs": {"native_sha256": native_sha256, "source_sha256": sha256(source),
                       "compiler_sha256": sha256(compiler), "runtime_sha256": sha256(runtime)},
            "engines": engines(),
            "files": files,
            "dependencies": dependencies,
            "glibc_required": version_text(glibc_required(dependencies)) if inspected else None,
        }
        (staging / MANIFEST).write_text(json.dumps(manifest, indent=1, sort_keys=True) + "\n")
        staging.rename(out)
    except BaseException:
        shutil.rmtree(staging, ignore_errors=True)
        raise
    return {"bundle": str(out), "release_id": manifest["release_id"], "files": len(files),
            "native_sha256": native_sha256, "otp": otp, "erts": erts, "glibc_required": manifest["glibc_required"],
            "dependencies_inspected": inspected}


# ---------------------------------------------------------------- target checks and install

def find_beam(path=None):
    """Erlang/OTP executables on PATH and installations in their usual places."""
    hits = [hit for hit in (shutil.which(name, path=path) for name in BEAM_NAMES) if hit]
    return hits + [directory for directory in BEAM_DIRS if os.path.exists(directory)]


def parse_ld_list(text):
    """Libraries the dynamic loader's --list (what ldd runs) resolved, and the ones it did not find."""
    resolved, missing = {}, []
    for line in text.splitlines():
        item = line.strip()
        if " => not found" in item:
            missing.append(item.split(" => ", 1)[0])
            continue
        match = re.match(r"(\S+) => (\S+) \(0x[0-9a-f]+\)$", item)
        if match:
            resolved[match.group(1)] = match.group(2)
            continue
        # The loader lists itself by path alone, and Rust executables name it as a needed library.
        match = re.match(r"(/\S+) \(0x[0-9a-f]+\)$", item)
        if match:
            resolved[os.path.basename(match.group(1))] = match.group(1)
    return resolved, missing


def glibc_version():
    try:
        name = os.confstr("CS_GNU_LIBC_VERSION")
    except (ValueError, OSError):
        return None
    match = re.match(r"glibc (\d+(?:\.\d+)*)", name or "")
    return tuple(int(part) for part in match.group(1).split(".")) if match else None


def check_dependencies(root, manifest):
    """Check that this system's loader provides what each bundled executable needs; return the readings."""
    dependencies = manifest.get("dependencies")
    if dependencies is None:
        # Only Linux ELF dependencies are recorded; a bundle made on macOS serves local trials of the kit there.
        require(platform.system() != "Linux", "this bundle was packaged without its runtime dependencies")
        return {"inspected": False, "packaged_on": manifest["built"]["system"]}
    readings = {}
    required = glibc_required(dependencies)
    present = glibc_version()
    if required:
        require(present is not None,
                f"this system has no GNU C library; the bundle needs glibc {version_text(required)}")
        require(present >= required,
                f"glibc {version_text(present)} is older than the {version_text(required)} the bundle needs")
    loader_env = {key: value for key, value in os.environ.items() if not key.startswith("LD_")}
    for name, found in sorted(dependencies.items()):
        interpreter = found.get("interpreter")
        if not interpreter:
            readings[name] = {"static": True}
            continue
        require(os.path.exists(interpreter), f"{name}: no dynamic loader {interpreter} on this system")
        listed = subprocess.run([interpreter, "--list", str(root / name)], capture_output=True, text=True,
                                env={**loader_env, "LC_ALL": "C"})
        resolved, missing = parse_ld_list(listed.stdout)
        require(listed.returncode == 0 and not missing,
                f"{name}: missing {', '.join(missing) or listed.stderr.strip()}")
        unresolved = sorted(set(found["needed"]) - set(resolved))
        require(not unresolved, f"{name}: the loader did not resolve {', '.join(unresolved)}")
        readings[name] = {"resolved": resolved}
    return {"glibc": version_text(present), "files": readings}


class Paths:
    def __init__(self, prefix):
        self.prefix = Path(prefix).resolve()
        self.releases = self.prefix / "releases"
        self.slots = self.prefix / "slots"
        self.current = self.prefix / "current"
        self.var = self.prefix / "var"
        self.log = self.var / "log"
        self.run = self.var / "run"
        self.home = self.var / "home"
        self.service_log = self.log / "service.log"
        self.events = self.log / "events.jsonl"
        self.lock = self.run / "supervisor.lock"
        self.service_pid = self.run / "service.pid"

    def make(self):
        for directory in (self.releases, self.slots, self.log, self.run, self.home):
            directory.mkdir(parents=True, exist_ok=True)


def write_slots(paths, release_id, root, manifest):
    def expand(value):
        return str(root) + value[1:] if value.startswith("@/") else value

    directory = paths.slots / release_id
    directory.mkdir(parents=True, exist_ok=True)
    for engine, spec in manifest["engines"].items():
        slot = {"engine": engine, "release_id": release_id, "main": str(root / spec["main"]),
                "main_sha256": manifest["files"][spec["main"]]["sha256"],
                "argv": [expand(item) for item in spec["argv"]],
                "env": {key: expand(value) for key, value in spec["env"].items()}}
        (directory / f"{engine}.json").write_text(json.dumps(slot, indent=1, sort_keys=True) + "\n")


def point_current(paths, release_id, engine):
    target = Path("slots") / release_id / f"{engine}.json"
    require((paths.prefix / target).is_file(), f"no {engine} slot for release {release_id}")
    staged = paths.prefix / ".current.new"
    if staged.is_symlink():
        staged.unlink()
    staged.symlink_to(target)
    os.replace(staged, paths.current)


def current_slot(paths):
    require(paths.current.is_symlink(), f"nothing installed in {paths.prefix}")
    return json.loads(paths.current.read_text())


def install(bundle, paths):
    bundle = bundle.resolve(strict=True)
    manifest = load_manifest(bundle)
    problems = verify_files(bundle, manifest)
    require(not problems, "bundle does not match its manifest: "
            + "; ".join(f"{path}: {problem}" for path, problem in problems))
    beam = find_beam()
    require(not beam, "this target already has Erlang/OTP: " + ", ".join(beam))
    readings = check_dependencies(bundle, manifest)
    release_id = manifest["release_id"]
    paths.make()
    root = paths.releases / release_id
    if root.exists():
        problems = verify_files(root, manifest)
        require(not problems, f"{root} is already present and differs from the bundle")
    else:
        staged = paths.releases / f".{release_id}.new"
        shutil.rmtree(staged, ignore_errors=True)
        shutil.copytree(bundle, staged, symlinks=True)
        problems = verify_files(staged, manifest)
        require(not problems, "installed copy differs from the bundle: "
                + "; ".join(f"{path}: {problem}" for path, problem in problems))
        staged.rename(root)
    write_slots(paths, release_id, root, manifest)
    # A new release goes live on the native engine at the next start or restart; reinstalling the
    # current release keeps the engine it runs, so it does not undo a rollback.
    if not paths.current.is_symlink() or current_slot(paths)["release_id"] != release_id:
        point_current(paths, release_id, "nera")
    return {"prefix": str(paths.prefix), "release_id": release_id, "files": len(manifest["files"]),
            "engine": current_slot(paths)["engine"], "dependencies": readings}


def verify(path):
    path = path.resolve(strict=True)
    if (path / MANIFEST).is_file():
        root = path
    else:
        root = Paths(path).releases / current_slot(Paths(path))["release_id"]
    problems = verify_files(root, load_manifest(root))
    require(not problems, "differs from the manifest: " + "; ".join(f"{p}: {why}" for p, why in problems))
    return {"root": str(root), "files": len(load_manifest(root)["files"])}


# ---------------------------------------------------------------- supervisor

def read_events(paths):
    try:
        lines = paths.events.read_text().splitlines()
    except FileNotFoundError:
        return []
    return [json.loads(line) for line in lines if line.strip()]


def last_run(paths):
    return max((event.get("run", 0) for event in read_events(paths)), default=0)


def supervisor_pid(paths):
    try:
        fd = os.open(paths.lock, os.O_RDONLY)
    except FileNotFoundError:
        return None
    try:
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        return None
    except BlockingIOError:
        text = os.pread(fd, 32, 0).decode().strip()
        return int(text) if text else None
    finally:
        os.close(fd)


def service_pid(paths):
    try:
        return int(paths.service_pid.read_text())
    except (FileNotFoundError, ValueError):
        return None


def group_alive(pgid, wait):
    deadline = time.monotonic() + wait
    while True:
        try:
            os.killpg(pgid, 0)
        except (ProcessLookupError, PermissionError):
            return False
        if time.monotonic() >= deadline:
            return True
        time.sleep(0.02)


def signal_name(number):
    try:
        return signal.Signals(number).name
    except ValueError:
        return str(number)


class Supervisor:
    """Keep one service process running from the current slot; restart it after a crash.

    SIGHUP replaces the process (and picks up a new current slot); SIGTERM stops it and exits.
    Each process's output goes to service.log; events.jsonl records starts, readiness and exits with
    the byte range of that process's output, and every unrequested exit leaves a crash-<run>.txt.
    """

    def __init__(self, paths):
        self.paths = paths
        self.stop = False
        self.restart = False
        self.events = None

    def event(self, **record):
        # mono and stop_sent compare only within one supervisor: macOS's monotonic clock is per process.
        record.update(wall=wall(), mono=round(time.monotonic(), 4))
        self.events.write(json.dumps(record, sort_keys=True) + "\n")
        self.events.flush()

    def flag(self, signum, _frame):
        if signum == signal.SIGHUP:
            self.restart = True
        else:
            self.stop = True

    def main(self):
        self.paths.make()
        lock = os.open(self.paths.lock, os.O_RDWR | os.O_CREAT, 0o644)
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            print("supervisor already running", file=sys.stderr)
            return 3
        os.ftruncate(lock, 0)
        os.pwrite(lock, str(os.getpid()).encode(), 0)
        for signum in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
            signal.signal(signum, self.flag)
        self.run = last_run(self.paths)
        with open(self.paths.events, "a") as self.events:
            self.event(event="supervisor_started", pid=os.getpid())
            self.stop_orphan()
            code = self.serve()
            self.event(event="supervisor_stopped", pid=os.getpid(), code=code)
        self.paths.service_pid.unlink(missing_ok=True)
        return code

    def stop_orphan(self):
        """Stop a service process left running by a supervisor that was killed."""
        pid = service_pid(self.paths)
        if pid is None:
            return
        try:
            exe = os.readlink(f"/proc/{pid}/exe")
        except OSError:
            return
        if Path(exe).is_relative_to(self.paths.prefix):
            os.kill(pid, signal.SIGTERM)
            deadline = time.monotonic() + STOP_GRACE_SECONDS
            while os.path.exists(f"/proc/{pid}") and time.monotonic() < deadline:
                time.sleep(0.05)
            if os.path.exists(f"/proc/{pid}"):
                os.kill(pid, signal.SIGKILL)
            self.event(event="orphan_stopped", pid=pid, exe=exe)

    def serve(self):
        crashes = []
        while not self.stop:
            self.restart = False
            process, run, slot, offset, started = self.spawn()
            outcome = self.watch(process, run, offset, started)
            if outcome in ("stop", "restart"):
                self.terminate(process, run, slot, offset, started, requested=outcome)
                continue
            if outcome == "not_ready":
                self.terminate(process, run, slot, offset, started, requested=None, why="not ready")
            else:
                self.exited(process, run, slot, offset, started, requested=None)
            now = time.monotonic()
            crashes = [moment for moment in crashes if now - moment < CRASH_WINDOW_SECONDS] + [now]
            if len(crashes) >= CRASH_BURST:
                self.event(event="gave_up", run=run, crashes=len(crashes), window_s=CRASH_WINDOW_SECONDS)
                return 1
            resume = now + RESTART_DELAY_SECONDS
            while not self.stop and time.monotonic() < resume:
                time.sleep(0.02)
        return 0

    def spawn(self):
        slot = current_slot(self.paths)
        self.run += 1
        run = self.run
        env = {"PATH": "/usr/bin:/bin", "HOME": str(self.paths.home), "LANG": "C",
               "ERL_CRASH_DUMP": str(self.paths.log / f"erl_crash-{run}.dump"), **slot["env"]}
        with open(self.paths.service_log, "ab") as log:
            offset = log.seek(0, os.SEEK_END)
            process = subprocess.Popen(slot["argv"], stdin=subprocess.DEVNULL, stdout=log, stderr=log,
                                       cwd=self.paths.run, env=env, start_new_session=True, close_fds=True)
        started = time.monotonic()
        self.paths.service_pid.write_text(str(process.pid))
        self.event(event="start", run=run, pid=process.pid, engine=slot["engine"], release_id=slot["release_id"],
                   main=slot["main"], log_from=offset)
        return process, run, slot, offset, started

    def watch(self, process, run, offset, started):
        ready = False
        seen = b""
        while True:
            if process.poll() is not None:
                return "exited"
            if self.stop:
                return "stop"
            if self.restart:
                return "restart"
            if not ready:
                with open(self.paths.service_log, "rb") as log:
                    log.seek(offset + len(seen))
                    seen += log.read()
                if READY in seen:
                    ready = True
                    self.event(event="ready", run=run, pid=process.pid,
                               ms=round((time.monotonic() - started) * 1000, 1))
                elif time.monotonic() - started > BOOT_SECONDS:
                    return "not_ready"
            time.sleep(0.01)

    def terminate(self, process, run, slot, offset, started, requested, why=None):
        stop_sent = time.monotonic()
        process.send_signal(signal.SIGTERM)
        killed = False
        try:
            process.wait(timeout=STOP_GRACE_SECONDS)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()
            killed = True
        self.exited(process, run, slot, offset, started, requested, killed=killed, stop_sent=stop_sent, why=why)

    def exited(self, process, run, slot, offset, started, requested, killed=False, stop_sent=None, why=None):
        # BEAM's helper processes leave its process group shortly after the emulator exits.
        leftovers = group_alive(process.pid, wait=1)
        if leftovers:
            os.killpg(process.pid, signal.SIGKILL)
        code = process.returncode
        log_to = self.paths.service_log.stat().st_size
        record = {"event": "exit", "run": run, "pid": process.pid, "engine": slot["engine"],
                  "requested": requested, "code": code if code >= 0 else None,
                  "signal": signal_name(-code) if code < 0 else None, "killed": killed,
                  "stop_sent": None if stop_sent is None else round(stop_sent, 4),
                  "stop_ms": None if stop_sent is None else round((time.monotonic() - stop_sent) * 1000, 1),
                  "leftovers": leftovers, "uptime_ms": round((time.monotonic() - started) * 1000, 1),
                  "log_from": offset, "log_to": log_to}
        if requested is None:
            record["crash_report"] = str(self.crash_report(record, slot, why))
        self.event(**record)

    def crash_report(self, record, slot, why):
        path = self.paths.log / f"crash-{record['run']}.txt"
        with open(self.paths.service_log, "rb") as log:
            start = max(record["log_from"], record["log_to"] - CRASH_LOG_BYTES)
            log.seek(start)
            output = log.read(record["log_to"] - start).decode(errors="replace")
        dump = self.paths.log / f"erl_crash-{record['run']}.dump"
        status = f"signal {record['signal']}" if record["signal"] else f"status {record['code']}"
        lines = ["echo service crash report", f"run: {record['run']}", f"engine: {slot['engine']}",
                 f"release: {slot['release_id']}", f"pid: {record['pid']}",
                 f"exited: {time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime())}",
                 f"uptime_ms: {record['uptime_ms']}", f"exit: {status}"]
        if why:
            lines.append(f"why: {why}")
        if dump.exists():
            lines.append(f"crash dump: {dump}")
        lines += ["", f"--- service output of run {record['run']} (bytes {start}-{record['log_to']} of service.log) ---",
                  output]
        path.write_text("\n".join(lines))
        return path


# ---------------------------------------------------------------- health probe

def indexed_bytes(size, stream):
    # Each aligned word names its stream and offset, so a dropped, repeated or foreign block cannot match.
    return b"".join(struct.pack("!I", (stream << 24) | offset) for offset in range(0, size, 4))[:size]


def receive(sock, deadline, limit, what):
    data = bytearray()
    while len(data) < limit:
        sock.settimeout(max(0.001, deadline - time.monotonic()))
        try:
            chunk = sock.recv(min(65536, limit - len(data)))
        except socket.timeout:
            raise HealthError(f"{what}: no progress after {len(data)} bytes") from None
        except ConnectionResetError:
            raise HealthError(f"{what}: reset after {len(data)} bytes") from None
        if not chunk:
            break
        data.extend(chunk)
    return bytes(data)


def first_difference(got, sent):
    return next((index for index, (a, b) in enumerate(zip(got, sent)) if a != b), min(len(got), len(sent)))


def health(host="127.0.0.1", port=PORT, timeout=HEALTH_SECONDS):
    """Exact echo of a short message on an open connection, then of HEALTH_BYTES ending in EOF after a half-close."""
    started = time.monotonic()
    deadline = started + timeout
    greeting = b"\x00\xff\r\nhealth\r\n\xff\x00"
    bulk = indexed_bytes(HEALTH_BYTES, os.urandom(1)[0])
    try:
        sock = socket.create_connection((host, port), timeout=timeout)
    except OSError as error:
        raise HealthError(f"connect to {host}:{port} failed: {error}") from None
    with sock:
        sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        sock.sendall(greeting)
        got = receive(sock, deadline, len(greeting), "greeting")
        if got != greeting:
            raise HealthError(f"greeting: wrong echo from byte {first_difference(got, greeting)} "
                              f"({len(got)} of {len(greeting)} bytes)")
        sock.sendall(bulk)
        sock.shutdown(socket.SHUT_WR)
        got = receive(sock, deadline, len(bulk), "bulk")
        if got != bulk:
            raise HealthError(f"bulk: wrong echo from byte {first_difference(got, bulk)} "
                              f"({len(got)} of {len(bulk)} bytes before EOF)")
        tail = receive(sock, deadline, 1, "half-close")
        if tail:
            raise HealthError("half-close: extra byte after the echo")
    return {"health": "pass", "bytes": len(greeting) + len(bulk), "ms": round((time.monotonic() - started) * 1000, 1)}


# ---------------------------------------------------------------- operator commands

def wait_event(paths, accept, fail=lambda event: False, timeout=BOOT_SECONDS + STOP_GRACE_SECONDS + 5):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        for event in read_events(paths):
            if accept(event):
                return event
            if fail(event):
                raise DeployError(f"service failed: {json.dumps(event, sort_keys=True)}")
        time.sleep(0.02)
    raise DeployError("timed out waiting for the supervisor")


def start(paths):
    if supervisor_pid(paths):
        return {"started": False, "supervisor": supervisor_pid(paths)}
    # The supervisor runs the kit installed with the release, so the bundle can be removed after install.
    kit = paths.releases / current_slot(paths)["release_id"] / "kit" / "echo_deploy.py"
    before = last_run(paths)
    with open(paths.log / "supervisor.log", "ab") as log:
        subprocess.Popen([sys.executable, str(kit), "supervise", "--prefix", str(paths.prefix)],
                         stdin=subprocess.DEVNULL, stdout=log, stderr=log, start_new_session=True, close_fds=True)
    ready = wait_event(paths, lambda e: e["event"] == "ready" and e["run"] > before,
                       lambda e: e.get("run", 0) > before and e["event"] in ("exit", "gave_up"))
    return {"started": True, "run": ready["run"], "pid": ready["pid"], "boot_ms": ready["ms"]}


def stop(paths):
    pid = supervisor_pid(paths)
    if not pid:
        return {"stopped": False}
    run = last_run(paths)
    os.kill(pid, signal.SIGTERM)
    deadline = time.monotonic() + STOP_GRACE_SECONDS + 5
    while supervisor_pid(paths) and time.monotonic() < deadline:
        time.sleep(0.02)
    require(not supervisor_pid(paths), "supervisor did not stop")
    exit_event = next((e for e in reversed(read_events(paths)) if e["event"] == "exit" and e["run"] == run), None)
    return {"stopped": True, "exit": exit_event}


def restart(paths):
    pid = supervisor_pid(paths)
    require(pid, "the service is not running; use start")
    before = last_run(paths)
    os.kill(pid, signal.SIGHUP)
    old = wait_event(paths, lambda e: e["event"] == "exit" and e["run"] == before)
    ready = wait_event(paths, lambda e: e["event"] == "ready" and e["run"] > before,
                       lambda e: e.get("run", 0) > before and e["event"] in ("exit", "gave_up"))
    return {"old": old, "run": ready["run"], "pid": ready["pid"], "engine": current_slot(paths)["engine"],
            "gap_ms": round((ready["mono"] - old["stop_sent"]) * 1000, 1)}


def switch(paths, engine):
    slot = current_slot(paths)
    point_current(paths, slot["release_id"], engine)
    result = {"engine": engine, "from": slot["engine"]}
    if supervisor_pid(paths):
        result["restart"] = restart(paths)
    return result


def status(paths):
    supervisor = supervisor_pid(paths)
    events = read_events(paths)
    ready = next((e for e in reversed(events) if e["event"] == "ready"), None)
    last_exit = next((e for e in reversed(events) if e["event"] == "exit"), None)
    return {"supervisor": supervisor, "service": service_pid(paths) if supervisor else None,
            "engine": current_slot(paths)["engine"] if paths.current.is_symlink() else None,
            "run": last_run(paths), "last_ready": ready, "last_exit": last_exit}


def runtime_report(engine, text):
    """The reason in the runtime's own report of a crashed service, or None if it wrote none."""
    match = (NERA_REPORT if engine == "nera" else BEAM_REPORT).search(text)
    return match.group(1).strip() if match else None


def provoke_emfile(pid, paths, before):
    """Lower the running service's descriptor limit and connect until its acceptor fails with emfile."""
    require(platform.system() == "Linux", "the emfile crash needs Linux (/proc and prlimit)")
    highest = max(int(name) for name in os.listdir(f"/proc/{pid}/fd"))
    limits = resource.prlimit(pid, resource.RLIMIT_NOFILE)
    resource.prlimit(pid, resource.RLIMIT_NOFILE, (highest + 1 + EMFILE_HEADROOM, limits[1]))
    crashed = lambda e: e["event"] == "exit" and e["run"] == before  # noqa: E731
    clients = []
    try:
        for _ in range(EMFILE_CLIENTS):
            if any(crashed(e) for e in read_events(paths)):
                break
            try:
                clients.append(socket.create_connection(("127.0.0.1", PORT), timeout=1))
            except OSError:
                break
            time.sleep(0.01)
        return wait_event(paths, crashed, timeout=BOOT_SECONDS)
    finally:
        for client in clients:
            client.close()
        if os.path.exists(f"/proc/{pid}"):
            resource.prlimit(pid, resource.RLIMIT_NOFILE, limits)


def crash_check(paths, mode):
    """Crash the running service for real and read back the report, the restart and the health probe."""
    require(supervisor_pid(paths), "the service is not running; use start")
    before = last_run(paths)
    pid = service_pid(paths)
    engine = current_slot(paths)["engine"]
    if mode == "emfile":
        crashed = provoke_emfile(pid, paths, before)
    else:
        os.kill(pid, signal.SIGKILL)
        crashed = wait_event(paths, lambda e: e["event"] == "exit" and e["run"] == before)
    ready = wait_event(paths, lambda e: e["event"] == "ready" and e["run"] > before,
                       lambda e: e.get("run", 0) > before and e["event"] in ("exit", "gave_up"),
                       timeout=RESTART_DELAY_SECONDS + BOOT_SECONDS + 5)
    report_path = crashed.get("crash_report")
    report = Path(report_path).read_text() if report_path else ""
    result = {"mode": mode, "engine": engine, "crashed": crashed, "restarted": ready["run"],
              "crash_report": report_path, "runtime_report": runtime_report(engine, report),
              "crash_dump": next((line.split(": ", 1)[1] for line in report.splitlines()
                                  if line.startswith("crash dump: ")), None),
              "health": health()}
    require(crashed["requested"] is None and report_path, "the crash left no crash report")
    require(mode != "emfile" or result["runtime_report"], "the runtime wrote no crash report")
    return result


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    build = commands.add_parser("package", help="build host: bundle the exact native artifact, a BEAM release and a manifest")
    build.add_argument("--native", required=True, type=Path, help="the exact native echo_server executable")
    build.add_argument("--source", required=True, type=Path, help="the echo_server.erl it was built from")
    build.add_argument("--compiler", required=True, type=Path, help="the nera compiler that built it")
    build.add_argument("--runtime", required=True, type=Path, help="the libnera_runtime.a it linked")
    build.add_argument("--erl", help=f"erl of OTP {OTP_VERSION} (default: erl on PATH)")
    build.add_argument("--out", required=True, type=Path, help="new bundle directory")
    check = commands.add_parser("verify", help="check a bundle or an installed prefix against its manifest")
    check.add_argument("path", type=Path)
    setup = commands.add_parser("install", help="target: verify the bundle and the target, then install it")
    setup.add_argument("bundle", type=Path)
    setup.add_argument("--prefix", required=True, type=Path)
    for name, text in (("start", "start the supervised service, then probe it"),
                       ("stop", "stop the service and its supervisor"),
                       ("restart", "replace the service process gracefully, then probe it"),
                       ("status", "show the supervisor, service and last events"),
                       ("rollback", "switch to the BEAM release and restart"),
                       ("forward", "switch to the native artifact and restart"),
                       ("supervise", "run the supervisor in the foreground (start runs this)")):
        commands.add_parser(name, help=text).add_argument("--prefix", required=True, type=Path)
    crash = commands.add_parser("crash-check", help="crash the running service and check its report and restart")
    crash.add_argument("--prefix", required=True, type=Path)
    crash.add_argument("--mode", choices=("emfile", "kill"), default="emfile",
                       help="emfile: exhaust descriptors so the acceptor exits (Linux); kill: SIGKILL the process")
    probe = commands.add_parser("health", help="probe the echo service")
    probe.add_argument("--host", default="127.0.0.1")
    probe.add_argument("--port", type=int, default=PORT)
    probe.add_argument("--timeout", type=float, default=HEALTH_SECONDS)
    args = parser.parse_args(argv)
    try:
        if args.command == "package":
            emit(step="package", **package(args.native, args.source, args.compiler, args.runtime, args.out, args.erl))
        elif args.command == "verify":
            emit(step="verify", **verify(args.path))
        elif args.command == "install":
            emit(step="install", **install(args.bundle, Paths(args.prefix)))
        elif args.command == "health":
            emit(step="health", **health(args.host, args.port, args.timeout))
        elif args.command == "supervise":
            return Supervisor(Paths(args.prefix)).main()
        else:
            paths = Paths(args.prefix)
            if args.command == "start":
                emit(step="start", **start(paths))
                emit(step="health", **health())
            elif args.command == "stop":
                emit(step="stop", **stop(paths))
            elif args.command == "restart":
                emit(step="restart", **restart(paths))
                emit(step="health", **health())
            elif args.command == "status":
                emit(step="status", **status(paths))
            elif args.command in ("rollback", "forward"):
                emit(step=args.command, **switch(paths, "beam" if args.command == "rollback" else "nera"))
                if supervisor_pid(paths):
                    emit(step="health", **health())
            elif args.command == "crash-check":
                emit(step="crash-check", **crash_check(paths, args.mode))
    except DeployError as error:
        emit(step=args.command, error=str(error))
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
