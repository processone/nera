//! OTP rejects non-guard defaults used by record constructions in explicit guards.

use std::process::Command;

const NERA: &str = env!("CARGO_BIN_EXE_nera");
const LOCAL_CALL: &str = "error: call to local function 'init/0' is illegal in guard";

#[test]
fn check_and_build_validate_omitted_defaults_at_the_guard_use() {
    let tmp = tempfile::tempdir().unwrap();
    let mut failures = Vec::new();
    for (name, forms, expected) in [
        (
            "omitted",
            "-record(r, {a = init()}).\ninit() -> x.\n\
             run() when #r{} =:= {r, x} -> ok.",
            Some(LOCAL_CALL),
        ),
        (
            "nested",
            "-record(inner, {a = init()}).\n-record(outer, {child = #inner{}}).\ninit() -> x.\n\
             run() -> case ready of ready when #outer{} =:= {outer, {inner, x}} -> ok end.",
            Some(LOCAL_CALL),
        ),
        (
            "wildcard",
            "-record(r, {a = init()}).\ninit() -> x.\n\
             run() when #r{_ = x} =:= {r, x} -> ok.",
            Some(LOCAL_CALL),
        ),
        (
            "update_in_default",
            "-record(inner, {a}).\n-record(r, {child = (#inner{a = old})#inner{a = new}}).\n\
             run() when #r{} =:= {r, {inner, new}} -> ok.",
            Some("error: illegal guard expression"),
        ),
        (
            "guard_in_default",
            "-record(r, {a = init()}).\n\
             -record(other, {a = fun() when #r{} =:= {r, x} -> ok end}).\n\
             init() -> x.\nrun() -> ok.",
            Some(LOCAL_CALL),
        ),
        (
            "named_override_and_body_default",
            "-record(r, {a = init()}).\ninit() -> x.\n\
             run() when #r{a = x} =:= {r, x} -> {r, x} = #r{}, ok.",
            None,
        ),
        (
            "guard_safe_and_implicit_defaults",
            "-record(r, {a = abs(-2), b}).\n\
             run() when #r{} =:= {r, 2, undefined} -> ok.",
            None,
        ),
    ] {
        let source = format!("-module(guard_default).\n-export([run/0]).\n{forms}\n");
        std::fs::write(tmp.path().join("guard_default.erl"), &source).unwrap();
        let guard_source = source
            .lines()
            .find(|line| line.contains(" when #"))
            .unwrap();
        for command in ["check", "build"] {
            let mut cmd = Command::new(NERA);
            cmd.current_dir(tmp.path()).args([
                command,
                "guard_default.erl",
                "--no-stdlib",
                "--no-warnings",
            ]);
            if command == "build" {
                cmd.args(["-e", "guard_default:run", "--emit-obj"]);
            }
            let output = cmd.output().unwrap();
            let stderr = String::from_utf8_lossy(&output.stderr);
            let matches_otp = match expected {
                Some(error) => {
                    output.status.code() == Some(1)
                        && stderr.contains(error)
                        && stderr.contains(guard_source)
                }
                None => output.status.success(),
            };
            if !matches_otp {
                failures.push(format!("{name} / {command}: {}\n{stderr}", output.status));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
