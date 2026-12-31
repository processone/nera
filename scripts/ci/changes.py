#!/usr/bin/env python3
"""Map the files a change touches to the CI jobs that must run.

CI's first job runs this script. The rules live here, in one place, and the
unit test next to it (test_changes.py) feeds them real changed-file lists.

    changes.py --event pull_request < changed-files.txt
    changes.py --event push          # no file list needed

Output: one `name=true|false` line per job, then `build_matrix=` and
`e2e_matrix=` lines whose JSON is the strategy matrix of the build and
end-to-end jobs. Written to $GITHUB_OUTPUT when set, and always to stdout.

Rules, first match wins:
  * Documentation and sample trees start no job, nor do the release target
    file and its workflow. Every tracked .erl change also starts Windows,
    because its Rust formatter tests read every tracked .erl file.
  * The Cowboy comparison (tests/integration/cowboy/) is run by hand with
    verify.sh and no CI job runs it, so a change there starts no job.
  * Runtime crate, workspace Cargo.toml, lock and toolchain changes start the
    compiler jobs, as every crate change does.
  * A rule names the end-to-end job as `e2e`, which is every shard, or names
    single shards (`shard("linux", 1)`) for a file that only those parts run.
    The build job then builds only the systems whose compiler a started job fetches.
  * A file that no rule names starts every job, so a new kind of file is
    never silently skipped.
  * The OTP coverage tool (scripts/otp_coverage.py, scripts/otp-coverage/,
    scripts/otp-coverage-*.txt, scripts/test-otp-coverage*.py) starts only the
    `coverage` job: OTP, Python and one debug build of the nera CLI, with no release build.
  * `.gitattributes` sets line endings that tests read, so it starts every job.
  * The branch check workflow (.github/workflows/branch-check.yml) starts the
    `rust`, `windows` and `coverage` jobs it runs itself, not every job.
  * The SSL drivers (scripts/test-ssl-client.py, scripts/test-ssl-interop.py,
    scripts/test-ssl-server.py) and their tests/ssl_e2e/ fixtures start the
    Linux build and Linux end-to-end part 1, which runs them.
  * Pushes to main and manual starts run every job (see `--event`).
"""
import argparse
import fnmatch
import json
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

# The systems the build and end-to-end jobs run on: slug, runner, display name.
# ci.yml reads these two jobs' matrices from the change map, so a runner change
# goes here as well.
SYSTEMS = (
    ("linux", "ubuntu-26.04", "Linux x86_64"),
    ("macos", "macos-latest", "macOS arm64"),
)
# ci.yml runs end-to-end part K as `nera test --shard K/3`.
E2E_PARTS = (1, 2, 3)


def shard(slug: str, part: int) -> str:
    """The name a rule uses to start one end-to-end shard."""
    return f"e2e:{slug}:{part}"


E2E_SHARDS = tuple(shard(slug, part) for slug, _, _ in SYSTEMS for part in E2E_PARTS)
# Systems whose compiler each job other than end-to-end fetches. Cowlib, Thoas
# and Poolboy also run in Integration (macOS arm64); Cross-compile runs on both.
BUILD_FETCHES = {
    "cowlib": ("linux", "macos"),
    "thoas": ("linux", "macos"),
    "poolboy": ("linux", "macos"),
    "cross": ("linux", "macos"),
}
# Jobs that run the compiler built by the shared build job.
COMPILER_JOBS = frozenset({"e2e"}) | frozenset(BUILD_FETCHES)

RUST = frozenset({"rust"})
WINDOWS = frozenset({"windows"})
COMPILER = RUST | COMPILER_JOBS | WINDOWS | {"build"}
RUNTIME = COMPILER
TEST_SOURCES = frozenset({"rust", "build", "e2e"})
PACKAGING = frozenset({"vscode", "jetbrains", "packaging"})
COVERAGE = frozenset({"coverage"})
# The branch check workflow runs the Linux Rust checks, the Windows smoke job and the coverage job.
BRANCH_CHECK = RUST | WINDOWS | COVERAGE
# Files that ci.yml runs only in end-to-end part 1: on each system, or on Linux alone.
PART_1 = frozenset({"build", shard("linux", 1), shard("macos", 1)})
LINUX_PART_1 = frozenset({"build", shard("linux", 1)})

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
    # Fixtures of the SSL drivers; `nera test` reads only top-level tests/*.erl.
    ("tests/ssl_e2e/", LINUX_PART_1),
    ("tests/restart_fixtures/", LINUX_PART_1),
    ("tests/scan_fixtures/", LINUX_PART_1),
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
    "scripts/test-test-storage.py": PART_1,
    "scripts/test-app-specs.py": PART_1,
    "scripts/test-ssl-client.py": LINUX_PART_1,
    "scripts/test-ssl-server.py": LINUX_PART_1,
    "scripts/test-ssl-interop.py": LINUX_PART_1,
    "scripts/test-logger.py": LINUX_PART_1,
    "scripts/test-init-scan.py": LINUX_PART_1,
    "scripts/test-stacktrace-order.py": PART_1,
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


def selection(files, event: str = "pull_request") -> frozenset:
    """Jobs and end-to-end shards a changed-file list starts for the event."""
    if event != "pull_request":
        return ALL | frozenset(E2E_SHARDS)
    selected = set()
    for path in files:
        selected |= jobs_for(path)
        if path.endswith(".erl"):
            selected |= WINDOWS
    if "e2e" in selected:
        selected.update(E2E_SHARDS)
    if selected.intersection(E2E_SHARDS):
        selected.add("e2e")
    # The build job runs for the systems whose compiler a started job fetches,
    # so a rule's own `build` adds nothing without such a job.
    selected.discard("build")
    if build_systems(selected):
        selected.add("build")
    return frozenset(selected)


def build_systems(selected) -> frozenset:
    """Slugs of the systems whose compiler the selected jobs fetch."""
    wanted = {slug for job in selected for slug in BUILD_FETCHES.get(job, ())}
    wanted |= {slug for slug, _, _ in SYSTEMS for part in E2E_PARTS
               if shard(slug, part) in selected}
    return frozenset(wanted)


def plan(files, event: str = "pull_request") -> dict:
    """Return {job: bool} for a changed-file list and the triggering event."""
    selected = selection(files, event)
    return {job: job in selected for job in JOBS}


def matrices(files, event: str = "pull_request") -> dict:
    """Return the build and e2e strategy matrices ci.yml expands."""
    selected = selection(files, event)
    built = build_systems(selected)
    build = [{"slug": slug, "os": runner, "name": name}
             for slug, runner, name in SYSTEMS if slug in built]
    e2e = [{"slug": slug, "os": runner, "name": name, "part": part}
           for slug, runner, name in SYSTEMS for part in E2E_PARTS
           if shard(slug, part) in selected]
    return {"build_matrix": {"include": build}, "e2e_matrix": {"include": e2e}}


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
    lines += [f"{name}={json.dumps(matrix, separators=(',', ':'))}"
              for name, matrix in matrices(files, args.event).items()]
    out = os.environ.get("GITHUB_OUTPUT")
    if out:
        with open(out, "a", encoding="utf-8") as handle:
            handle.write("\n".join(lines) + "\n")
    print("\n".join(lines))
    return 0


if __name__ == "__main__":
    sys.exit(main())
