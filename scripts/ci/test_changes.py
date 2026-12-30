"""Unit tests for the CI change map (scripts/ci/changes.py).

Intent: the captain asked CI to check only what a change touches. The file lists
below are the real changed files of Nera's first three pull requests.
"""
import os
import sys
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
COMPILER_SET = {"rust", "build", "e2e", "cowlib", "thoas", "poolboy", "cross", "windows"}


def selected(files, event="pull_request"):
    return {job for job, on in changes.plan(files, event).items() if on}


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

    def test_release_target_and_its_workflow_start_no_job(self):
        # Intent: moving the next-release target must not cost a CI run.
        self.assertEqual(selected([".github/release-target.json",
                                   ".github/workflows/release-milestone.yml"]), set())

    def test_native_test_storage_regression_runs_with_the_compiler(self):
        self.assertEqual(selected(["scripts/test-test-storage.py"]), {"build", "e2e"})
        self.assertEqual(selected(["scripts/test-app-specs.py"]), {"build", "e2e"})

    def test_cross_script(self):
        self.assertEqual(selected(["scripts/test-cross.sh"]), {"build", "cross"})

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
        # Linux e2e part 1 steps only, so they start the build and e2e jobs.
        for path in ("scripts/test-ssl-client.py", "scripts/test-ssl-interop.py",
                     "scripts/test-ssl-server.py"):
            with self.subTest(path=path):
                self.assertEqual(selected([path]), {"build", "e2e"})

    def test_gitattributes_starts_every_job(self):
        # Intent: .gitattributes sets line endings that tests read, so a change to it
        # runs every job, and every job's checkout applies it.
        self.assertEqual(selected([".gitattributes"]), set(changes.JOBS))

    def test_union_of_several_files(self):
        self.assertEqual(selected(["crates/nera-fmt/src/lib.rs", "editors/vscode-nera/package.json"]),
                         {"rust", "windows", "vscode"})


if __name__ == "__main__":
    unittest.main()
