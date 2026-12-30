#!/usr/bin/env python3
"""Map the files a change touches to the CI jobs that must run.

CI's first job runs this script. The rules live here, in one place, and the
unit test next to it (test_changes.py) feeds them real changed-file lists.

    changes.py --event pull_request < changed-files.txt
    changes.py --event push          # no file list needed

Output: one `name=true|false` line per job, written to $GITHUB_OUTPUT when set
and to stdout otherwise.

Rules, first match wins:
  * Documentation and sample trees start no job, nor do the release target
    file and its workflow. Every tracked .erl change also starts Windows,
    because its Rust formatter tests read every tracked .erl file.
  * The Cowboy comparison (tests/integration/cowboy/) is run by hand with
    verify.sh and no CI job runs it, so a change there starts no job.
  * Runtime crate, workspace Cargo.toml, lock and toolchain changes start the
    compiler jobs, as every crate change does.
  * A file that no rule names starts every job, so a new kind of file is
    never silently skipped.
  * The OTP coverage tool (scripts/otp_coverage.py, scripts/otp-coverage/,
    scripts/otp-coverage-*.txt, scripts/test-otp-coverage*.py) starts only the
    `coverage` job: OTP, Python and one debug build of the nera CLI, with no release build.
  * `.gitattributes` sets line endings that tests read, so it starts every job.
  * The branch check workflow (.github/workflows/branch-check.yml) starts the
    `rust`, `windows` and `coverage` jobs it runs itself, not every job.
  * The SSL drivers (scripts/test-ssl-client.py, scripts/test-ssl-interop.py,
    scripts/test-ssl-server.py) start `build` and `e2e`, the job whose Linux part 1 runs them.
  * Pushes to main and manual starts run every job (see `--event`).
"""
import argparse
import fnmatch
import os
import posixpath
import sys

JOBS = (
    "rust",
    "build",
    "e2e",
    "cowlib",
    "thoas",
    "poolboy",
    "cross",
    "windows",
    "vscode",
    "jetbrains",
    "packaging",
    "coverage",
)

ALL = frozenset(JOBS)
NONE = frozenset()
# Jobs that run the compiler built by the shared build job.
COMPILER_JOBS = frozenset({"e2e", "cowlib", "thoas", "poolboy", "cross"})

RUST = frozenset({"rust"})
WINDOWS = frozenset({"windows"})
COMPILER = RUST | COMPILER_JOBS | WINDOWS | {"build"}
RUNTIME = COMPILER
TEST_SOURCES = frozenset({"rust", "build", "e2e"})
PACKAGING = frozenset({"vscode", "jetbrains", "packaging"})
COVERAGE = frozenset({"coverage"})
# The branch check workflow runs the Linux Rust checks, the Windows smoke job and the coverage job.
BRANCH_CHECK = RUST | WINDOWS | COVERAGE
# The SSL drivers run in the Linux e2e part 1 steps, which the e2e job runs.
SSL_DRIVER = frozenset({"build", "e2e"})

DOC_PREFIXES = ("docs/", "benchmarks/", "examples/", "demo/", "editors/emacs-nera/")

# The OTP coverage tool: (directory, file name pattern). Its files stay out of
# the compiler jobs, which a change to the report never needs.
COVERAGE_TOOL_FILES = (
    ("scripts", "otp_coverage.py"),
    ("scripts", "otp-coverage-*.txt"),
    ("scripts", "test-otp-coverage*.py"),
    ("scripts/otp-coverage", "*"),
)

# (path prefix, jobs). Checked in order after the special cases in `jobs_for`.
PREFIX_RULES = (
    ("crates/nera-fmt/", RUST | WINDOWS),
    ("crates/nera-runtime/", RUNTIME),
    ("crates/", COMPILER),
    ("erlang/", COMPILER),
    ("tests/include/", TEST_SOURCES),
    ("tests/integration/cowlib/", frozenset({"build", "cowlib"})),
    ("tests/integration/thoas/", frozenset({"build", "thoas"})),
    ("tests/integration/poolboy/", frozenset({"build", "poolboy"})),
    ("tests/integration/windows/", WINDOWS),
    # Run by hand with verify.sh, not by any CI job; its .erl sources still
    # start Windows through the rule in `plan`.
    ("tests/integration/cowboy/", NONE),
    ("editors/vscode-nera/", frozenset({"vscode"})),
    ("editors/jetbrains-nera/", frozenset({"jetbrains"})),
)

EXACT_RULES = {
    "Cargo.toml": RUNTIME,
    "Cargo.lock": RUNTIME,
    "rust-toolchain.toml": RUNTIME,
    "scripts/test-cross.sh": frozenset({"build", "cross"}),
    "scripts/test-windows-smoke.py": WINDOWS,
    "scripts/windows-tcp-fixtures.txt": WINDOWS,
    ".github/workflows/windows-smoke.yml": WINDOWS,
    "scripts/test-test-storage.py": frozenset({"build", "e2e"}),
    "scripts/test-app-specs.py": frozenset({"build", "e2e"}),
    ".github/workflows/release.yml": PACKAGING,
    # Release milestone: runs from main on its own; the target file is its input.
    ".github/workflows/release-milestone.yml": NONE,
    ".github/release-target.json": NONE,
    "scripts/dist.sh": PACKAGING,
    "scripts/test-dist.py": PACKAGING,
    "scripts/install-local.sh": PACKAGING,
    # Line endings that tests read; every job checks out with it applied.
    ".gitattributes": ALL,
    ".github/workflows/branch-check.yml": BRANCH_CHECK,
    "scripts/test-ssl-client.py": SSL_DRIVER,
    "scripts/test-ssl-interop.py": SSL_DRIVER,
    "scripts/test-ssl-server.py": SSL_DRIVER,
}


def is_coverage_tool(path: str) -> bool:
    """True for a file of the OTP coverage tool, matched by directory and name."""
    directory, name = posixpath.split(path)
    return any(directory == d and fnmatch.fnmatchcase(name, pattern)
               for d, pattern in COVERAGE_TOOL_FILES)


def jobs_for(path: str) -> frozenset:
    """Jobs one changed file starts. Unnamed files start everything."""
    if path.startswith(DOC_PREFIXES) or path.endswith(".md"):
        return NONE
    # The change map itself and the workflow that runs it change every job.
    if path == ".github/workflows/ci.yml" or path.startswith("scripts/ci/"):
        return ALL
    if is_coverage_tool(path):
        return COVERAGE
    for prefix, jobs in PREFIX_RULES:
        if path.startswith(prefix):
            return jobs
    if path in EXACT_RULES:
        return EXACT_RULES[path]
    # tests/<name>.erl: the end-to-end tests; some Rust unit tests include_str! them.
    if path.startswith("tests/") and path.endswith(".erl") and "/integration/" not in path:
        return TEST_SOURCES
    return ALL


def plan(files, event: str = "pull_request") -> dict:
    """Return {job: bool} for a changed-file list and the triggering event."""
    if event != "pull_request":
        selected = set(ALL)
    else:
        selected = set()
        for path in files:
            selected |= jobs_for(path)
            if path.endswith(".erl"):
                selected |= WINDOWS
        # Everything that runs the compiler needs it built first.
        if selected & COMPILER_JOBS:
            selected.add("build")
    return {job: job in selected for job in JOBS}


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--event", default="pull_request",
                        help="GitHub event name; anything but pull_request runs every job")
    args = parser.parse_args(argv)
    files = []
    if args.event == "pull_request":
        files = [line.strip() for line in sys.stdin if line.strip()]
        if not files:
            # Nothing listed (empty diff or failed listing): do not skip checks.
            files = ["<unknown>"]
    result = plan(files, args.event)
    lines = [f"{job}={'true' if on else 'false'}" for job, on in result.items()]
    out = os.environ.get("GITHUB_OUTPUT")
    if out:
        with open(out, "a", encoding="utf-8") as handle:
            handle.write("\n".join(lines) + "\n")
    print("\n".join(lines))
    return 0


if __name__ == "__main__":
    sys.exit(main())
