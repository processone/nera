#[cfg(target_env = "msvc")]
#[path = "../../nera-runtime/tests/support/msvc_metadata.rs"]
mod msvc_test_metadata;

use nera_fmt::{config::FormatConfig, format_source};

fn format(source: &str) -> String {
    format_source(source, &FormatConfig::default()).unwrap()
}

#[test]
fn quote_character_keeps_the_next_comment_above_its_function() {
    // The first source is the smallest reproduction; the second has the shape
    // of key/4 and chars/7 in erlang/stdlib/json.erl. A `$"` used to open a
    // string, which moved the comment to the end of the function before it;
    // formatting again then added a second blank line below the comment.
    for source in [
        "a(<<$\", _/binary>>) -> quote;
a(_) -> other.

%% about b
b() -> ok.
",
        "key(<<$\", Rest/binary>>, Acc) -> chars(Rest, 0, Acc);
key(Binary, _) -> unexpected(Binary).

%% Start begins the current run of unescaped bytes.
chars(<<$\", Rest/binary>>, Start, Acc) -> {Start, Acc, Rest};
chars(<<_, Rest/binary>>, Start, Acc) -> chars(Rest, Start + 1, Acc).
",
    ] {
        assert_eq!(format(source), source);
    }
}

#[test]
fn character_literals_end_no_form_and_open_no_comment_or_atom() {
    // `$%`, `$'` and `$.` before a space used to read as a comment, a quoted
    // atom and the end of a form, joining or splitting the forms around them.
    let source = "percent($%) -> yes;
percent(_) -> no.

%% about quote
quote($') -> yes;
quote(_) -> no.

%% about dot
dot(C) when C =:= $. -> yes;
dot(_) -> no.

%% about escaped quote
escaped($\\') -> yes;
escaped(_) -> no.

%% about last
last() -> ok.
";
    assert_eq!(format(source), source);
}

#[test]
fn dot_character_bared_by_a_first_format_stays_in_its_form() {
    // The first format drops the parentheses in `Y = ($. + X)`; the bare `$.`
    // before a space then split the function in two on the next format.
    let formatted = "sum(X) ->
    Y = $. + X,
    Y.
";
    assert_eq!(format("sum(X) -> Y = ($. + X), Y.\n"), formatted);
    assert_eq!(format(formatted), formatted);
}
