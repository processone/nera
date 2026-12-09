//! CLI regression for `nera fmt --stdout` on a file that is already formatted.
//!
//! Bug fixed: the command printed a file only when formatting changed it, so an
//! already formatted file gave empty output. An editor or script that replaces
//! its text with that output would have emptied the file.

use std::process::Command;

const NERA: &str = env!("CARGO_BIN_EXE_nera");

/// Already in the formatter's canonical layout at the default width and indent.
const TEMPERATURE: &str = "\
%% Converts and classifies temperatures.
-module(temperature).
-export([to_fahrenheit/1, classify/1]).

to_fahrenheit(Celsius) -> Celsius * 9 / 5 + 32.

classify(Celsius) when Celsius < 0 -> freezing;
classify(Celsius) when Celsius < 20 -> mild;
classify(_) -> warm.
";

#[test]
fn stdout_prints_an_already_formatted_file_whole() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("temperature.erl");
    std::fs::write(&source, TEMPERATURE).unwrap();

    let output = Command::new(NERA)
        .args(["fmt", "--stdout"])
        .arg(&source)
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "nera fmt --stdout failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), TEMPERATURE);
}
