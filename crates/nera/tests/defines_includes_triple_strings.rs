//! Regression for three things erlc accepts that `nera build` and `nera check`
//! refused when compiling ejabberd, emqtt and opentelemetry-erlang:
//!
//! - `-D NAME` and `-D NAME=VALUE` (also `defines` in `nera.toml`), whose
//!   VALUE is an Erlang term, as in `erlc -D`.
//! - `-include("x.hrl")` finding the header in the including file's own
//!   application before the `-I` paths, as under rebar3. Two applications
//!   shipping the same header name used to give the first `-I` one to both.
//! - Triple-quoted strings (EEP 64) with OTP's indentation rules.
//!
//! The same program is compiled by erlc and run on BEAM when OTP is installed,
//! and both outputs must be identical.

use std::fs;
use std::path::Path;
use std::process::Command;

const NERA: &str = env!("CARGO_BIN_EXE_nera");

const FIRST_LIMITS: &str = "-define(LIMIT, first).\n";
const SECOND_LIMITS: &str = "-define(LIMIT, second).\n";

const FIRST_APP: &str = r#"-module(first_app).
-export([run/0]).
-include("limits.hrl").

-ifdef(FLAG).
flag() -> on.
-else.
flag() -> off.
-endif.

-ifndef(NOT_SET).
unset() -> unset.
-else.
unset() -> set.
-endif.

run() ->
    {?LIMIT, flag(), unset(), ?TERM, ?NAME, ?TEXT, doc()}.

doc() ->
    """
      Dear "friend",
        keep \n verbatim

      bye
      """.
"#;

const SECOND_APP: &str = r#"-module(second_app).
-export([run/0, main/0]).
-include("limits.hrl").

run() -> ?LIMIT.

main() ->
    [io:format("~p~n", [Item]) || Item <- tuple_to_list(first_app:run())],
    io:format("~p~n", [run()]).
"#;

const EXPECTED: &str = r#"first
on
unset
{1,[a,"x"],2.5}
hello
"quoted text"
"Dear \"friend\",\n  keep \\n verbatim\n\nbye"
second
"#;

fn write_apps(root: &Path) {
    for (app, limits, module, source) in [
        ("first", FIRST_LIMITS, "first_app", FIRST_APP),
        ("second", SECOND_LIMITS, "second_app", SECOND_APP),
    ] {
        let dir = root.join("apps").join(app);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::create_dir_all(dir.join("include")).unwrap();
        fs::write(dir.join("include/limits.hrl"), limits).unwrap();
        fs::write(dir.join(format!("src/{module}.erl")), source).unwrap();
        fs::write(
            dir.join(format!("src/{app}.app.src")),
            format!("{{application, {app}, [{{vsn, \"1\"}}]}}.\n"),
        )
        .unwrap();
    }
}

const DEFINES: [&str; 5] = [
    "FLAG",
    "TERM={1,[a,\"x\"],2.5}",
    "NAME=hello",
    "TEXT=\"quoted text\"",
    "NOT_SET_LATER=1",
];

/// The second application's include folder comes first on `-I`, so only the
/// own-application rule gives `first_app` its own `limits.hrl`.
fn nera_args(root: &Path, command: &str) -> Command {
    let mut cmd = Command::new(NERA);
    cmd.current_dir(root).env("NO_COLOR", "1").arg(command);
    cmd.args([
        "apps/first/src/first_app.erl",
        "apps/second/src/second_app.erl",
    ]);
    cmd.args([
        "-I",
        "apps/second/include",
        "-I",
        "apps/first/include",
        "--no-stdlib",
    ]);
    for define in DEFINES {
        cmd.args(["-D", define]);
    }
    cmd
}

#[test]
fn build_runs_defines_own_app_includes_and_triple_strings_like_beam() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    write_apps(root);

    let mut check = nera_args(root, "check");
    let checked = check.output().unwrap();
    assert!(
        checked.status.success(),
        "{}",
        String::from_utf8_lossy(&checked.stderr)
    );

    // `cargo test` alone does not build the runtime library a native link needs;
    // without it the program is compiled to objects only and BEAM is the reference.
    let runtime = Path::new(NERA).with_file_name("libnera_runtime.a");
    let mut build = nera_args(root, "build");
    build.args(["-e", "second_app:main", "-o", "program"]);
    if !runtime.exists() {
        build.arg("--emit-obj");
    }
    let built = build.output().unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    if runtime.exists() {
        let native = Command::new(root.join("program")).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&native.stdout), EXPECTED);
    }

    if Command::new("erlc").arg("-v").output().is_err() {
        eprintln!("erlc not installed: BEAM comparison skipped");
        return;
    }
    let beam = root.join("beam");
    fs::create_dir(&beam).unwrap();
    // rebar3 compiles each application with its own include folder first.
    for app in ["first", "second"] {
        let mut erlc = Command::new("erlc");
        erlc.current_dir(root).args(["-o", "beam"]);
        erlc.args(["-I", &format!("apps/{app}/include")]);
        for define in DEFINES {
            erlc.args(["-D", define]);
        }
        let output = erlc
            .arg(format!("apps/{app}/src/{app}_app.erl"))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
    }
    let output = Command::new("erl")
        .args(["-noshell", "-pa"])
        .arg(&beam)
        .args(["-eval", "second_app:main(), halt()."])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&output.stdout), EXPECTED);
}

#[test]
fn nera_toml_defines_apply_and_command_line_defines_add_to_them() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(
        root.join("nera.toml"),
        "[project]\nname = \"demo\"\nentry = \"demo:start\"\ndefines = [\"FROM_TOML\", \"LEVEL=3\"]\n",
    )
    .unwrap();
    fs::write(
        root.join("src/demo.erl"),
        "-module(demo).\n-export([start/0]).\n-ifdef(FROM_TOML).\n-ifdef(FROM_CLI).\nstart() -> io:format(\"~p~n\", [?LEVEL]).\n-endif.\n-endif.\n",
    )
    .unwrap();
    let output = Command::new(NERA)
        .current_dir(root)
        .args(["check", "--no-stdlib", "-D", "FROM_CLI"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    // Without the command line's definition `start/0` is exported but not defined.
    let without = Command::new(NERA)
        .current_dir(root)
        .args(["check", "--no-stdlib"])
        .output()
        .unwrap();
    assert!(!without.status.success());
}

#[test]
fn a_define_that_is_not_an_erlang_term_is_refused() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    fs::write(root.join("m.erl"), "-module(m).\n").unwrap();
    let output = Command::new(NERA)
        .current_dir(root)
        .args(["check", "m.erl", "--no-stdlib", "-D", "BAD=\"unterminated"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("-D BAD=\"unterminated"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
