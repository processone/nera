# Contributing to nera

Thank you for your interest in contributing to nera! This document provides
guidelines for contributing to the project.

## Getting Started

### Prerequisites

- **Rust 1.100.0**, selected by `rust-toolchain.toml` and pinned in CI.
  Keep the root `Cargo.lock` under version control; update dependencies separately
  from toolchain changes and rerun the [baseline](docs/PROJECT_STATUS.md).
- **A native linker** — `cc` on PATH (Xcode CLI Tools on macOS, `gcc`/`clang`
  on Linux), or `link.exe` and the Windows SDK in an x64 Visual Studio developer
  shell for the [Windows MSVC source build](docs/WINDOWS_CROSS_COMPILE.md).
- **Git** — for cloning and version control

### Building

```bash
git clone https://github.com/processone/nera.git
cd nera
cargo build --release --locked
```

Working copy and target paths may contain spaces; no `CARGO_TARGET_DIR`
workaround is required. On non-MSVC targets, the allocator dependencies are
pinned together to TiKV's jemalloc 5.4.0 update, commit
`9d6e381a16267eb2ec63e96dc4f33d843f92eb62`. The published 0.6/0.7 crates still
bundle older jemalloc versions whose configure step rejects these paths.
The Git pin includes jemalloc's upstream whitespace fix
[`bb0a6aca`](https://github.com/jemalloc/jemalloc/commit/bb0a6aca10ce15b192b7b4453c2096249748c363);
Cargo fetches the source and its pinned submodule into its normal cache.
Do not edit that cache or substitute a system allocator to work around builds.

When changing build dependencies or paths, run the fresh-build regression:

```bash
python3 scripts/test-build-path.py
# Optional: --temp-parent /external/scratch to choose disposable storage.
```

It copies tracked working files into a fresh directory containing spaces,
runs `cargo build --release --locked` with the normal target directory, and
compiles/runs a native Erlang program. It removes the disposable copy afterward.
This slow integration check is not part of the Rust unit suite.

#### Allocator startup profile

Non-Windows builds use jemalloc 5.4 with `tcache_max:4096,narenas:2,calloc_madvise_threshold:65536`.
macOS additionally sets `retain:false` for its measured memory profile.
Elsewhere Nera leaves `retain` at jemalloc's platform default. On 64-bit Linux,
that default is enabled: the [jemalloc 5.4 manual](https://github.com/jemalloc/jemalloc/blob/7a34f18502e7b222724097cdcd499b437d189acc/doc/jemalloc.xml.in#L1032-L1058)
explains that discarding mappings can cause semi-permanent holes in the virtual
memory map and related performance problems. Do not apply the macOS retain
setting to Linux defaults.

Nera exports `_rjem_malloc_conf` with the C pointer ABI expected by the prefixed
allocator; native linking retains it on macOS and Linux. The former unprefixed
`malloc_conf` was not read. The strong Nera override is non-Windows only:
Windows jemalloc owns a non-weak configuration symbol. Dirty/muzzy decay stays
at jemalloc's defaults (10000/0 ms). Once the scheduler starts, Nera enables
jemalloc's background workers dynamically where supported. If unavailable,
including on this Mach-O build, the timer thread advances decay for all arenas
about once a second while dirty or muzzy pages exist. Failed statistics reads
also trigger decay. Windows MSVC uses the system allocator and does neither.
Background workers and decay can add CPU use and page faults on later reuse;
reduced idle RSS and the performance cost depend on the workload.

The profile was measured on macOS arm64: it reduces allocator memory at the
end of the nine project benchmark workloads, but peak RSS and throughput
remain workload-dependent. Two automatic arenas may increase contention;
`retain:false` can trade mapping/fork behavior for less reserved virtual memory.
This is not a universal performance guarantee or the fixed 5.3 cache policy.

Override the defaults before starting a generated program (or Nera itself):

```bash
_RJEM_MALLOC_CONF='retain:true,tcache_max:8192,narenas:3' ./my_program
```

`MALLOC_CONF` without the `_RJEM_` prefix does not configure this allocator.
To reject invalid settings instead of only printing warnings, append
`abort_conf:true`. To inspect effective startup options, append
`stats_print:true,stats_print_opts:J` and read the process's JSON `opt` section.
Some legacy 5.3 cache-slot/divisor settings are silently ignored in 5.4; use
supported `tcache_max` / `tcache_ncached_max` settings instead.

After changing the allocator, its configuration or native linking, build the
runtime before the compiler so the embedded library is current, then run:

```bash
cargo build --release --locked -p nera-runtime
cargo build --release --locked -p nera
python3 scripts/test-allocator-config.py
```

The regression compiles a native Nera program and reads its actual allocator
options, checks the defaults and `_RJEM_MALLOC_CONF` override, and enables
`abort_conf:true` to catch rejected options. It expects retain=false on macOS
and jemalloc's enabled retain default on 64-bit Linux. The compiled profile
test skips Windows; MSVC uses the system allocator, while Windows GNU keeps
jemalloc's own configuration symbol and defaults.
Complete Linux x86_64 and aarch64-linux-gnu compiler/distribution builds and
execution remain unverified; cross-building runtime libraries does not prove
native startup or end-to-end behavior.

### Running Tests

```bash
# Workspace tests (continue after a failed target for a complete result)
cargo test --workspace --locked --no-fail-fast

# End-to-end tests
cargo build --release --locked
./target/release/nera test
```

The [current baseline](docs/PROJECT_STATUS.md) records known failures; do not
infer a green workspace from passing one crate. Preserve explicit expected
output/completion checks when adding runtime regressions.

When changing native test storage, also run the Unix linker-boundary regression:

```bash
python3 scripts/test-test-storage.py
```

It runs the real compiler and native linker under `umask 000`, plants the former
PID-based paths, checks owner-only fresh executable directories and cleanup,
and exercises private-home fallback and refusal of replaceable ancestors.
The EUnit storage cases use a local framework stand-in, not external OTP sources.
The fixtures use only disposable directories and an isolated `HOME`; native
multi-account access checks and Windows ACL validation remain separate coverage.

When changing embedded runtime extraction, also run the standalone cache
regression with two compilers built with different native runtime archives.
Build each runtime before its compiler and retain both matching artifacts:

```bash
python3 scripts/test-embedded-runtime.py \
  --compiler-a /path/to/nera-a --runtime-a /path/to/runtime-a.a \
  --compiler-b /path/to/nera-b --runtime-b /path/to/runtime-b.a
```

The regression copies the compilers away from adjacent runtime libraries,
compiles and runs outside the checkout, and compares the linked archive with
its compiler's original runtime. Both extraction orders, cache reuse and
concurrent cold extractions share one disposable temporary folder. On Unix,
archives live inside an owner-only per-user directory, not directly in the
shared temporary folder. For the same-day collision regression, build both
compilers with the same version and build date.

Also run the Unix shared-temp trust regression with those real artifacts:

```bash
python3 scripts/test-runtime-cache-security.py \
  --compiler /path/to/nera-a --runtime /path/to/runtime-a.a \
  --other-runtime /path/to/runtime-b.a
```

It plants a different native archive, unreadable files, directories and symlinks
at the old public archive name and the per-user cache name. Each standalone
build must still link its own runtime. It observes the archive's digest and
private permissions at the actual linker boundary and checks that disposable
fallback directories disappear after linking. With an unsafe non-sticky temp
root, it verifies private home-cache fallback and reuse, refusal to use a planted
temp archive, and disposable home extraction when the home cache is obstructed.
It also places a private home below group/world-writable non-sticky ancestors:
those paths must be refused before archive linkage, while protected or sticky
ancestry keeps working. The script supplies its own isolated `HOME`; it never
uses the account's cache.
These fixtures run as the current account; the Rust tests separately check
rejection of a mismatched owner ID. Also run the standalone and distribution
regressions under `umask 002`, since their fake temporary roots must not inherit
group-write permissions.
Native multi-account Linux testing remains separate coverage, not implied by
this single-account regression. Unix extraction also requires protected temporary
folder ancestry: system/current-user ownership, and sticky permissions wherever
other accounts can write. Normal shared `/tmp` is supported; an unsafe custom
`TMPDIR` is not used for extraction. Instead, Nera uses `$HOME/.nera-runtime`,
created with mode 0700 and checked for effective-user ownership. The configured
account home must be absolute, owned by that user and not group/other-writable.
Its ancestors must also protect entries from rename: no group/other writes
without a sticky bit, and ownership by the user or system root. In a Linux user
namespace, an ancestor reported as the kernel's overflow UID is also allowed.
Linux reports every unmapped host account with that UID, not only system root,
so the UID cannot distinguish those owners. This allowance never bypasses
write/sticky checks and is not used for the home, cache directory or archive
ownership. If no protected location is available,
extraction reports both locations and fails closed.
Obstructed home caches use a disposable private directory under that same home,
not the original unsafe temporary root. Windows retains its account-temp cache
location; symlink cache entries are treated as obstructions on every platform.
Also run `scripts/test-dist.py` on a native distribution to cover both installed
and embedded lookup.

#### Reproducible release builds

`scripts/dist.sh` produces byte-identical `bin/nera` and `lib/libnera_runtime.a`
for one commit in any build folder, including one with spaces (macOS arm64
verified; Linux x86_64 is expected to match but is not yet verified, and the
Windows MSVC build applies only the date and path remaps). The script exports
`SOURCE_DATE_EPOCH` (default: the commit time), remaps the target folder and
Cargo home through `CARGO_ENCODED_RUSTFLAGS`, appends `-g0` to `CFLAGS` on
non-MSVC targets, and on macOS links the compiler with `cargo rustc` and
`-Wl,-oso_prefix`. Keep the linker argument out of rustflags: any non-remap
rustflag changes every unit hash, which cranelift's remapped paths contain. Do
not use Cargo `trim-paths` (unstable), `-ffile-prefix-map` in `CFLAGS` (the cc
crate splits paths with spaces) or `-no_uuid`. A plain `cargo build` stays
folder-dependent. After changing `dist.sh`, `build.rs` or native build flags, run
`python3 scripts/test-reproducible-build.py`, then
`scripts/test-allocator-config.py` and `scripts/test-dist.py`.

The home fallback at `$HOME/.nera-runtime` retains one uncompressed archive,
normally about 30 MB per compiler build. Builds with identical embedded runtimes
share that archive. Nera does not prune these files. When no Nera build is
running, users can delete individual archives or the entire directory by hand;
the next fallback build recreates the archive it needs. No cleanup is required
before an ordinary build.

When adding or revalidating an external project integration, or changing a
known compatibility blocker, update [COMPATIBILITY.md](COMPATIBILITY.md) with
the observed result, pinned versions, platform, reproduction commands and
evidence. Follow its status definitions; a test harness alone does not prove
compatibility.

## Continuous integration

`.github/workflows/ci.yml` runs on pull requests, on every push to `main` and
on a manual start. It is split into small jobs that run only when the files a
pull request changes need them:

1. **Change map** lists the changed files (`git diff --name-only HEAD^1 HEAD`
   on the pull request's merge commit) and runs `scripts/ci/changes.py`, which
   holds the rules mapping files to jobs. `scripts/ci/test_changes.py` tests
   them against real changed-file lists.
2. **Build compiler** builds `target/release/nera` and the runtime once per
   system and shares them with the test jobs as one artifact. It runs only on
   the systems whose compiler a started job fetches.
3. **Rust checks** (clippy, `cargo test`), **End-to-end** (three parts per
   system, `nera test --shard K/3`, each with `-j 1`; the change map can start
   single parts), **Cowlib**, **Thoas**,
   **Poolboy**, **Integration (macOS)** and **Cross-compile**
   use that compiler. Cross-compile also inspects Windows COFF objects on macOS.
   **Windows native smoke** runs Clippy and the full locked Rust workspace suite
   on MSVC, then builds and smoke-tests its own compiler and runtime; see the
   [Windows instructions](docs/WINDOWS_CROSS_COMPILE.md) to reproduce it.
   **Formatter checks against OTP's parser** runs with
   Rust checks: it installs Erlang/OTP and reruns the `nera-fmt` tests with
   `NERA_FMT_REQUIRE_OTP=1`, so the OTP parser comparison cannot silently skip. **VS Code plugin**, **JetBrains plugin** and the
   **Packaging trial** (Linux x86_64, publishes nothing) build on their own.
   **OTP coverage tool** is a quick job with OTP and Python. It runs
   `scripts/test-otp-coverage.py` when the change map selects `coverage`: the
   files `scripts/otp_coverage.py`, `scripts/otp-coverage/`, `scripts/otp-coverage-*.txt`
   and `scripts/test-otp-coverage*.py`. A change to those files runs only this job.
   The job also builds the debug `nera` CLI (`cargo build --locked -p nera`, no
   release build) and runs `scripts/test-otp-coverage-d.py` against it, the check
   that every listed OTP function resolves.
4. **CI result** always runs last and fails if any started job failed. Jobs the
   change map skips count as passed.

A task branch (`inf/**`) runs a separate light check, `.github/workflows/branch-check.yml`,
on each push to it. It computes the change map against `main` once. The Linux
x86_64 Rust checks (clippy and `cargo test --locked`), Windows Rust suite and
native smoke, and quick OTP coverage checks can run independently after the map
when selected. The Linux branch check still reports a result when no Rust checks
are selected or the map fails. The end-to-end, cross-compile, Cowlib, Thoas,
Poolboy, macOS and packaging jobs still run on the batch pull request.

Documentation, examples and benchmarks start no job beyond the change map and
CI result, except that every tracked `.erl` file selects Windows because the
Rust suite formats those files. A rule can name single end-to-end parts where
only those run a file: the SSL drivers, their `tests/ssl_e2e/` fixtures and
the logger driver start Linux part 1 and the Linux build, and the native test
storage, application spec and stacktrace order drivers start part 1 on each
system. The build and end-to-end jobs take their matrices, runners included,
from the change map. A file that no rule names, and any change to
`ci.yml`, the change map or its tests, starts every job; so does every push to
`main` and every manual start. The release target file and the **Release milestone** workflow
are the exception: they start nothing. When you add a new kind of file or job, add its rule to
`scripts/ci/changes.py` and a case to its test.

The `nera-fmt` property tests (`crates/nera-fmt/tests/`) check that `nera fmt`
keeps what code means: the output parses, the parsed tree is unchanged, and a
second format changes nothing. They sweep every tracked `.erl` file, format
generated expressions (against Nera's parser and, when `escript` is installed,
OTP's `erl_parse`) and insert comments into the tracked files. The comment
injection sweep checks placement without comment-specific exceptions. Other
known formatter failures are listed in `tests/support/known.rs` with the open
task that fixes each; a fix removes its entry, and `known_failures.rs` fails
when an entry is stale. `NERA_FMT_STRICT=1` ignores the known failures and
`NERA_FMT_CASES=N` sets the generated case count.

Pull requests restore the Cargo caches saved by runs on `main` and save none.
A newer push to a pull request cancels its older run.

The JetBrains CI job restores a dependency-only Gradle cache keyed by runner
OS and architecture, JDK major, and the Gradle wrapper and configuration files.
Only a successful JetBrains build on a push to `main` saves a missing cache.
Pull requests and manual runs can restore it but never save it. The snapshot
omits Gradle locks, housekeeping files, the IntelliJ installer, and project
and build state. Gradle still downloads the IDE from JetBrains and runs
`./gradlew buildPlugin` on hits and misses. A missing, incomplete, or evicted
cache can still encounter Maven Central rate limiting. Release does not use
this cache.

To reproduce the Rust and end-to-end checks locally with the pinned Rust
toolchain and dependency lock:

```bash
cargo build --release --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked --no-fail-fast
python3 scripts/test-allocator-config.py
./target/release/nera test -j 1 --timeout 30
python3 scripts/test-stacktrace-order.py
```

For runtime shutdown changes, build the runtime before the compiler (so native
linking and the embedded library both use the proposed runtime), then run:

```bash
cargo build --release --locked -p nera-runtime
cargo build --release --locked -p nera
python3 scripts/test-native-shutdown.py --out /path/to/shutdown-results.json
```

This opt-in performance regression runs five real native programs 30 times each
with the default scheduler count and with `NERA_SCHEDULERS=1`. It checks complete
stdout and normal exit, and measures last stdout to exit, excluding startup and
compilation. The packet demo's maps may list their keys in any order because
flat-map iteration depends on atom registration order; every key, value and line
must match.
Each median must be at most 5 ms; p95, maximum and individual samples are
recorded. This is not a maximum-latency guarantee or a wall-clock unit gate.
Run it without concurrent builds; investigate significant outliers rather than
attributing them to load without evidence. Linux/Windows require native execution;
cross-compilation alone does not validate their shutdown latency.

For receive-timer, message-timer (`send_after`, `start_timer`) or timer-thread
changes, build the runtime before the compiler the same way, then run:

```bash
python3 scripts/test-native-timer.py --out /path/to/timer-results.json
```

This opt-in performance regression runs four real native programs 30 times each
with the default scheduler count and with `NERA_SCHEDULERS=1`: `receive after 37`
in the main process, the same in a spawned process, five `receive after 10` in
a row, and a 37 ms `erlang:start_timer/3` message. Each reads
`erlang:monotonic_time(microsecond)` just before it starts waiting and again once
the timer has fired, and prints both readings. The lateness is their difference
minus the requested wait, so it does not depend on when the probe reads the
program's output. As a cross-check, the probe also records the delay between the
two lines' arrival on the pipe (the `pipe_` figures). A sample whose two lines
arrive in a single read has no pipe delay: it is counted in `same_read_samples`
instead of being recorded as a zero-length wait. On macOS every
case also runs at utility and background priority (through `taskpolicy`), where
the kernel otherwise postpones ordinary timed waits by up to 75 ms and 100 ms.
Each case's median in-program lateness must be at most 5 ms, and no sample may
resume more than 2 ms early; p95, maximum, the pipe figures and individual
samples are recorded. Like the
shutdown probe, it is not a maximum-latency guarantee: run it without concurrent
builds. On a busy Mac, background-priority threads can wait tens of milliseconds
for a processor, which shows in the tail. Linux/Windows run only the
normal-priority cases and require native execution.

Also run the relevant integration, cross-compilation and installed-archive
checks for the areas/platforms changed (see the preserved workflows,
[tests/README.md](tests/README.md), integration READMEs and
`scripts/test-cross.sh`). Record commands, results, known failures and missing
platform coverage. A macOS-only result does not establish Linux/Windows or
cross-target coverage. An absent or skipped check is not successful validation.
Do not waive an existing failing or pending check.

Require an independent review for a change of 300 or more lines of Rust source,
not counting tests or formatting, and a separate, explicit merge approval.
Protections and permissions are not changed by this pause. If required checks
are introduced and the pause prevents merging, stop for a specific decision;
do not remove requirements or bypass them.

For the manual reactivation and verification procedure once Nera is public,
see [Release Process](docs/RELEASE.md#resuming-workflows-after-going-public).

## How to Contribute

### Reporting Bugs

Open an issue on GitHub with:

- A clear description of the problem
- A minimal Erlang program that reproduces it (if applicable)
- Expected vs actual behavior
- nera version (`nera --version`) and OS/architecture

### Suggesting Features

Open an issue with the "enhancement" label. Describe the use case and how
you'd expect the feature to work. For language features, reference the
relevant section of the Erlang/OTP documentation.

### Submitting Pull Requests

Do not include AI or LLM co-author references, AI `Co-Authored-By` trailers, or generated-by attribution in commits or pull request descriptions (for example, “Generated with …” lines).

1. Fork the repository and create a branch from `main`
2. Make your changes
3. Run and record the local validation above, including any known failures or missing coverage
4. Add tests for new functionality
5. Open a pull request with a clear description of the changes. The
   **Release milestone** workflow puts it in the milestone named by
   `.github/release-target.json` within a minute; check that it did, and set
   the milestone by hand if not (see [docs/RELEASE.md](docs/RELEASE.md#release-target))

### What Makes a Good Pull Request

- **Focused**: one logical change per PR
- **Tested**: includes unit tests for new code, and an end-to-end test
  (in `tests/`) if adding a user-visible feature
- **Documented**: update `FEATURES.md` or `CHANGELOG.md` if the change
  affects user-facing behavior. Parallel changelog entries use a union merge
  so they combine in batches instead of conflicting.
- **Clean**: no unrelated formatting changes or refactors mixed in

## Code Organization

```
crates/
  nera-syntax/    Lexer, preprocessor, parser, AST
  nera-ir/        AST-to-IR lowering, pattern compilation
  nera-codegen/   Cranelift code generation, linker
  nera-runtime/   Runtime: terms, processes, scheduler, GC, BIFs
  nera/           CLI driver, dependency management
erlang/
  stdlib/         Standard library (compiled Erlang modules)
tests/            End-to-end test programs (.erl)
```

## Code Style

- Follow standard Rust conventions (`cargo fmt`, `cargo clippy`)
- Keep functions focused and reasonably sized
- Prefer clarity over cleverness
- Add comments only where the logic is not self-evident
- Match existing patterns in the codebase

## End-to-End Tests

Each test is a `.erl` file in `tests/` that exports `test/0` returning `ok`:

```erlang
-module(my_test).
-export([test/0]).

test() ->
    42 = 6 * 7,
    ok.
```

Run a specific test: `./target/release/nera test my_test`

## License

By contributing to nera, you agree that your contributions will be licensed
under the [Apache License 2.0](LICENSE).
