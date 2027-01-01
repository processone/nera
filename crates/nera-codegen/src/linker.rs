//! Links compiled object files with the runtime to produce executables.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Command;
use target_lexicon::{Environment, OperatingSystem, Triple};

const MSVC_RUNTIME: &str = "nera_runtime.lib";
const GNU_RUNTIME: &str = "libnera_runtime.a";

fn is_msvc(target: &Triple) -> bool {
    target.operating_system == OperatingSystem::Windows && target.environment == Environment::Msvc
}

#[derive(Debug, thiserror::Error)]
pub enum LinkerError {
    #[error("linking failed with status: {0}")]
    LinkFailed(std::process::ExitStatus),

    #[error("linker not found: {0}")]
    LinkerNotFound(String),

    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
}

pub struct Linker {
    /// Object files to link
    pub object_files: Vec<PathBuf>,
    /// Path to the runtime static library (libnera_runtime.a)
    pub runtime_lib: Option<PathBuf>,
    /// Output binary path
    pub output: PathBuf,
    /// Target triple (determines platform-specific linker flags)
    pub target: Triple,
    /// Override the linker command (MSVC: link.exe; otherwise $CC or cc)
    pub linker_cmd: Option<String>,
}

impl Linker {
    pub fn new(output: PathBuf, target: Triple) -> Self {
        Self {
            object_files: Vec::new(),
            runtime_lib: None,
            output,
            target,
            linker_cmd: None,
        }
    }

    pub fn add_object(&mut self, path: PathBuf) {
        self.object_files.push(path);
    }

    pub fn set_runtime_lib(&mut self, path: PathBuf) {
        self.runtime_lib = Some(path);
    }

    pub fn set_linker_cmd(&mut self, cmd: String) {
        self.linker_cmd = Some(cmd);
    }

    fn resolve_linker(&self, cc: Option<String>) -> String {
        if let Some(ref cmd) = self.linker_cmd {
            return cmd.clone();
        }
        if is_msvc(&self.target) {
            // CC is a C compiler driver, not an MSVC-style linker.
            return "link.exe".to_string();
        }
        cc.unwrap_or_else(|| "cc".to_string())
    }

    /// Build the linker command without running it.
    fn build_command(&self, cc: Option<String>) -> Command {
        let mut cmd = Command::new(self.resolve_linker(cc));

        if is_msvc(&self.target) {
            let mut out = OsString::from("/OUT:");
            out.push(&self.output);
            cmd.arg("/NOLOGO").arg("/SUBSYSTEM:CONSOLE").arg(out);
        } else {
            cmd.arg("-o").arg(&self.output);
        }

        // Add object files
        for obj in &self.object_files {
            cmd.arg(obj);
        }

        // Link with runtime library by passing the full path directly.
        // We must NOT use `-L<dir> -lnera_runtime` because the extracted
        // runtime file has a content-keyed name (libnera_runtime-<sha256>.a)
        // that doesn't match the `-l` search pattern (libnera_runtime.a).
        if let Some(ref runtime_lib) = self.runtime_lib {
            let canonical = runtime_lib
                .canonicalize()
                .unwrap_or_else(|_| runtime_lib.clone());
            eprintln!("Linking with runtime: {}", canonical.display());
            cmd.arg(&canonical);
        }

        // Platform-specific libraries and dead code elimination
        // Based on target triple (not host), enabling cross-compilation.
        match self.target.operating_system {
            OperatingSystem::Linux => {
                cmd.arg("-lpthread");
                cmd.arg("-lm");
                cmd.arg("-ldl");
                cmd.arg("-Wl,--gc-sections");
                // Force the linker to keep jemalloc's compile-time config symbol.
                cmd.arg("-Wl,--undefined=_rjem_malloc_conf");
            }
            OperatingSystem::Darwin(_) | OperatingSystem::MacOSX { .. } => {
                cmd.arg("-lpthread");
                cmd.arg("-lm");
                cmd.arg("-Wl,-dead_strip");
                cmd.arg("-Wl,-no_warn_duplicate_libraries");
                // Force the linker to keep jemalloc's compile-time config symbol.
                // Mach-O adds an underscore to the C symbol _rjem_malloc_conf.
                cmd.arg("-Wl,-u,__rjem_malloc_conf");
            }
            OperatingSystem::Windows if is_msvc(&self.target) => {
                // Rust's native-static-libs for nera_runtime on the MSVC target.
                cmd.args([
                    "legacy_stdio_definitions.lib",
                    "bcrypt.lib",
                    "advapi32.lib",
                    "kernel32.lib",
                    "ntdll.lib",
                    "userenv.lib",
                    "ws2_32.lib",
                    "dbghelp.lib",
                    "synchronization.lib",
                    "/DEFAULTLIB:msvcrt",
                ]);
            }
            OperatingSystem::Windows => {
                cmd.arg("-lws2_32");
                cmd.arg("-lbcrypt");
                cmd.arg("-luserenv");
            }
            _ => {
                // Best-effort: link with common libraries
                cmd.arg("-lpthread");
                cmd.arg("-lm");
            }
        }

        cmd
    }

    /// Link all object files with the runtime to produce an executable.
    pub fn link(&self) -> Result<(), LinkerError> {
        let mut cmd = self.build_command(std::env::var("CC").ok());

        let output = cmd.output().map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                LinkerError::LinkerNotFound(cmd.get_program().to_string_lossy().into_owned())
            } else {
                error.into()
            }
        })?;

        if !output.status.success() {
            if !output.stdout.is_empty() {
                eprintln!("Linker stdout: {}", String::from_utf8_lossy(&output.stdout));
            }
            eprintln!("Linker stderr: {}", String::from_utf8_lossy(&output.stderr));
            return Err(LinkerError::LinkFailed(output.status));
        }

        Ok(())
    }

    /// Find the runtime library for the host platform.
    /// Uses a robust strategy:
    /// 1. Check relative to the running executable (handles `cargo run`)
    /// 2. Check relative to the current working directory
    ///
    /// Prefers release builds over debug builds.
    pub fn find_runtime_lib() -> Option<PathBuf> {
        let msvc = is_msvc(&Triple::host());
        let names: &[&str] = if msvc {
            &[MSVC_RUNTIME]
        } else {
            &[GNU_RUNTIME, MSVC_RUNTIME]
        };
        if let Ok(exe) = std::env::current_exe() {
            if let Some(exe_dir) = exe.parent() {
                for name in names {
                    let candidate = exe_dir.join(name);
                    if candidate.is_file() {
                        return Some(candidate);
                    }
                    // Installed layout: <prefix>/bin/nera → <prefix>/lib/<runtime>
                    let installed = exe_dir.join("../lib").join(name);
                    if installed.is_file() {
                        return Some(installed);
                    }
                }
            }
        }

        // Strategy 2: Look relative to the current working directory (workspace root).
        let name = if msvc { MSVC_RUNTIME } else { GNU_RUNTIME };
        [
            "target/release",
            "target/debug",
            "../nera-runtime/target/release",
        ]
        .into_iter()
        .map(|dir| PathBuf::from(dir).join(name))
        .find(|path| if msvc { path.is_file() } else { path.exists() })
    }

    /// Find the runtime library for a specific target triple.
    /// For cross-compilation, looks in `target/<triple>/release/`.
    /// For host compilation, falls back to `find_runtime_lib()`.
    pub fn find_runtime_lib_for_target(target: &Triple) -> Option<PathBuf> {
        if *target != Triple::host() {
            let target_str = target.to_string();

            // Check cargo target directory (workspace-relative)
            let candidates = [
                PathBuf::from(format!("target/{}/release/libnera_runtime.a", target_str)),
                PathBuf::from(format!("target/{}/debug/libnera_runtime.a", target_str)),
            ];
            for path in &candidates {
                if path.exists() {
                    return Some(path.clone());
                }
            }

            // Check relative to executable
            if let Ok(exe) = std::env::current_exe() {
                if let Some(exe_dir) = exe.parent() {
                    let candidate = exe_dir.join(format!(
                        "../../target/{}/release/libnera_runtime.a",
                        target_str
                    ));
                    if candidate.exists() {
                        return Some(candidate);
                    }
                }
            }

            return None;
        }

        // Host target: use existing search logic
        Self::find_runtime_lib()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use target_lexicon::Triple;

    fn host_linker() -> Linker {
        Linker::new(PathBuf::from("/tmp/test_output"), Triple::host())
    }

    // ---------------------------------------------------------------
    // Construction and configuration
    // ---------------------------------------------------------------

    #[test]
    fn new_linker_has_empty_objects() {
        let linker = host_linker();
        assert!(linker.object_files.is_empty());
        assert!(linker.runtime_lib.is_none());
        assert!(linker.linker_cmd.is_none());
        assert_eq!(linker.output, PathBuf::from("/tmp/test_output"));
    }

    #[test]
    fn add_object_files() {
        let mut linker = host_linker();
        linker.add_object(PathBuf::from("a.o"));
        linker.add_object(PathBuf::from("b.o"));
        assert_eq!(linker.object_files.len(), 2);
        assert_eq!(linker.object_files[0], PathBuf::from("a.o"));
        assert_eq!(linker.object_files[1], PathBuf::from("b.o"));
    }

    #[test]
    fn set_runtime_lib_path() {
        let mut linker = host_linker();
        linker.set_runtime_lib(PathBuf::from("/usr/lib/libnera_runtime.a"));
        assert_eq!(
            linker.runtime_lib,
            Some(PathBuf::from("/usr/lib/libnera_runtime.a"))
        );
    }

    #[test]
    fn set_linker_cmd_override() {
        let mut linker = host_linker();
        linker.set_linker_cmd("zig cc".to_string());
        assert_eq!(linker.linker_cmd, Some("zig cc".to_string()));
    }

    // ---------------------------------------------------------------
    // resolve_linker precedence
    // ---------------------------------------------------------------

    #[test]
    fn resolve_linker_explicit_override() {
        let mut linker = host_linker();
        linker.set_linker_cmd("custom-ld".to_string());
        assert_eq!(linker.resolve_linker(None), "custom-ld");
    }

    #[test]
    fn resolve_linker_default_fallback() {
        let linker = Linker::new(
            PathBuf::from("out"),
            "x86_64-unknown-linux-gnu".parse().unwrap(),
        );
        assert_eq!(linker.resolve_linker(None), "cc");
    }

    // Stage 1 links a native MSVC program even when CC names a C compiler driver.
    #[test]
    fn msvc_uses_the_native_linker_and_output_switch() {
        let linker = Linker::new(
            PathBuf::from("sample output.exe"),
            "x86_64-pc-windows-msvc".parse().unwrap(),
        );
        let command = linker.build_command(Some("cl.exe".to_string()));
        assert_eq!(command.get_program(), "link.exe");
        assert!(command
            .get_args()
            .any(|arg| arg == "/OUT:sample output.exe"));
    }

    // ---------------------------------------------------------------
    // Target triple preserved
    // ---------------------------------------------------------------

    // The native allocator-profile regression requires the strong prefixed
    // configuration symbol to survive archive extraction and dead stripping.
    #[test]
    fn linker_retains_prefixed_allocator_configuration() {
        for (triple, expected) in [
            (
                "x86_64-unknown-linux-gnu",
                "-Wl,--undefined=_rjem_malloc_conf",
            ),
            (
                "aarch64-unknown-linux-gnu",
                "-Wl,--undefined=_rjem_malloc_conf",
            ),
            ("aarch64-apple-darwin", "-Wl,-u,__rjem_malloc_conf"),
        ] {
            let linker = Linker::new(PathBuf::from("out"), triple.parse().unwrap());
            let command = linker.build_command(None);
            assert!(command.get_args().any(|arg| arg == expected), "{triple}");
        }
    }

    #[test]
    fn linker_preserves_target() {
        let triple: Triple = "x86_64-unknown-linux-gnu".parse().unwrap();
        let linker = Linker::new(PathBuf::from("out"), triple.clone());
        assert_eq!(linker.target, triple);
    }

    // ---------------------------------------------------------------
    // LinkerError display
    // ---------------------------------------------------------------

    #[test]
    fn linker_error_not_found_display() {
        let e = LinkerError::LinkerNotFound("custom-ld".to_string());
        let msg = e.to_string();
        assert!(msg.contains("custom-ld"));
    }

    /// Regression test: the runtime library must be passed as a full path,
    /// not via `-lnera_runtime`, because the extracted file has a
    /// content-keyed name that `-l` won't find.
    #[test]
    fn runtime_lib_linked_by_full_path_not_dash_l() {
        let mut linker = host_linker();
        let runtime_path = PathBuf::from(
            "/tmp/libnera_runtime-1a851819aa825f9de364649b9b78da44d376c7d691c68fc634ca4b4d9014fd81.a",
        );
        linker.set_runtime_lib(runtime_path.clone());

        let cmd = linker.build_command(None);
        let args: Vec<_> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().to_string())
            .collect();

        // Must contain the full path to the runtime library
        assert!(
            args.iter().any(|a| a.contains("libnera_runtime")),
            "expected runtime library path in args: {:?}",
            args
        );
        // Must NOT use -lnera_runtime (which would fail for content-keyed filenames)
        assert!(
            !args.iter().any(|a| a == "-lnera_runtime"),
            "must not use -lnera_runtime flag: {:?}",
            args
        );
    }
}
