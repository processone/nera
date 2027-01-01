//! Windows gives a program's main thread 1 MiB. The compiler's analysis of a
//! module with sixty-odd functions needs more than that in a debug build, which
//! failed the Windows CI run that added `logger`.
#![cfg(unix)]

use std::path::Path;
use std::process::Command;

#[test]
fn checking_the_logger_module_survives_a_one_mebibyte_main_stack() {
    let nera = env!("CARGO_BIN_EXE_nera");
    let logger = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../erlang/stdlib/logger.erl");
    let output = Command::new("sh")
        .args([
            "-c",
            "ulimit -s 1024 && exec \"$0\" check --no-stdlib \"$1\"",
            nera,
        ])
        .arg(&logger)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("overflowed its stack"), "{stderr}");
}
