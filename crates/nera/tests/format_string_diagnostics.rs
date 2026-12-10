use std::fs;
use std::process::Command;

// Modified controls in literal io:format and io_lib:format calls should only
// warn when the number of arguments differs from what OTP consumes.
#[test]
fn modified_format_directives_only_warn_on_a_mismatch() {
    let project = tempfile::tempdir().unwrap();
    let module = "format_diagnostics.erl";
    fs::write(
        project.path().join(module),
        r#"-module(format_diagnostics).
-export([log/1, inspect/1, missing_depth/1]).

log(Text) -> io:format("~ts~n", [Text]).

inspect(Name) ->
    List = io_lib:format("~lp", ["ok"]),
    Terms = io_lib:format("~w|~p|~tw|~tp|~W|~P|~10w|~-10w.",
                          [Name, Name, Name, Name, Name, 2, Name, 2, Name, Name]),
    {List, Terms}.

missing_depth(Name) -> io_lib:format("~tW|~Klp", [Name, reversed, "ok"]).
"#,
    )
    .unwrap();

    for args in [["check"].as_slice(), ["build", "--emit-ir"].as_slice()] {
        let output = Command::new(env!("CARGO_BIN_EXE_nera"))
            .current_dir(project.path())
            .args(args)
            .arg(module)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{args:?}: {stderr}");
        let warnings: Vec<_> = stderr
            .lines()
            .filter_map(|line| line.strip_prefix("warning: "))
            .filter(|message| message.starts_with("format string expects "))
            .collect();
        assert_eq!(
            warnings,
            ["format string expects 4 argument(s) but 3 provided"],
            "{args:?}: {stderr}"
        );
    }
}
