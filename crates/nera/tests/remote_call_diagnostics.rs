use std::fs;

mod support;
use support::plain_nera;

/// A failed remote call should not imply that a usable module is missing.
#[test]
fn check_distinguishes_undefined_functions_from_unavailable_modules() {
    let project = tempfile::tempdir().unwrap();
    fs::write(
        project.path().join("path_filter.erl"),
        "-module(path_filter).\n-export([matches/2, by_suffix/1, count/2, from_service/1]).\n\
         matches(Suffix, Path) -> lists:suffix(Suffix, Path).\n\
         by_suffix(Path) -> lists:suffix(Path).\n\
         count(Paths, Options) -> erlang:length(Paths, Options).\n\
         from_service(Path) -> path_service:lookup(Path).\n",
    )
    .unwrap();

    let output = plain_nera()
        .current_dir(project.path())
        .args(["check", "path_filter.erl"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    let mut errors: Vec<_> = stderr
        .lines()
        .filter_map(|line| line.strip_prefix("error: "))
        .collect();
    errors.sort_unstable();
    assert_eq!(
        errors,
        [
            "function `erlang:length/2` is not defined",
            "function `lists:suffix/1` is not defined",
            "unresolved function `path_service:lookup/1`",
        ],
        "{stderr}"
    );
    for module in ["lists", "erlang"] {
        assert!(
            !stderr.contains(&format!("module `{module}` is not available")),
            "{stderr}"
        );
    }
    assert!(
        stderr.contains("module `path_service` is not available"),
        "{stderr}"
    );
}

/// Regression: the CLI lost the location of an unresolved spawn with unknown target arity.
#[test]
fn check_underlines_unresolved_spawn_without_an_arity() {
    let project = tempfile::tempdir().unwrap();
    let call = "spawn(job_queue, send_job, Args)";
    fs::write(
        project.path().join("a_dispatch_retry.erl"),
        "-module(a_dispatch_retry).\n-export([retry/1]).\n-define(START, spawn).\n\
         -define(RETRY(Args), ?START(job_queue, send_job, Args)).\n\
         retry(Args) -> ?RETRY(Args).\n",
    )
    .unwrap();
    fs::write(
        project.path().join("dispatch.erl"),
        format!(
            "-module(dispatch).\n-export([enqueue/1, retry/1]).\n-define(START, spawn).\n\
             enqueue(Args) ->\n    {call}.\n\
             -define(RETRY(Args), ?START(job_queue, retry_job, Args)).\n\
             retry(Args) -> ?RETRY(Args).\n"
        ),
    )
    .unwrap();
    fs::write(
        project.path().join("job_queue.erl"),
        "-module(job_queue).\n-export([deliver/1]).\ndeliver(Job) -> io:format(\"Delivered ~p~n\", [Job]).\n",
    )
    .unwrap();

    let output = plain_nera()
        .current_dir(project.path())
        .args([
            "check",
            "a_dispatch_retry.erl",
            "dispatch.erl",
            "job_queue.erl",
        ])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    let errors: Vec<_> = stderr
        .lines()
        .filter(|line| line.starts_with("error: function `job_queue:send_job`"))
        .collect();
    assert_eq!(
        errors,
        ["error: function `job_queue:send_job` is not defined"],
        "{stderr}"
    );
    assert!(
        stderr
            .lines()
            .any(|line| line.ends_with("dispatch.erl:5:5")),
        "{stderr}"
    );
    let underline = format!("  │     {}", "^".repeat(call.len()));
    assert!(stderr.lines().any(|line| line == underline), "{stderr}");
    assert!(
        stderr.contains("error: function `job_queue:retry_job` is not defined (in module dispatch)"),
        "the macro-generated call must not underline from the definition through its invocation:\n{stderr}"
    );
}
