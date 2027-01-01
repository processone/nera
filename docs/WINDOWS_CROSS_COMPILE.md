# Windows x86-64: native smoke and cross-compilation limits

Windows support is experimental. Nera 0.1.2 adds an unsigned native MSVC
[ZIP candidate](USAGE.md#release-archives). Both the ZIP and source builds
need an x64 Visual Studio linker and Windows SDK to build programs. The native
Windows CI job runs Clippy and the full locked Rust workspace suite, including
runtime doctests. It then builds Nera and its static runtime and checks hello
output, process messaging, `receive ... after`, file I/O, a local path
dependency, a loopback TCP echo, the [TCP regression fixtures](../scripts/windows-tcp-fixtures.txt),
and two monitored stacktrace regressions. The TCP fixtures check listener
close, killed acceptors, passive close, `exit_on_close`, active line framing
and mode changes, and recovery of bytes retained by a timed-out receive. The loopback fixtures
bind to `127.0.0.1`; they do not need an inbound firewall rule. Do not grant
firewall access to run them. The smoke tests are not the full native Erlang
suite or a performance gate.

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
The commands below assume Git's default install location. Give Cargo the full
path to the x64 MSVC linker because Git Bash can prepend its own `link.exe` to
the native search path. The `7z` check makes the build exercise PowerShell's
`Compress-Archive` fallback. Run archive smoke back in Developer PowerShell
so the unpacked compiler finds the Visual Studio linker on `PATH`.

```powershell
$env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER = Join-Path $env:VCToolsInstallDir 'bin\Hostx64\x64\link.exe'
$bash = "$env:ProgramFiles\Git\bin\bash.exe"
& $bash --noprofile --norc -c 'command -v powershell && ! command -v 7z'
if ($LASTEXITCODE -ne 0) { throw 'The fallback check needs PowerShell and no 7z on the Bash PATH' }
& $bash --noprofile --norc scripts/dist.sh --version 0.1.2 --target x86_64-pc-windows-msvc
if ($LASTEXITCODE -ne 0) { throw 'The archive build failed' }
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
are not validated. The MSVC build uses the system allocator. A Windows TCP
accept that has to wait parks on the same `mio` reactor as on Unix, which polls
the listener through a completion port and holds no worker. A passive read,
send or connect that has to wait parks on the one readiness thread `gen_udp`
also uses (`WSAPoll`) and holds no worker;
`tcp_idle_passive` keeps 1,000 idle passive connections open and still serves
new clients, and `tcp_parked_send_connect` serves them while sixteen sends
wait for peers that do not read and eight connects wait for an answer. The
thread scans every waiting socket on each turn. A connect to a name first
looks the name up on a worker of a blocking I/O pool of at most four. Before
Windows 10 version 2004, `WSAPoll` does not report a connect that failed, so
the thread looks at waiting connects at least every 250 ms and answers such a
refusal up to that much late. Active sockets are read on that thread too,
with no thread of their own, instead of Nera's Unix `mio` reactor. The
functional assertions in `tcp_reactor` and `tcp_reactor_stress` also run on
Windows; their names do not imply Windows reactor coverage or scalability.

Nera's timer thread fires `receive ... after`, `erlang:send_after/3` and
`erlang:start_timer/3`. On Windows 10 1803 and later it waits for the next
deadline on a high-resolution waitable timer, so a timer fires within a few
milliseconds of its time instead of on the next clock tick, which Windows
gives a process every 15.625 ms by default. Earlier Windows versions keep the
tick. Nera does not raise the process's timer resolution: the timer thread's
waits with no deadline pending and idle scheduler workers' short parks still
end on the default tick. Measure timer lateness natively with
`scripts/test-native-timer.py` (see [CONTRIBUTING.md](../CONTRIBUTING.md));
the smoke gate does not run it.

The standalone `tcp_recv_fin` check is run separately for Unix `mio` builds,
not by the Windows smoke gate. Reactor scalability, timer lateness, comprehensive Windows path coverage,
crash unwind data, ZIP packaging, and the full native suite are outside
the smoke gate.
