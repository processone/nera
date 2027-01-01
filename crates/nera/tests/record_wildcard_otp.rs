//! A record wildcard (`_ = Value`) that initializes no omitted field: OTP 29
//! rejects it in a pattern but accepts it in a construction, in a body or a guard.
//! Ejabberd builds its match specification heads this way, for example
//! `#route_multicast{pid = Pid, domain = LDomain, _ = '_'}` naming both fields.

use std::path::Path;
use std::process::Command;

mod support;
use support::plain_nera;

const UNUSED_WILDCARD: &str = "'_' initializes no omitted fields";

/// Each `run/0` follows the same four header lines, so it starts on line 5.
/// The verdicts are what OTP 29 `erlc` reports: `None` compiles, and
/// `Some(column)` is the line 5 column where it reports `UNUSED_WILDCARD`.
const CASES: &[(&str, &str, Option<u32>)] = &[
    ("construction", "run() -> #r{a = 1, b = 2, _ = '_'}.", None),
    (
        "match_spec_head",
        "run() -> Pid = self(), [{#r{a = Pid, b = '$1', _ = '_'}, [], ['$1']}].",
        None,
    ),
    (
        "guard",
        "run() -> case #r{a = 1, b = 2} of R when R =:= #r{a = 1, b = 2, _ = 3} -> ok end.",
        None,
    ),
    ("fieldless_record", "run() -> #e{_ = 1}.", None),
    (
        "pattern",
        "run() -> fun(#r{a = A, b = B, _ = '_'}) -> {A, B} end.",
        Some(31),
    ),
    (
        "fieldless_pattern",
        "run() -> fun(#e{_ = _}) -> ok end.",
        Some(17),
    ),
    (
        "repeated_wildcard",
        "run() -> #r{a = 1, _ = 2, _ = 3}.",
        Some(27),
    ),
];

fn source(function: &str) -> String {
    format!("-module(wildcard).\n-export([run/0]).\n-record(r, {{a, b}}).\n-record(e, {{}}).\n{function}\n")
}

/// The verdict Nera gives for `wildcard.erl`, in the shape of `CASES`.
fn nera_verdict(dir: &Path, command: &str) -> Result<Option<u32>, String> {
    let mut cmd = plain_nera();
    cmd.current_dir(dir)
        .args([command, "wildcard.erl", "--no-stdlib", "--no-warnings"]);
    if command == "build" {
        cmd.args(["-e", "wildcard:run", "--emit-obj"]);
    }
    let output = cmd.output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    if output.status.success() {
        return Ok(None);
    }
    let after_message = stderr.split_once(UNUSED_WILDCARD).map(|(_, rest)| rest);
    after_message
        .and_then(|rest| rest.split_once("wildcard.erl:5:"))
        .and_then(|(_, rest)| rest.lines().next()?.parse().ok())
        .map(Some)
        .ok_or(stderr)
}

/// Whether the installed OTP is release 29, whose verdicts `CASES` records.
fn otp_29_installed() -> bool {
    Command::new("erl")
        .args([
            "-noshell",
            "-eval",
            "io:format(\"~s\", [erlang:system_info(otp_release)]), halt().",
        ])
        .output()
        .is_ok_and(|release| release.stdout == b"29")
}

/// The verdict OTP's `erlc` gives for `wildcard.erl`, in the shape of `CASES`.
fn otp_verdict(dir: &Path) -> Result<Option<u32>, String> {
    let output = Command::new("erlc")
        .current_dir(dir)
        .args(["-o", "beam", "wildcard.erl"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    if output.status.success() {
        return Ok(None);
    }
    stderr
        .lines()
        .find_map(|line| {
            let rest = line.strip_prefix("wildcard.erl:5:")?;
            let (column, message) = rest.split_once(": ")?;
            (message == UNUSED_WILDCARD)
                .then(|| column.parse().ok())
                .flatten()
        })
        .map(Some)
        .ok_or(stderr)
}

#[test]
fn record_wildcard_that_initializes_nothing_matches_otp_29() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir(tmp.path().join("beam")).unwrap();
    let otp = otp_29_installed();
    if !otp {
        eprintln!(
            "OTP 29 erlc not installed: checking Nera against the recorded OTP 29 verdicts only"
        );
    }
    let mut failures = Vec::new();
    for &(name, function, expected) in CASES {
        std::fs::write(tmp.path().join("wildcard.erl"), source(function)).unwrap();
        let mut verdicts = vec![
            ("nera check", nera_verdict(tmp.path(), "check")),
            ("nera build", nera_verdict(tmp.path(), "build")),
        ];
        if otp {
            verdicts.push(("OTP 29 erlc", otp_verdict(tmp.path())));
        }
        for (compiler, verdict) in verdicts {
            if verdict.as_ref() != Ok(&expected) {
                failures.push(format!(
                    "{name} / {compiler}: expected {expected:?}, got {verdict:?}"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
