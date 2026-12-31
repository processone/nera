"""Unit tests for the CI change map (scripts/ci/changes.py).

Intent: the captain asked CI to check only what a change touches. The file lists
below are the real changed files of Nera's first three pull requests.
"""
import json
import os
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import changes  # noqa: E402

PR1 = [
    ".github/workflows/ci.yml",
    "README.md",
    "docs/KNOWN_LIMITS.md",
    "docs/PROJECT_STATUS.md",
    "docs/RELEASE.md",
]
PR2 = [
    "COMPATIBILITY.md",
    "benchmarks/cowlib_bench.erl",
    "benchmarks/cowlib_bench.sh",
    "docs/KNOWN_LIMITS.md",
    "examples/cowlib_demo/README.md",
    "scripts/test-cowlib-demo.py",
]
PR3 = [
    ".github/workflows/release.yml",
    "docs/KNOWN_LIMITS.md",
    "docs/RELEASE.md",
    "editors/jetbrains-nera/build.gradle.kts",
    "editors/vscode-nera/package.json",
]
# "fix(build): pin the program compile date with SOURCE_DATE_EPOCH": compiler only.
COMPILE_DATE_FIX = [
    "CHANGELOG.md",
    "crates/nera/src/main.rs",
    "crates/nera/tests/parallel_build.rs",
    "docs/USAGE.md",
]
# A runtime socket change with its changelog entry.
RUNTIME_FIX = [
    "CHANGELOG.md",
    "crates/nera-runtime/src/socket.rs",
]
# "chore(otp-coverage): measure each library as its own build sees it" (ef6cd5da):
# only the coverage tool and its docs. The report's docs start no job.
COVERAGE_ONLY = [
    "COMPATIBILITY.md",
    "docs/KNOWN_LIMITS.md",
    "docs/PRODUCTION_ROADMAP.md",
    "scripts/otp-coverage/corpus.txt",
    "scripts/otp-coverage/scan.escript",
    "scripts/otp_coverage.py",
    "scripts/test-otp-coverage.py",
]
# "fix(ssl): keep reading after a write shutdown, as OTP does" (#277): an SSL
# driver beside a stdlib change.
SSL_SHUTDOWN_FIX = [
    "CHANGELOG.md",
    "COMPATIBILITY.md",
    "docs/KNOWN_LIMITS.md",
    "erlang/stdlib/ssl.erl",
    "scripts/test-ssl-interop.py",
    "tests/ssl_e2e/ssl_client_e2e.erl",
    "tests/ssl_e2e/ssl_cross_peer.erl",
]
COMPILER_SET = {"rust", "build", "e2e", "cowlib", "thoas", "poolboy", "cross", "windows"}
ALL_SHARDS = [("linux", 1), ("linux", 2), ("linux", 3), ("macos", 1), ("macos", 2), ("macos", 3)]
SSL_DRIVERS = ("scripts/test-ssl-client.py", "scripts/test-ssl-server.py", "scripts/test-ssl-interop.py")
# The SSL drivers' fixtures, as tracked in tests/ssl_e2e/.
SSL_E2E_ERLANG = ("tests/ssl_e2e/ssl_client_e2e.erl", "tests/ssl_e2e/ssl_cross_peer.erl",
                  "tests/ssl_e2e/ssl_server_e2e.erl")


def selected(files, event="pull_request"):
    return {job for job, on in changes.plan(files, event).items() if on}


def shards(files, event="pull_request"):
    """(system, part) of each end-to-end job the change starts."""
    return [(entry["slug"], entry["part"])
            for entry in changes.matrices(files, event)["e2e_matrix"]["include"]]


def built(files, event="pull_request"):
    """Systems the build job runs on for the change."""
    return [entry["slug"] for entry in changes.matrices(files, event)["build_matrix"]["include"]]


class ChangeMapTest(unittest.TestCase):
    def test_pr1_changes_ci_so_everything_runs(self):
        self.assertEqual(selected(PR1), set(changes.JOBS))

    def test_pr2_has_a_file_no_rule_names_so_everything_runs(self):
        self.assertEqual(selected(PR2), set(changes.JOBS))
        self.assertEqual(selected([f for f in PR2 if f != "scripts/test-cowlib-demo.py"]), {"windows"})

    def test_pr3_runs_only_the_plugin_and_packaging_jobs(self):
        self.assertEqual(selected(PR3), {"vscode", "jetbrains", "packaging"})

    def test_docs_only_starts_no_job(self):
        self.assertEqual(selected(["docs/RELEASE.md", "README.md", "tests/README.md",
                                   "editors/emacs-nera/nera.el"]), set())

    def test_windows_runs_on_formatter_inputs_in_sample_trees(self):
        # The workspace formatter sweeps tracked Erlang files even in sample trees.
        for path in ("benchmarks/cowlib_bench.erl", "demo/editors/vscode/src/greeter.erl",
                     "docs/baselines/2026-10-10/formatter_guard_probe.erl", "examples/bif_test.erl"):
            with self.subTest(path=path):
                self.assertEqual(selected([path]), {"windows"})

    def test_formatter_crate_runs_rust_and_windows_checks(self):
        self.assertEqual(selected(["crates/nera-fmt/src/lib.rs"]), {"rust", "windows"})

    def test_other_crates_run_compiler_jobs(self):
        self.assertEqual(selected(COMPILE_DATE_FIX), COMPILER_SET)
        self.assertEqual(shards(COMPILE_DATE_FIX), ALL_SHARDS)
        self.assertEqual(built(COMPILE_DATE_FIX), ["linux", "macos"])
        self.assertEqual(selected(["erlang/stdlib/lists.erl"]), COMPILER_SET)

    def test_runtime_and_build_inputs_run_the_compiler_jobs_only(self):
        # Intent: the blocking TCP fallback and its lint job are retired, so a
        # runtime change runs the compiler jobs and no separate fallback job.
        self.assertNotIn("fallback", changes.JOBS)
        self.assertEqual(selected(RUNTIME_FIX), COMPILER_SET)
        for path in ("crates/nera-runtime/build.rs", "crates/nera-runtime/build_policy.rs",
                     "Cargo.toml", "Cargo.lock", "rust-toolchain.toml"):
            self.assertEqual(selected([path]), COMPILER_SET, path)

    def test_erlang_fixture_used_by_rust_runs_windows_as_well(self):
        self.assertEqual(selected(["tests/type_spec_attrs.erl"]),
                         {"rust", "build", "e2e", "windows"})
        self.assertEqual(selected(["tests/include/test_record.hrl"]), {"rust", "build", "e2e"})

    def test_each_integration_suite_runs_with_the_build(self):
        self.assertEqual(selected(["tests/integration/cowlib/runner.py"]), {"build", "cowlib"})
        self.assertEqual(selected(["tests/integration/thoas/differential/runner.py"]), {"build", "thoas"})
        self.assertEqual(selected(["tests/integration/poolboy/nera.toml"]), {"build", "poolboy"})
        # Integration (macOS arm64) runs each suite with the macOS compiler.
        for path in ("tests/integration/cowlib/runner.py", "tests/integration/thoas/differential/runner.py",
                     "tests/integration/poolboy/nera.toml"):
            with self.subTest(path=path):
                self.assertEqual(built([path]), ["linux", "macos"])
                self.assertEqual(shards([path]), [])

    def test_release_target_and_its_workflow_start_no_job(self):
        # Intent: moving the next-release target must not cost a CI run.
        self.assertEqual(selected([".github/release-target.json",
                                   ".github/workflows/release-milestone.yml"]), set())

    def test_part_1_drivers_start_part_1_on_each_system(self):
        # Intent: a file starts only the end-to-end parts that run it. ci.yml runs
        # these drivers in part 1 on Linux and on macOS.
        for path in ("scripts/test-test-storage.py", "scripts/test-app-specs.py",
                     "scripts/test-stacktrace-order.py"):
            with self.subTest(path=path):
                self.assertEqual(selected([path]), {"build", "e2e"})
                self.assertEqual(shards([path]), [("linux", 1), ("macos", 1)])
                self.assertEqual(built([path]), ["linux", "macos"])

    def test_ssl_driver_fixtures_start_only_linux_part_1(self):
        # Intent: `nera test` reads only top-level tests/*.erl, so tests/ssl_e2e/ runs
        # only through the SSL drivers in Linux part 1.
        self.assertEqual(selected(["tests/ssl_e2e/server.escript"]), {"build", "e2e"})
        for path in SSL_E2E_ERLANG:
            with self.subTest(path=path):
                # The workspace formatter sweeps every tracked .erl file, so Windows runs too.
                self.assertEqual(selected([path]), {"build", "e2e", "windows"})
        for path in SSL_E2E_ERLANG + ("tests/ssl_e2e/server.escript",):
            with self.subTest(path=path):
                self.assertEqual(shards([path]), [("linux", 1)])
                self.assertEqual(built([path]), ["linux"])
        # #277 without its stdlib change: its SSL driver and fixtures, and docs.
        without_stdlib = [path for path in SSL_SHUTDOWN_FIX if path != "erlang/stdlib/ssl.erl"]
        self.assertEqual(selected(without_stdlib), {"build", "e2e", "windows"})
        self.assertEqual(shards(without_stdlib), [("linux", 1)])

    def test_restart_and_scanner_driver_starts_linux_part_1(self):
        # Intent: the restart and standard-input fixtures run in Linux part 1.
        for path in ("scripts/test-init-scan.py", "tests/scan_fixtures/stdin_input.txt"):
            with self.subTest(path=path):
                self.assertEqual(selected([path]), {"build", "e2e"})
                self.assertEqual(shards([path]), [("linux", 1)])
        for path in ("tests/restart_fixtures/init_restart_compat.erl",
                     "tests/scan_fixtures/stdin_driver.erl"):
            with self.subTest(path=path):
                self.assertEqual(selected([path]), {"build", "e2e", "windows"})
                self.assertEqual(shards([path]), [("linux", 1)])

    def test_logger_driver_starts_only_linux_part_1_and_its_build(self):
        # Intent: ci.yml runs scripts/test-logger.py in Linux part 1 only.
        self.assertEqual(selected(["scripts/test-logger.py"]), {"build", "e2e"})
        self.assertEqual(shards(["scripts/test-logger.py"]), [("linux", 1)])
        self.assertEqual(built(["scripts/test-logger.py"]), ["linux"])

    def test_mixed_diffs_union_their_shards_and_builds(self):
        self.assertEqual(shards(SSL_SHUTDOWN_FIX), ALL_SHARDS)
        self.assertEqual(built(SSL_SHUTDOWN_FIX), ["linux", "macos"])
        self.assertEqual(shards(["scripts/test-ssl-server.py", "scripts/test-app-specs.py"]),
                         [("linux", 1), ("macos", 1)])
        self.assertEqual(shards(["scripts/test-ssl-server.py", "scripts/test-cross.sh"]), [("linux", 1)])
        self.assertEqual(built(["scripts/test-ssl-server.py", "scripts/test-cross.sh"]), ["linux", "macos"])

    def test_build_and_e2e_flags_match_their_matrices(self):
        # GitHub rejects a started matrix job whose matrix lists nothing, and a
        # skipped flag must not leave a shard listed.
        for files in (PR1, PR2, PR3, COMPILE_DATE_FIX, RUNTIME_FIX, COVERAGE_ONLY, SSL_SHUTDOWN_FIX,
                      ["docs/RELEASE.md"], ["tests/integration/cowlib/runner.py"],
                      ["scripts/test-cross.sh"], ["crates/nera-fmt/src/lib.rs"], *([p] for p in SSL_DRIVERS)):
            with self.subTest(files=files):
                jobs = selected(files)
                self.assertEqual("build" in jobs, bool(built(files)))
                self.assertEqual("e2e" in jobs, bool(shards(files)))

    def test_cross_script(self):
        self.assertEqual(selected(["scripts/test-cross.sh"]), {"build", "cross"})
        self.assertEqual(built(["scripts/test-cross.sh"]), ["linux", "macos"])

    def test_windows_smoke_inputs_select_the_native_job(self):
        for path in (".github/workflows/windows-smoke.yml", "scripts/test-windows-smoke.py",
                     "tests/integration/windows/windows_smoke.erl", "scripts/windows-tcp-fixtures.txt"):
            self.assertEqual(selected([path]), {"windows"}, path)
        for name in ("tcp_recv_line", "tcp_accept_kill", "tcp_recv_timeout_active", "tcp_recv_fin"):
            self.assertEqual(selected([f"tests/{name}.erl"]),
                             {"rust", "build", "e2e", "windows"}, name)

    def test_each_plugin_runs_alone(self):
        self.assertEqual(selected(["editors/vscode-nera/src/extension.ts"]), {"vscode"})
        self.assertEqual(selected(["editors/jetbrains-nera/build.gradle.kts"]), {"jetbrains"})

    def test_packaging_files(self):
        for path in ("scripts/dist.sh", "scripts/test-dist.py", "scripts/install-local.sh"):
            self.assertEqual(selected([path]), {"vscode", "jetbrains", "packaging"}, path)

    def test_cowboy_comparison_starts_no_job(self):
        for path in ("tests/integration/cowboy/compare.py",
                     "tests/integration/cowboy/verify.sh",
                     "tests/integration/cowboy/nera.toml",
                     "tests/integration/cowboy/tls_get.escript"):
            self.assertEqual(selected([path]), set(), path)

    def test_cowboy_erlang_source_starts_only_the_formatter_windows_job(self):
        self.assertEqual(selected(["tests/integration/cowboy/src/hello.erl"]), {"windows"})

    def test_unnamed_file_and_change_map_run_everything(self):
        for path in ("scripts/new-thing.py", ".gitignore", "scripts/ci/changes.py"):
            self.assertEqual(selected([path]), set(changes.JOBS), path)

    def test_push_and_manual_start_run_everything(self):
        for event in ("push", "workflow_dispatch"):
            self.assertEqual(selected([], event), set(changes.JOBS))
            self.assertEqual(shards([], event), ALL_SHARDS)
            self.assertEqual(built([], event), ["linux", "macos"])

    def test_github_output_carries_the_matrices_ci_reads(self):
        # ci.yml expands build and e2e from these lines and reads slug, os, name
        # and part from each entry.
        script = os.path.join(os.path.dirname(os.path.abspath(__file__)), "changes.py")
        runner = {slug: (os_label, name) for slug, os_label, name in changes.SYSTEMS}
        with tempfile.TemporaryDirectory() as work:
            out = os.path.join(work, "github_output")
            subprocess.run([sys.executable, script, "--event", "pull_request"],
                           input="scripts/test-ssl-client.py\n", text=True, check=True,
                           capture_output=True, env=dict(os.environ, GITHUB_OUTPUT=out))
            with open(out, encoding="utf-8") as handle:
                lines = dict(line.rstrip("\n").split("=", 1) for line in handle)
        self.assertEqual(lines["e2e"], "true")
        self.assertEqual(json.loads(lines["e2e_matrix"]), {"include": [
            {"slug": "linux", "os": runner["linux"][0], "name": runner["linux"][1], "part": 1}]})
        self.assertEqual(json.loads(lines["build_matrix"]), {"include": [
            {"slug": "linux", "os": runner["linux"][0], "name": runner["linux"][1]}]})

    def test_coverage_tool_change_runs_only_the_quick_coverage_job(self):
        # Intent: the captain's pick on card-8466323f-nera-dev-review-2026-12-27 -
        # a change to the OTP coverage tool runs one quick job, not the Rust build.
        self.assertEqual(selected(COVERAGE_ONLY), {"coverage"})

    def test_coverage_tool_files_each_start_only_the_coverage_job(self):
        for path in ("scripts/otp_coverage.py", "scripts/otp-coverage/scan.escript",
                     "scripts/otp-coverage/corpus.txt", "scripts/otp-coverage-files-sockets.txt",
                     "scripts/test-otp-coverage.py", "scripts/test-otp-coverage-d.py"):
            with self.subTest(path=path):
                self.assertEqual(selected([path]), {"coverage"})

    def test_coverage_tool_patterns_do_not_match_neighbours(self):
        # A file under the same folder names but outside the tool's patterns is unnamed,
        # so it starts every job rather than the quick one.
        for path in ("scripts/otp-coverage/nested/deeper.py", "scripts/otp-coverage-notes.md.bak",
                     "scripts/test-otp-coverage.sh"):
            with self.subTest(path=path):
                self.assertEqual(selected([path]), set(changes.JOBS))

    def test_coverage_tool_change_with_compiler_change_runs_both(self):
        self.assertEqual(selected(COVERAGE_ONLY + ["crates/nera/src/main.rs"]),
                         {"coverage"} | COMPILER_SET)

    def test_branch_check_workflow_starts_only_the_jobs_it_runs(self):
        # Intent: NERA-830 review (#270, run 52480362333): a workflow-only diff of
        # branch-check.yml must not fall back to every job.
        self.assertEqual(selected([".github/workflows/branch-check.yml"]),
                         {"rust", "windows", "coverage"})

    def test_branch_check_workflow_unions_with_a_runtime_change(self):
        self.assertEqual(selected([".github/workflows/branch-check.yml",
                                   "crates/nera-runtime/src/socket.rs"]),
                         COMPILER_SET | {"coverage"})

    def test_ssl_drivers_start_only_the_e2e_path(self):
        # Intent: NERA-830 review (#277, run 52629970908): the SSL drivers run in the
        # Linux e2e part 1 steps only, so they start that shard and the Linux build.
        for path in SSL_DRIVERS:
            with self.subTest(path=path):
                self.assertEqual(selected([path]), {"build", "e2e"})
                self.assertEqual(shards([path]), [("linux", 1)])
                self.assertEqual(built([path]), ["linux"])
        self.assertEqual(shards(list(SSL_DRIVERS)), [("linux", 1)])

    def test_gitattributes_starts_every_job(self):
        # Intent: .gitattributes sets line endings that tests read, so a change to it
        # runs every job, and every job's checkout applies it.
        self.assertEqual(selected([".gitattributes"]), set(changes.JOBS))

    def test_union_of_several_files(self):
        self.assertEqual(selected(["crates/nera-fmt/src/lib.rs", "editors/vscode-nera/package.json"]),
                         {"rust", "windows", "vscode"})


if __name__ == "__main__":
    unittest.main()
