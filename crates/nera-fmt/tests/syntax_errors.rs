// `syntax_errors` decides which files `nera fmt` refuses, so it must not
// report a form the compiler accepts.

#[cfg(target_env = "msvc")]
#[path = "../../nera-runtime/tests/support/msvc_metadata.rs"]
mod msvc_test_metadata;

use nera_fmt::syntax_errors;

#[test]
fn a_form_that_parses_only_once_its_macros_expand_is_not_reported() {
    // The shape of mnesia_locker:pid_to_pid_info/1. Unexpanded, the macros
    // in the list pattern do not parse; erlc and `nera check` accept it.
    let source = "\
-module(ext_header).
-export([small/1]).

-define(VERSION_MAGIC, 131).
-define(SMALL_INTEGER_EXT, 97).

small(Bin) ->
    [?VERSION_MAGIC, ?SMALL_INTEGER_EXT, N] = binary_to_list(Bin),
    N.
";
    assert!(
        syntax_errors(source).is_empty(),
        "{:?}",
        syntax_errors(source)
    );
}

#[test]
fn a_spec_ellipsis_followed_by_a_space_does_not_end_the_form() {
    // From OTP's peer.erl: the last dot of `...` is followed by a space,
    // like a dot that ends a form.
    let source = "\
-module(peer_init).
-export([init/1]).

-spec init([Name :: atom(), ... ]) -> {ok, atom()}.
init([Notify, _Options]) -> {ok, Notify}.
";
    assert!(
        syntax_errors(source).is_empty(),
        "{:?}",
        syntax_errors(source)
    );
}
