# Windows x86-64: native smoke and cross-compilation limits

Windows support is experimental. Nera 0.1.2 adds an unsigned native MSVC
[ZIP candidate](USAGE.md#release-archives). Both the ZIP and source builds
need an x64 Visual Studio linker and Windows SDK to build programs. The native
Windows CI job runs Clippy and the full locked Rust workspace suite, including
runtime doctests. It then builds Nera and its static runtime and checks hello
output, process messaging, `receive ... after`, file I/O, a local path
dependency, a loopback TCP echo, the [TCP regression fixtures](../scripts/windows-tcp-fixtures.txt),
and two monitored stacktrace regressions. The TCP fixtures check listener
close, killed acceptors, passive close, active line framing and mode changes,
and recovery of bytes retained by a timed-out receive. The smoke tests are not
the full native Erlang suite or a performance gate.

## Build and smoke-test on Windows

Install Visual Studio Build Tools with C++ x64 tools and a Windows SDK, Rust
via `rustup`, and Python 3. Use an x64 Developer PowerShell for Visual Studio so
`link.exe` and its SDK library paths are available. From the checkout:

```powershell
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked --no-fail-fast
cargo build --release --locked -p nera-runtime
cargo build --release --locked -p nera
python scripts/test-windows-smoke.py target/release/nera.exe
./target/release/nera.exe test -j 1 --timeout 30 raise_stacktrace_arguments tail_apply_badarg_stacktrace
```

Nera uses `link.exe` for MSVC targets, or a compatible linker named with
`--linker`. For native builds, request an explicit `.exe` output path.

Run the four native file-writing fixtures separately from the smoke script:

```powershell
& .\target\release\nera.exe test binary_refc_advanced file_io file_iodata_domain io_concurrent
```

The test runner gives each fixture its own directory under the Windows temp
location and removes it after the run. No drive-root `\tmp` is required. This
check does not qualify the full native suite.

### Local path dependencies

`nera deps get` uses directory junctions under `.nera/deps` on NTFS when the
project cache and the library are both on local Windows drives. Junctions refer
to the original directory, so edits in the library are visible on the next
build. Neither Developer Mode nor administrator rights are required. If either
endpoint is a network path, including a mapped network drive, Nera keeps using
directory symlinks subject to Windows symlink policy.

To smoke-test just this behavior from an x64 Developer PowerShell, without
running it as administrator:

```powershell
python scripts/test-windows-smoke.py target/release/nera.exe --path-dependency-only
```

The fixture resolves a relative path containing spaces, then builds and runs
an application that calls the dependency.

## Build and smoke-test a local Windows ZIP without 7-Zip

From the checkout in an x64 Developer PowerShell, use Git for Windows' Bash.
The commands below assume Git's default install location. Put the x64 MSVC
linker first inside Bash: Git Bash also ships a `link.exe` that is not the
Visual Studio linker. The `7z` check makes this exercise PowerShell's
`Compress-Archive` path even on a machine that has 7-Zip installed elsewhere.

```powershell
$env:NERA_MSVC_BIN = Split-Path -Parent (Get-Command link.exe -CommandType Application).Source
& "$env:ProgramFiles\Git\bin\bash.exe" --noprofile --norc
```

In that Bash shell, run:

```bash
export PATH="$(cygpath -u "$NERA_MSVC_BIN"):$PATH:/usr/bin"
command -v link.exe   # should resolve to the Visual Studio x64 linker
command -v powershell && ! command -v 7z &&
    bash scripts/dist.sh --version 0.1.2 --target x86_64-pc-windows-msvc &&
    python scripts/test-dist.py dist/nera-0.1.2-x86_64-pc-windows-msvc.zip --expect-version 0.1.2
```

The archive contains one distribution directory. The smoke check extracts it,
compiles and runs a small native program with the shipped `nera_runtime.lib`,
then removes that copy and repeats with the embedded runtime. Add
`--suite-root .` to run the full native Erlang suite from the unpacked compiler
against the checkout fixtures. A local ZIP does not publish an archive or
qualify a release by itself; see the [release gates](RELEASE.md#how-to-create-a-release).

## Emit Windows objects from macOS or Linux

The cross smoke checks the Windows x86-64 COFF object format. It does not
require the Windows SDK, an MSVC runtime archive, or a Windows host:

```sh
bash scripts/test-cross.sh target/release/nera x86_64-pc-windows-msvc
```

Cross-linking Windows executables from macOS or Linux and the MinGW toolchain
are not validated. The MSVC build uses the system allocator. Windows TCP
accepts and passive reads occupy workers in a bounded blocking I/O pool.
Active sockets use a socket reader thread instead of Nera's Unix `mio`
reactor. The functional assertions in `tcp_reactor` and `tcp_reactor_stress`
also run on Windows; their names do not imply Windows reactor coverage or
scalability. In particular, do not rely on arbitrarily many simultaneous
blocking calls making progress while all pool workers are occupied.

The standalone `tcp_recv_fin` check is run separately for Unix `mio` builds,
not by the Windows smoke gate. Reactor scalability and timer parity, comprehensive Windows path coverage,
crash unwind data, ZIP packaging, and the full native suite are outside
the smoke gate.
