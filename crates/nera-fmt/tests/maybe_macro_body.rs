#[cfg(target_env = "msvc")]
#[path = "../../nera-runtime/tests/support/msvc_metadata.rs"]
mod msvc_test_metadata;

use nera_fmt::{check_format, config::FormatConfig, format_source};

// The formatter parses before macro expansion, so a `maybe` body may start with
// a raw `?` macro token. Such a form must be formatted with its macros intact,
// while `maybe` followed by a non-expression token stays an atom.
#[test]
fn maybe_body_starting_with_a_macro_is_formatted() {
    let source = "-module(maybe_macro).
-define(M(X), {value, X}).
-define(READY, {ok, ready}).
first() ->    maybe ?M(1) end.
cond_match(Reply) -> maybe ?READY ?= Reply, ready else {error, Reason} -> {failed, Reason} end.
tag(Reply) -> {maybe, Reply}.
";
    let expected = "-module(maybe_macro).
-define(M(X), {value, X}).
-define(READY, {ok, ready}).
first() ->
    maybe
        ?M(1)
    end.
cond_match(Reply) ->
    maybe
        ?READY ?= Reply,
        ready
    else
        {error, Reason} -> {failed, Reason}
    end.
tag(Reply) -> {'maybe', Reply}.
";
    let config = FormatConfig::default();
    assert_eq!(format_source(source, &config).unwrap(), expected);
    assert!(check_format(expected, &config).unwrap());
}
