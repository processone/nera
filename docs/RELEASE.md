# Release Process

## Overview

**Experimental releases only (2026-11-12).** Read
[PROJECT_STATUS.md](PROJECT_STATUS.md) and [KNOWN_LIMITS.md](KNOWN_LIMITS.md)
before tagging. The first release is `v0.1.0`, published as a full GitHub
release (the tag has no suffix, so the workflow does not mark it as a
prerelease). It stays experimental in the docs until 1.0. Later prereleases
with a suffix, such as `v0.2.0-experimental`, are published as GitHub
prereleases. Native archives get an installed smoke test, but the tag
workflow does not run the full source suites. Packaging success is not release
validation.

**CI and Release are active.** The private CI pause (2026-10-12) ended when
the repository went public. Pull requests run CI. A `v*` tag starts Release;
a version mismatch or a failed package job blocks publication. The 0.1.2
candidate adds a native Windows x64 MSVC ZIP to the four Linux and macOS
tarballs and two IDE packages. A `tmp/check-release-*` branch push builds the
same packages without creating a GitHub Release.

## Resuming Workflows After Going Public

Changing visibility does not re-enable manually disabled workflows. Once Nera
is open source:

1. Confirm the repository is public, review current GitHub runner/storage
   pricing and the expected checks/protections. Standard hosted runners are
   free for public repositories under current pricing, not a guarantee of a
   zero overall bill. If required checks conflict with the pause, request a
   specific decision without changing or bypassing protections.
2. On GitHub, open **Actions > CI > Enable workflow** and
   **Actions > Release > Enable workflow**. Confirm both are `active` using
   the workflow list or GitHub API (`GET /repos/processone/nera/actions/workflows`).
3. On a PR targeting `main` or `mr/**` that changes the runtime or codegen,
   verify a new CI run with Linux x86_64, macOS arm64, both cross-compile jobs
   (including Windows COFF on macOS), and Windows x64 MSVC native smoke.
   Confirm their results on the proposed revision; investigate failures rather
   than treating activation as validation.

Events during the pause are not automatically replayed. Do not push a test tag
to verify Release: every `v*` tag, including a release-candidate tag, can publish
a real release once enabled. Verify its active state without a publication.
Reactivation, visibility changes and publication are separate future actions;
this pause does not authorize them.

## Release target

`.github/release-target.json` names the release being prepared, for example
`{"milestone":"0.1.1"}`. It is the only place that version is written for this
purpose. When a pull request opens, the **Release milestone** workflow
(`.github/workflows/release-milestone.yml`, running
`scripts/ci/assign_release_milestone.py`) puts it in the open GitHub milestone
with that exact title. Milestone titles are bare versions (`0.1.1`); tags keep
the `v` (`v0.1.1`).

Rules:

- The workflow runs from `main` on `pull_request_target` and never checks out
  the pull request's code. It covers drafts, every base branch and forks.
- It never creates a milestone. A target that is missing, closed, held by two
  open milestones or unreadable fails the run. Create the milestone first.
- A pull request that already has a milestone keeps it.
- It acts only when a pull request opens. Pull requests opened earlier are not
  moved: one still open when its release ships is moved by hand.
- Editing the target file or the workflow starts no CI job.

## How to Create a Release

0. Identify the version being prepared and the next open routing milestone.
   For the `0.1.2` candidate, keep the existing `0.2.0` routing milestone.
   The routing milestone does not determine the release tag.

1. If the workspace already matches the intended tag, leave all version and
   dependency files unchanged. For the unsuffixed `v0.1.2` cut, the workspace,
   distribution default and both editor packages are already `0.1.2`.
   For a new workspace version, update:
   - Root `Cargo.toml` (`[workspace.package].version`; the CLI inherits it)
   - `Cargo.lock` (workspace packages only; do not upgrade dependencies)
   - `scripts/dist.sh` (default archive version)
   - `editors/vscode-nera/package.json`
   - `editors/jetbrains-nera/build.gradle.kts`

   Update `.github/release-target.json` only if routing needs to change; for
   this cut it remains `0.2.0`.

2. Commit the release notes, known limits and installation guidance, together
   with any required version or routing changes. Before tagging, validate the
   exact intended commit with locked Rust and Erlang suites, strict lint and
   OTP formatter checks, relevant
   integrations, native archive smoke with installed and embedded runtimes,
   and a version-matched package install in each IDE. Observe a live diagnostic
   from the candidate compiler in each editor; standalone LSP is not enough.
   On Windows x64, run the locked Rust workspace with MSVC and the full native
   Erlang suite using the compiler unpacked from the ZIP. Record the expected
   skips, linker setup, package versions and archive digests. Cross-builds do
   not prove native execution on macOS Intel or Linux arm64.

   The generic Erlang suite skips the standalone TCP peer-reset and active
   backend-policy fixtures. For the TCP changes in 0.1.2, run
   `scripts/test-tcp-peer-reset.py` with the candidate compiler on native Mio
   and Winsock hosts. Build and run `tcp_active_backend_policy.erl` separately
   with the matching `mio` or `winsock` entry point. Check the completion markers
   and selected backend as described in the [TCP test guide](../tests/README.md#tcp-receive-timeout-regression).

   To exercise packaging, push the exact candidate commit to a temporary
   `tmp/check-release-*` branch. The branch build uses the workspace version
   with an `-experimental` filename suffix and skips the publication job; a
   bare release tag uses unsuffixed names. The rehearsal also runs the Windows
   Erlang suite from the unpacked compiler. Source checks and installed IDE
   smoke are still required. Do not tag to test packaging.
   ```bash
   git add -A
   git commit -m "chore(release): prepare Nera 0.1.2 candidate"
   ```

3. Stop after candidate validation until publication is separately approved.
   Use the approved tag and the exact validated commit, not the next routing
   milestone or a moving branch. If the intended release commit changes, rerun
   validation at that commit before tagging.
   ```bash
   git tag "$approved_tag" "$validated_commit"
   git push origin "refs/tags/$approved_tag"
   ```

4. The release workflow runs automatically. Monitor progress at **Actions > Release** on GitHub.

5. For the unsuffixed `v0.1.2` cut, confirm GitHub shows a full release, not a
   prerelease. Verify that the seven attached downloads have the unsuffixed
   names in the [installation guide](USAGE.md#release-archives), the archived
   compilers and both editor packages report version `0.1.2`, and the Release
   run used the approved commit. Compute and record SHA-256 digests of the
   actual downloaded tag-built files. Rehearsal digests identify different
   files and are not published checksums.

6. If the shipped version has its own milestone, close it on GitHub and move
   any pull request still open in it to the next routing milestone. Do not
   close the `0.2.0` routing milestone for the `0.1.2` release.

## Release Artifacts

| Artifact | Description |
|----------|-------------|
| `nera-<ver>-aarch64-apple-darwin.tar.gz` | macOS Apple Silicon binary |
| `nera-<ver>-x86_64-apple-darwin.tar.gz` | macOS Intel binary |
| `nera-<ver>-x86_64-unknown-linux-gnu.tar.gz` | Linux x86_64 binary |
| `nera-<ver>-aarch64-unknown-linux-gnu.tar.gz` | Linux ARM64 binary |
| `nera-<ver>-x86_64-pc-windows-msvc.zip` | Unsigned experimental Windows x64 MSVC distribution |
| `vscode-nera-<ver>.vsix` | VSCode extension |
| `jetbrains-nera-<ver>.zip` | JetBrains plugin (RustRover, IntelliJ, etc.) |

## Workflow Structure

The workflow resolves the package version from the Cargo workspace on a trial
branch or checks the tag against it on a tag build.

### `build` (matrix, four targets)

Builds nera binaries using `scripts/dist.sh`. Each target produces a tarball containing:
- `bin/nera` — the compiler binary
- `lib/nera/erlang/stdlib/` — standard library sources
- `lib/libnera_runtime.a` — runtime library

The runtime is built before the compiler so it is also embedded in the binary.
External lookup takes precedence; the embedded copy is the fallback. Both the
compiler and runtime in a target-labelled archive are built for that target.
Cross-compilation requires the corresponding Rust target and system linker.
Native macOS/Linux release jobs compile and run an unpacked archive, then remove
its external library and repeat to check embedding. Cross-target execution still
needs equivalent verification.

#### Reproducible builds

`scripts/dist.sh` sets `SOURCE_DATE_EPOCH` to the commit time, so the build date
shown by `nera version` is the commit's UTC day. Two builds of one commit in
different folders yield identical `bin/nera` and `lib/libnera_runtime.a`;
`scripts/test-reproducible-build.py` checks it. The `.tar.gz` and `.zip`
archives still carry file timestamps and are not byte-identical, so compare the
two files inside. Builds on different machines also need the same toolchain and
system linker. Only macOS arm64 is verified; Linux x86_64 and Windows are not.

### `build-windows` (native x64 MSVC)

Uses the Visual Studio x64 toolchain and `scripts/dist.sh` to package
`bin/nera.exe`, `lib/nera_runtime.lib` and `lib/nera/erlang/stdlib/`. Before
upload, `scripts/test-dist.py` unpacks the ZIP into a clean path with spaces,
checks `nera --version`, then compiles, links and runs in installed and
embedded runtime modes outside the checkout. See the [Windows build and ZIP
smoke instructions](WINDOWS_CROSS_COMPILE.md).

### `plugin-vscode`

Builds the VSCode extension via `npm install`, `npm run compile`, and `vsce package`.

### `plugin-jetbrains`

Builds the JetBrains plugin with Gradle. In CI, the build uses a downloaded IntelliJ IDEA instead of a local RustRover installation (controlled by the `CI` environment variable in `build.gradle.kts`).

### `release`

Runs only on a `v*` tag push and only after all package jobs pass. It downloads
their artifacts and creates the GitHub Release, as a prerelease when the tag
contains a hyphen.

## Prereleases

The workflow marks a GitHub Release as a **prerelease** when the tag has a
suffix after the version number, that is, when it contains a hyphen:
`v0.2.0-experimental`, `v0.2.0-rc1`. A tag such as `v0.2.0` publishes a full
release. The tag name is also the version in archive names, so
`v0.2.0-experimental` produces `nera-0.2.0-experimental-<target>.tar.gz`.

A tag is **not a dry run**: a matching tag publishes when packaging passes.
Meet the gates in
[PROJECT_STATUS.md](PROJECT_STATUS.md) and follow the approved tag and exact
commit procedure above for prereleases too. Deleting a release later does not
make the action a non-publishing test.

## Local Distribution Build

To build a distribution tarball locally without the workflow:

```bash
# Build for current platform
./scripts/dist.sh --version 0.2.0

# Cross-compile for a different target
./scripts/dist.sh --version 0.2.0 --target aarch64-unknown-linux-gnu
```

Output is placed in the `dist/` directory. For a local Windows x86-64 MSVC ZIP,
see the [Windows build and archive smoke check](WINDOWS_CROSS_COMPILE.md#build-and-smoke-test-a-local-windows-zip-without-7-zip).
