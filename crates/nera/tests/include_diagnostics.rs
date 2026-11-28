use std::fs;
use std::path::Path;
use std::process::Command;

fn assert_include_error(root: &Path, command: &str, include: &str, message: &str, location: &str) {
    fs::write(
        root.join("request.erl"),
        format!("-module(request).\n-export([run/0]).\n-include(\"{include}\").\nrun() -> ok.\n"),
    )
    .unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_nera"));
    cmd.current_dir(root)
        .args([command, "request.erl", "--no-stdlib", "-I", "."]);
    if command == "build" {
        cmd.args(["-e", "request:run", "--emit-obj"]);
    }
    let output = cmd.output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{command} accepted {include}");
    assert!(stderr.contains(&format!("error: {message}")), "{stderr}");
    assert!(
        stderr.lines().any(|line| line.ends_with(location)),
        "{stderr}"
    );
}

/// An included lexer error must not use the module's file or coordinates.
#[test]
fn build_reports_header_lexer_error_in_the_header() {
    let project = tempfile::tempdir().unwrap();
    fs::create_dir(project.path().join("inc")).unwrap();
    fs::write(
        project.path().join("inc/retries.hrl"),
        "%% Shared retry limits.\n\n-define(MAX, 16#XYZ).\n",
    )
    .unwrap();
    assert_include_error(
        project.path(),
        "build",
        "inc/retries.hrl",
        "lexer error",
        "retries.hrl:3:14",
    );
}

/// A preprocessing error in a nested library header must name the leaf file.
#[test]
fn check_reports_preprocessing_error_in_nested_library_header() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    fs::create_dir(root.join("inc")).unwrap();
    fs::create_dir_all(root.join("sample_app/include")).unwrap();
    fs::write(
        root.join("inc/limits.hrl"),
        "-include_lib(\"sample_app/include/timeout.hrl\").\n",
    )
    .unwrap();
    fs::write(
        root.join("sample_app/include/timeout.hrl"),
        "%% Application timeout in seconds.\n\n-define(MAX, 1.0e309).\n",
    )
    .unwrap();
    assert_include_error(
        root,
        "check",
        "inc/limits.hrl",
        "illegal float",
        "timeout.hrl:3:14",
    );
}

/// An error expanding an inherited macro belongs to its use in the header.
#[test]
fn check_reports_inherited_macro_error_at_header_invocation() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    fs::write(
        root.join("request.erl"),
        "-module(request).\n-define(RETRIES, ?DEFAULT_RETRIES).\n-include(\"retry_limit.hrl\").\n-export([run/0]).\nrun() -> ok.\n",
    )
    .unwrap();
    fs::write(
        root.join("retry_limit.hrl"),
        "-if(?RETRIES > 0).\n-define(BACKOFF, 3).\n-endif.\n",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_nera"))
        .current_dir(root)
        .args(["check", "request.erl", "--no-stdlib"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(
        stderr.contains("error: undefined macro: DEFAULT_RETRIES"),
        "{stderr}"
    );
    assert!(
        stderr
            .lines()
            .any(|line| line.ends_with("retry_limit.hrl:1:6")),
        "{stderr}"
    );
}

/// A zero-width error at the end of a header still belongs to that header.
#[test]
fn check_reports_end_of_header_in_the_header() {
    let project = tempfile::tempdir().unwrap();
    fs::write(project.path().join("limits.hrl"), "-define(MAX, 3").unwrap();
    assert_include_error(
        project.path(),
        "check",
        "limits.hrl",
        "unexpected end of file",
        "limits.hrl:1:15",
    );
}
