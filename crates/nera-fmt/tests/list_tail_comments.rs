//! A list expression's `|` owns comments written between it and the tail.

#[cfg(target_env = "msvc")]
#[path = "../../nera-runtime/tests/support/msvc_metadata.rs"]
mod msvc_test_metadata;

mod support;

use nera_fmt::{config::FormatConfig, format_source};

fn assert_layout(source: &str, expected: &str) {
    let config = FormatConfig::default();
    let formatted = format_source(source, &config).unwrap();
    assert_eq!(formatted, expected);
    assert_eq!(
        support::normalized(source).unwrap(),
        support::normalized(&formatted).unwrap()
    );
    assert_eq!(format_source(&formatted, &config).unwrap(), formatted);
}

#[test]
fn comment_on_the_bar_line_stays_between_the_bar_and_tail() {
    assert_layout(
        "-module(prepend).
prepend(Tail) ->
    [1 | %% Reuse the rest of the list.
     Tail].
",
        "-module(prepend).
prepend(Tail) ->
    [
        1 | %% Reuse the rest of the list.
        Tail
    ].
",
    );
}

#[test]
fn comments_on_both_sides_of_the_bar_keep_their_order() {
    assert_layout(
        "-module(add_header).
add_header(Header, Value) ->
    [Header
     %% The optional fields follow the header.
     | %% Keep this field in the tail.
     [Value]].
",
        "-module(add_header).
add_header(Header, Value) ->
    [
        Header
        %% The optional fields follow the header.
        | %% Keep this field in the tail.
        [Value]
    ].
",
    );
}

#[test]
fn standalone_comment_after_the_bar_prevents_flattening_an_empty_tail() {
    assert_layout(
        "-module(frame).
finish(Marker) ->
    [Marker |
     %% No payload in an empty frame.
     []].
",
        "-module(frame).
finish(Marker) ->
    [
        Marker |
        %% No payload in an empty frame.
        []
    ].
",
    );
}
