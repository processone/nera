//! Compare record wildcard acceptance and error text with OTP 29.

use std::path::Path;
use std::process::Command;

mod support;
use support::plain_nera;

const UNUSED_WILDCARD: &str = "'_' initializes no omitted fields";

type Error<'a> = (u32, &'a str);

// Each case begins on line 6. OTP 29 reports these (column, message) pairs.
// A zero column checks only the text of the existing illegal-guard error:
// OTP points at the update's #, while Nera underlines the whole update.
const CASES: &[(&str, &str, &[Error<'_>])] = &[
    ("construction", "run() -> #r{a = 1, b = 2, _ = '_'}.", &[]),
    (
        "match_spec_head",
        "run() -> Pid = self(), [{#r{a = Pid, b = '$1', _ = '_'}, [], ['$1']}].",
        &[],
    ),
    (
        "guard",
        "run() -> case #r{a = 1, b = 2} of R when R =:= #r{a = 1, b = 2, _ = 3} -> ok end.",
        &[],
    ),
    ("fieldless_record", "run() -> #e{_ = 1}.", &[]),
    (
        "pattern",
        "run() -> fun(#r{a = A, b = B, _ = '_'}) -> {A, B} end.",
        &[(31, UNUSED_WILDCARD)],
    ),
    (
        "fieldless_pattern",
        "run() -> fun(#e{_ = _}) -> ok end.",
        &[(17, UNUSED_WILDCARD)],
    ),
    (
        "repeated_wildcard",
        "run() -> #r{a = 1, _ = 2, _ = 3}.",
        &[(27, UNUSED_WILDCARD)],
    ),
    (
        "quoted_underscore",
        "run() -> #r{'_' = 1, _ = 2}.",
        &[
            (13, "field '_' undefined in record r"),
            (22, UNUSED_WILDCARD),
        ],
    ),
    (
        "quoted_underscore_after_wildcard",
        "run() -> #r{_ = 2, '_' = 1}.",
        &[(20, "field '_' already defined in record r")],
    ),
    (
        "quoted_underscore_in_pattern",
        "run() -> fun(#r{'_' = 1, _ = 2}) -> ok end.",
        &[
            (17, "field '_' undefined in record r"),
            (26, UNUSED_WILDCARD),
        ],
    ),
    (
        "quoted_underscore_in_guard",
        "run() when #r{'_' = 1, _ = 2} =:= {r,2,2} -> ok.",
        &[
            (15, "field '_' undefined in record r"),
            (24, UNUSED_WILDCARD),
        ],
    ),
    (
        "update",
        "run() -> R = #r{}, R#r{_ = 1}.",
        &[(24, "meaningless use of _ in update of record r")],
    ),
    (
        "update_repeated_wildcard",
        "run() -> R = #r{}, R#r{a = 1, _ = 2, _ = 3}.",
        &[
            (31, "meaningless use of _ in update of record r"),
            (38, UNUSED_WILDCARD),
        ],
    ),
    (
        "update_quoted_underscore",
        "run() -> R = #r{}, R#r{'_' = 1, _ = 2}.",
        &[
            (24, "field '_' undefined in record r"),
            (33, UNUSED_WILDCARD),
            (33, "meaningless use of _ in update of record r"),
        ],
    ),
    (
        "update_in_guard",
        "run() when (#r{})#r{_ = 1} =:= {r,1,1} -> ok.",
        &[(0, "illegal guard expression")],
    ),
    (
        "quoted_underscore_in_match",
        "run() -> #r{'_' = 1, _ = 2} = {r,2,2}.",
        &[
            (13, "field '_' undefined in record r"),
            (22, UNUSED_WILDCARD),
        ],
    ),
    (
        "update_in_default",
        "-record(s, {a = (#r{})#r{_ = 1}}). run() -> #s{}.",
        &[(26, "meaningless use of _ in update of record r")],
    ),
    (
        "declared_underscore_with_wildcard",
        "run() -> #'quoted name'{'_' = 1, _ = 2}.",
        &[(34, UNUSED_WILDCARD)],
    ),
    (
        "update_quoted_record",
        "run() -> R = #'quoted name'{}, R#'quoted name'{_ = 1}.",
        &[(48, "meaningless use of _ in update of record 'quoted name'")],
    ),
    (
        "update_declared_underscore",
        "run() -> R = #'quoted name'{}, R#'quoted name'{'_' = 1}.",
        &[],
    ),
];

fn source(function: &str) -> String {
    format!("-module(wildcard).\n-export([run/0]).\n-record(r, {{a, b}}).\n-record(e, {{}}).\n-record('quoted name', {{a, '_'}}).\n{function}\n")
}

fn nera_verdict(dir: &Path, command: &str) -> Result<Vec<(u32, String)>, String> {
    let mut cmd = plain_nera();
    cmd.current_dir(dir)
        .args([command, "wildcard.erl", "--no-stdlib", "--no-warnings"]);
    if command == "build" {
        cmd.args(["-e", "wildcard:run", "--emit-obj"]);
    }
    let output = cmd.output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    verdict(
        output.status,
        &stderr,
        stderr.split("\n\n").filter_map(|block| {
            let (header, rest) = block.split_once('\n')?;
            let message = header.strip_prefix("error: ")?;
            let (_, column) = rest.lines().next()?.split_once("wildcard.erl:6:")?;
            Some((column.parse().ok()?, message))
        }),
    )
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

fn otp_verdict(dir: &Path) -> Result<Vec<(u32, String)>, String> {
    let output = Command::new("erlc")
        .current_dir(dir)
        .args(["-W0", "-o", "beam", "wildcard.erl"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    verdict(
        output.status,
        &stderr,
        stderr.lines().filter_map(|line| {
            let rest = line.strip_prefix("wildcard.erl:6:")?;
            let (column, message) = rest.split_once(": ")?;
            Some((column.parse().ok()?, message))
        }),
    )
}

fn verdict<'a>(
    status: std::process::ExitStatus,
    stderr: &str,
    errors: impl Iterator<Item = Error<'a>>,
) -> Result<Vec<(u32, String)>, String> {
    if status.success() {
        return Ok(Vec::new());
    }
    let mut errors: Vec<_> = errors
        .map(|(column, message)| (column, message.into()))
        .collect();
    errors.sort_unstable();
    if status.code() == Some(1) && !errors.is_empty() {
        Ok(errors)
    } else {
        Err(stderr.into())
    }
}

#[test]
fn record_wildcard_matches_otp_29() {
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
            if !verdict.as_ref().is_ok_and(|errors| {
                errors.len() == expected.len()
                    && errors.iter().zip(expected).all(
                        |((column, message), (want_col, want_msg))| {
                            (*want_col == 0 || column == want_col) && message == want_msg
                        },
                    )
            }) {
                failures.push(format!(
                    "{name} / {compiler}: expected {expected:?}, got {verdict:?}"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
