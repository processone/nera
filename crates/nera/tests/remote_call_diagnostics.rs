use std::fs;
use std::process::Command;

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

    let output = Command::new(env!("CARGO_BIN_EXE_nera"))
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
