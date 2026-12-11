//! Erlang/OTP rejects record updates in explicit guards even with guard-safe operands.

use std::process::Command;

const GUARD: &str = "main() when (#i{a = old})#i{a = new} =:= {i, new} -> ok.";

#[test]
fn check_rejects_direct_record_update_in_guard() {
    assert_illegal_guard(&["check"]);
}

#[test]
fn build_rejects_direct_record_update_in_guard() {
    assert_illegal_guard(&["build", "--emit-obj", "-e", "guard_update:main"]);
}

fn assert_illegal_guard(args: &[&str]) {
    let tmp = tempfile::tempdir().unwrap();
    let source =
        format!("-module(guard_update).\n-export([main/0]).\n-record(i, {{a}}).\n{GUARD}\n");
    std::fs::write(tmp.path().join("guard_update.erl"), source).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_nera"))
        .current_dir(tmp.path())
        .args(args)
        .args(["guard_update.erl", "--no-stdlib", "--no-warnings"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{args:?}:\n{stderr}");
    assert!(
        stderr.contains("error: illegal guard expression") && stderr.contains(GUARD),
        "{args:?}:\n{stderr}"
    );
    assert!(!tmp.path().join("guard_update.o").exists());
}
