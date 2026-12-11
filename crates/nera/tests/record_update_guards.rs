//! Erlang/OTP rejects record updates in explicit guards even with guard-safe operands.

use std::process::Command;

const UPDATE_COMPARISON: &str = "(#i{a = old})#i{a = new} =:= {i, new}";

#[test]
fn check_rejects_direct_record_update_in_guard() {
    assert_illegal_guard(
        &["check"],
        &format!("main() when {UPDATE_COMPARISON} -> ok."),
    );
}

#[test]
fn build_rejects_direct_record_update_in_guard() {
    assert_illegal_guard(
        &["build", "--emit-obj", "-e", "guard_update:main"],
        &format!("main() when {UPDATE_COMPARISON} -> ok."),
    );
}

#[test]
fn check_rejects_record_updates_in_guards_inside_computed_targets() {
    for body in [
        format!("(fun() when {UPDATE_COMPARISON} -> ok end)()"),
        format!("(if {UPDATE_COMPARISON} -> erlang end):node()"),
        format!("erlang:(if {UPDATE_COMPARISON} -> node end)()"),
        format!("fun erlang:(if {UPDATE_COMPARISON} -> node end)/0"),
        format!("fun erlang:node/(if {UPDATE_COMPARISON} -> 0 end)"),
    ] {
        assert_illegal_guard(&["check"], &format!("main() -> {body}."));
    }
}

fn assert_illegal_guard(args: &[&str], guarded_function: &str) {
    let tmp = tempfile::tempdir().unwrap();
    let source = format!(
        "-module(guard_update).\n-export([main/0]).\n-record(i, {{a}}).\n{guarded_function}\n"
    );
    std::fs::write(tmp.path().join("guard_update.erl"), source).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_nera"))
        .current_dir(tmp.path())
        .args(args)
        .args(["guard_update.erl", "--no-stdlib", "--no-warnings"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(1),
        "{args:?}: {guarded_function}\n{stderr}"
    );
    assert!(
        stderr.contains("error: illegal guard expression") && stderr.contains(guarded_function),
        "{args:?}: {guarded_function}\n{stderr}"
    );
    assert!(!tmp.path().join("guard_update.o").exists());
}
