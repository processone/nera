# Windows x86-64: native smoke and cross-compilation limits

Windows support is experimental and limited to small programs built from
source with MSVC. There is no qualified Windows release archive. The native
Windows CI job builds Nera and its static runtime, then checks hello output,
process messaging, `receive ... after`, file I/O, a loopback TCP echo and local
close of a waiting passive `{packet, line}` reader. This is not a full runtime
or performance gate.

## Build and smoke-test on Windows

Install Visual Studio Build Tools with C++ x64 tools and a Windows SDK, Rust
via `rustup`, and Python 3. Use an x64 Developer PowerShell for Visual Studio so
`link.exe` and its SDK library paths are available. From the checkout:

```powershell
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo build --release --locked -p nera-runtime
cargo build --release --locked -p nera
python scripts/test-windows-smoke.py target/release/nera.exe
```

Nera uses `link.exe` for MSVC targets, or a compatible linker named with
`--linker`. For native builds, request an explicit `.exe` output path.

## Emit Windows objects from macOS or Linux

The cross smoke checks the Windows x86-64 COFF object format. It does not
require the Windows SDK, an MSVC runtime archive, or a Windows host:

```sh
bash scripts/test-cross.sh target/release/nera x86_64-pc-windows-msvc
```

Cross-linking Windows executables from macOS or Linux and the MinGW toolchain
are not validated. The Windows runtime uses blocking socket I/O instead of
Nera's Unix `mio` reactor, and the MSVC build uses the system allocator.
Reactor and timer parity, Windows path behavior, crash unwind data, packaging,
and the full native suite are outside this first stage.
