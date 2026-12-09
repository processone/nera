// `nera fmt` kept a form it could not parse as written and exited 0, so
// `nera fmt --check` passed a file the compiler rejects.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn fmt(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_nera"))
        .current_dir(dir)
        .arg("fmt")
        .args(args)
        .output()
        .unwrap()
}

fn assert_refused(output: &Output, message: &str, location: &str) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains(&format!("error: {message}")), "{stderr}");
    assert!(
        stderr.lines().any(|line| line.ends_with(location)),
        "{stderr}"
    );
    assert!(
        stderr.contains("cannot format 1 file with syntax errors"),
        "{stderr}"
    );
    assert!(
        output.stdout.is_empty(),
        "printed {:?}",
        String::from_utf8_lossy(&output.stdout)
    );
}

#[test]
fn every_mode_refuses_a_function_it_cannot_parse() {
    // A comma is missing after the first line of `total/1`; erlc reports
    // "orders.erl:6:5: syntax error before: round".
    let source = "\
-module(orders).
-export([total/1, discount/1]).

total(Lines) ->
    Sum = lists:sum([Qty * Price || {Qty, Price} <- Lines])
    round(Sum).

discount(Total) when Total > 100 -> Total * 0.9;
discount(Total) -> Total.
";
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("orders.erl");
    fs::write(&path, source).unwrap();

    for mode in [&["--check"][..], &["--stdout"], &[]] {
        let output = fmt(dir.path(), &[mode, &["orders.erl"]].concat());
        assert_refused(
            &output,
            "unexpected token: expected '.', found atom 'round'",
            "orders.erl:6:5",
        );
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            source,
            "{mode:?} rewrote the file"
        );
    }
}

#[test]
fn a_second_term_in_an_application_resource_file_is_refused() {
    // OTP reads one term from these files; formatting used to delete the rest.
    let source = "\
{application, shop, [
    {description, \"Shop\"},
    {vsn, \"1.0.0\"},
    {applications, [kernel, stdlib]}
]}.
{env, [{port, 8080}]}.
";
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shop.app.src");
    fs::write(&path, source).unwrap();

    let output = fmt(dir.path(), &["shop.app.src"]);
    assert_refused(
        &output,
        "unexpected token: expected end of file, found '{'",
        "shop.app.src:6:1",
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), source);
}
