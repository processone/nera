"""Tests for echo_deploy.py, the Gate 4 deploy and rollback kit.

The fixtures in echo_deploy_fixtures are real readings from a rehearsal on a GitHub-hosted Ubuntu 24.04
runner: readelf output for the native echo_server, the clean target's loader listing of it, and the
crash files the kit's supervisor wrote when each engine's acceptor failed with emfile and when the
native service was killed.
The health probe cases build the real service and two of Gate 2's planted bugs with the compiler
named by NERA_COMPILER, and skip without it. Run with
`NERA_COMPILER=target/release/nera python3 -m unittest discover -s examples -p 'test_echo_*.py'`.
"""

import contextlib
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
import unittest

import check_echo_fuzz as fuzz
import echo_deploy as kit

FIXTURES = Path(__file__).with_name("echo_deploy_fixtures")


@contextlib.contextmanager
def serving(executable):
    with open(executable.with_suffix(".log"), "wb+") as log:
        process = subprocess.Popen([str(executable)], cwd=executable.parent, stdout=log, stderr=log)
        try:
            deadline = time.monotonic() + 10
            while kit.READY not in executable.with_suffix(".log").read_bytes():
                if process.poll() is not None or time.monotonic() > deadline:
                    raise AssertionError(f"{executable.name} did not start")
                time.sleep(0.01)
            yield process
        finally:
            process.kill()
            process.wait()


class RuntimeDependencies(unittest.TestCase):
    # Intent: NERA-705 asks for a manifest that records the artifact's runtime dependencies.
    def setUp(self):
        self.native = kit.parse_readelf((FIXTURES / "readelf-native.txt").read_text())

    def test_the_loader_and_libraries_the_native_artifact_needs(self):
        self.assertEqual(self.native["interpreter"], "/lib64/ld-linux-x86-64.so.2")
        self.assertEqual(self.native["needed"], ["libm.so.6", "libgcc_s.so.1", "libc.so.6", "ld-linux-x86-64.so.2"])
        self.assertEqual((self.native["class"], self.native["machine"]), ("ELF64", "Advanced Micro Devices X86-64"))
        self.assertEqual(self.native["runpath"], [])

    def test_symbol_versions_are_grouped_by_library(self):
        self.assertEqual(self.native["versions"]["libm.so.6"], ["GLIBC_2.29", "GLIBC_2.2.5"])
        self.assertEqual(self.native["versions"]["libgcc_s.so.1"], ["GCC_4.2.0", "GCC_3.3", "GCC_3.0"])
        self.assertEqual(self.native["versions"]["ld-linux-x86-64.so.2"], ["GLIBC_2.3"])
        self.assertEqual(len(self.native["versions"]["libc.so.6"]), 19)

    def test_glibc_needed_is_the_newest_version_compared_as_numbers(self):
        # libc.so.6 also asks for GLIBC_2.3.4 and GLIBC_2.9, which sort after GLIBC_2.34 as text.
        self.assertEqual(kit.glibc_required({"native/echo_server": self.native}), (2, 34))


class LoaderListing(unittest.TestCase):
    # Intent: NERA-705 asks for an install that checks a clean target provides the runtime dependencies.
    def test_every_library_the_native_artifact_needs_is_resolved_on_the_clean_target(self):
        # The loader lists itself by path alone; the rehearsal's first install was refused for missing it.
        resolved, missing = kit.parse_ld_list((FIXTURES / "ld-list-native.txt").read_text())
        self.assertEqual(missing, [])
        self.assertEqual(resolved, {"libm.so.6": "/lib/x86_64-linux-gnu/libm.so.6",
                                    "libgcc_s.so.1": "/lib/x86_64-linux-gnu/libgcc_s.so.1",
                                    "libc.so.6": "/lib/x86_64-linux-gnu/libc.so.6",
                                    "ld-linux-x86-64.so.2": "/lib64/ld-linux-x86-64.so.2"})


class CrashReport(unittest.TestCase):
    # Intent: NERA-705 asks for a crash-report check: the runtime's own report of why the service died.
    EMFILE = "{acceptor_stopped,{accept_failed,emfile}}"

    def report(self, name):
        return (FIXTURES / name).read_text()

    def test_the_reason_in_natives_report(self):
        self.assertEqual(kit.runtime_report("nera", self.report("crash-nera-emfile.txt")), self.EMFILE)

    def test_the_reason_in_beams_report(self):
        self.assertEqual(kit.runtime_report("beam", self.report("crash-beam-emfile.txt")), self.EMFILE)

    def test_a_killed_service_has_no_runtime_report(self):
        self.assertIsNone(kit.runtime_report("nera", self.report("crash-nera-kill.txt")))


class BundleVerification(unittest.TestCase):
    # Intent: NERA-705 asks for a manifest with sha256 of the artifact; install must refuse a bundle that differs.
    def setUp(self):
        self.scratch = tempfile.TemporaryDirectory(prefix="echo-bundle-")
        self.root = Path(self.scratch.name)
        for relative, original in (("source/echo_server.erl", fuzz.SOURCE),
                                   ("kit/echo_deploy.py", Path(kit.__file__))):
            (self.root / relative).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(original, self.root / relative)
        (self.root / "kit/echo_deploy.py").chmod(0o755)
        self.manifest = {"format": kit.MANIFEST_FORMAT, "files": kit.file_entries(self.root)}

    def tearDown(self):
        self.scratch.cleanup()

    def test_an_unchanged_bundle_matches(self):
        self.assertEqual(kit.verify_files(self.root, self.manifest), [])

    def test_one_changed_byte_is_found(self):
        path = self.root / "source/echo_server.erl"
        data = bytearray(path.read_bytes())
        data[100] ^= 0x01
        path.write_bytes(bytes(data))
        self.assertEqual(kit.verify_files(self.root, self.manifest), [("source/echo_server.erl", "sha256 differs")])

    def test_a_missing_file_and_an_extra_file_are_found(self):
        (self.root / "source/echo_server.erl").rename(self.root / "source/echo_server.erl.orig")
        self.assertEqual(kit.verify_files(self.root, self.manifest),
                         [("source/echo_server.erl", "missing"), ("source/echo_server.erl.orig", "not in manifest")])

    def test_a_lost_executable_bit_is_found(self):
        (self.root / "kit/echo_deploy.py").chmod(0o644)
        self.assertEqual(kit.verify_files(self.root, self.manifest), [("kit/echo_deploy.py", "not executable")])


class HealthProbe(unittest.TestCase):
    # Intent: NERA-705 asks for an echo health probe; it must reject a service that answers wrongly.
    @classmethod
    def setUpClass(cls):
        compiler = os.environ.get("NERA_COMPILER")
        if not compiler:
            raise unittest.SkipTest("NERA_COMPILER is not set; the probe cases build the real service")
        cls.scratch = tempfile.TemporaryDirectory(prefix="echo-probe-")
        cls.services = {}
        for name in ("service", "drop_byte_on_4096_read", "no_close_after_half_close"):
            directory = Path(cls.scratch.name) / name
            directory.mkdir()
            text = fuzz.SOURCE.read_text() if name == "service" else fuzz.planted_source(name)
            (directory / "echo_server.erl").write_text(fuzz.with_backlog(text))
            subprocess.run([compiler, "build", "echo_server.erl", "-j", "1", "-e", "echo_server:start",
                            "-o", "echo_server"], cwd=directory, check=True, capture_output=True)
            cls.services[name] = directory / "echo_server"

    @classmethod
    def tearDownClass(cls):
        cls.scratch.cleanup()

    def test_the_service_passes(self):
        with serving(self.services["service"]):
            result = kit.health()
        self.assertEqual(result["health"], "pass")
        self.assertEqual(result["bytes"], 14 + 8448)

    def test_a_service_that_drops_the_4096th_stream_byte_fails(self):
        # The 14-byte greeting comes first, so stream byte 4096 is byte 4096 - 1 - 14 = 4081 of the bulk.
        with serving(self.services["drop_byte_on_4096_read"]):
            with self.assertRaisesRegex(kit.HealthError, r"^bulk: wrong echo from byte 4081 \(8447 of 8448 bytes"):
                kit.health(timeout=2)

    def test_a_service_that_never_closes_after_a_half_close_fails(self):
        with serving(self.services["no_close_after_half_close"]):
            with self.assertRaisesRegex(kit.HealthError, r"^half-close: no progress after 0 bytes"):
                kit.health(timeout=2)

    def test_no_listener_fails(self):
        with self.assertRaisesRegex(kit.HealthError, r"^connect to 127\.0\.0\.1:4000 failed"):
            kit.health(timeout=1)


if __name__ == "__main__":
    unittest.main()
