use std::fs;
use std::path::Path;

mod support;
use support::plain_nera;

fn assert_include_error(root: &Path, command: &str, include: &str, message: &str, location: &str) {
    fs::write(
        root.join("request.erl"),
        format!("-module(request).\n-export([run/0]).\n-include(\"{include}\").\nrun() -> ok.\n"),
    )
    .unwrap();
    let mut cmd = plain_nera();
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
    let output = plain_nera()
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

#[test]
fn check_reports_unfinished_header_definition_at_last_token() {
    let project = tempfile::tempdir().unwrap();
    fs::write(project.path().join("limits.hrl"), "-define(MAX, 3").unwrap();
    assert_include_error(
        project.path(),
        "check",
        "limits.hrl",
        "unexpected end of file",
        "limits.hrl:1:14",
    );
}

#[test]
fn check_reports_inherited_condition_token_at_header_invocation() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    fs::write(root.join("request.erl"), "-module(request).\n-define(BAD, end).\n-include(\"condition.hrl\").\n-export([run/0]).\nrun() -> ok.\n").unwrap();
    fs::write(root.join("condition.hrl"), "-if(?BAD).\n-endif.\n").unwrap();
    let output = plain_nera()
        .current_dir(root)
        .args(["check", "request.erl", "--no-stdlib"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success() && stderr.contains("unexpected token"),
        "{stderr}"
    );
    assert!(
        stderr
            .lines()
            .any(|line| line.ends_with("condition.hrl:1:6")),
        "{stderr}"
    );
}

#[test]
fn check_preserves_local_macro_argument_error_position() {
    let project = tempfile::tempdir().unwrap();
    for (form, location) in [
        (
            "-export([run/0]).\nrun() -> ?PASS(?MISSING).",
            "request.erl:4:16",
        ),
        ("-if(?PASS(?MISSING)).\n-endif.", "request.erl:3:11"),
    ] {
        fs::write(
            project.path().join("request.erl"),
            format!("-module(request).\n-define(PASS(V), V).\n{form}\n"),
        )
        .unwrap();
        let output = plain_nera()
            .current_dir(project.path())
            .args(["check", "request.erl", "--no-stdlib"])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success() && stderr.contains("undefined macro: MISSING"),
            "{stderr}"
        );
        assert!(
            stderr.lines().any(|line| line.ends_with(location)),
            "{stderr}"
        );
    }
}

#[test]
fn check_reports_generated_condition_tokens_at_header_invocation() {
    let project = tempfile::tempdir().unwrap();
    for (header, location) in [
        (
            "-define(SHOW(X), ??X).\n-if(true ?SHOW(x)).\n-endif.\n",
            "condition.hrl:2:11",
        ),
        ("-if(true ?MODULE).\n-endif.\n", "condition.hrl:1:11"),
    ] {
        fs::write(project.path().join("condition.hrl"), header).unwrap();
        assert_include_error(
            project.path(),
            "check",
            "condition.hrl",
            "unexpected token",
            location,
        );
    }
}

#[test]
fn check_underlines_only_the_substituted_macro_name_in_the_header() {
    let project = tempfile::tempdir().unwrap();
    for (module, header, location) in [
        (
            "-module(service).\n-define(INVOKE(Name), ?Name).\n-include(\"limits.hrl\").\n",
            "-if(?INVOKE(MISSING)).\n-endif.\n",
            "limits.hrl:1:13",
        ),
        (
            "-module(service).\n-include(\"limits.hrl\").\n",
            "-define(INVOKE(Name), ?Name).\n-if(?INVOKE(MISSING)).\n-endif.\n",
            "limits.hrl:2:13",
        ),
    ] {
        fs::write(project.path().join("service.erl"), module).unwrap();
        fs::write(project.path().join("limits.hrl"), header).unwrap();
        let result = plain_nera()
            .current_dir(project.path())
            .args(["check", "service.erl", "--no-stdlib"])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(!result.status.success(), "{stderr}");
        assert!(
            stderr.lines().any(|line| line.ends_with(location)),
            "{stderr}"
        );
        assert!(
            stderr
                .lines()
                .any(|line| line.ends_with("^^^^^^^ undefined macro")),
            "{stderr}"
        );
    }
}

#[test]
fn check_reports_an_expanded_builtin_parser_error_in_a_nested_header() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    fs::write(root.join("limits.hrl"), "-include(\"timeout.hrl\").\n").unwrap();
    fs::write(
        root.join("timeout.hrl"),
        "-define(INVOKE(Name), ?Name).\n-export([timeout/0]).\ntimeout() -> true ?INVOKE(LINE).\n",
    )
    .unwrap();
    assert_include_error(
        root,
        "check",
        "limits.hrl",
        "unexpected token",
        "timeout.hrl:3:27",
    );
}
