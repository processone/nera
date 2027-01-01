//! NERA-409: own-line comments stay between the expressions they describe.

#[cfg(target_env = "msvc")]
#[path = "../../nera-runtime/tests/support/msvc_metadata.rs"]
mod msvc_test_metadata;

mod support;

use nera_fmt::{config::FormatConfig, format_source};
use nera_syntax::lexer::Lexer;

fn assert_comments_in_place(source: &str, expected: &[(&str, &str, &str)]) {
    let config = FormatConfig::default();
    let formatted = format_source(source, &config).unwrap();
    let lexed = Lexer::lex_all_with_comments(&formatted).unwrap();
    assert_eq!(lexed.comments.len(), expected.len(), "{formatted}");
    for ((comment, span), &(before, expected_comment, after)) in lexed.comments.iter().zip(expected)
    {
        let token_before = lexed
            .tokens
            .iter()
            .rev()
            .find(|(_, s)| s.end <= span.start)
            .unwrap()
            .1;
        let token_after = lexed
            .tokens
            .iter()
            .find(|(_, s)| s.start >= span.end)
            .unwrap()
            .1;
        assert_eq!(
            (
                &formatted[token_before.start..token_before.end],
                comment.as_str(),
                &formatted[token_after.start..token_after.end]
            ),
            (before, expected_comment, after),
            "{formatted}"
        );
        assert!(
            formatted[..span.start]
                .rsplit('\n')
                .next()
                .unwrap()
                .trim()
                .is_empty(),
            "{formatted}"
        );
    }
    assert_eq!(
        support::normalized(source).unwrap(),
        support::normalized(&formatted).unwrap()
    );
    assert_eq!(format_source(&formatted, &config).unwrap(), formatted);
}

#[test]
fn call_boundary_comments_stay_inside_the_parentheses() {
    assert_comments_in_place(
        "-module(read_header).
new(Options) ->
    maps:get(
        %% The route prefix is optional.
        prefix, Options, <<>>
        %% An empty prefix matches every route.
    ).
",
        &[
            ("(", "%% The route prefix is optional.", "prefix"),
            (">>", "%% An empty prefix matches every route.", ")"),
        ],
    );
}

#[test]
fn binary_operator_comments_keep_their_side_of_each_operator() {
    assert_comments_in_place(
        "-module(packet_size).
size_with_header(Header, Body, Trailer) ->
    Header
    %% Include the payload before the checksum.
    + Body +
    %% Include the checksum bytes too.
    Trailer.

remaining(Total, Offset, Used) ->
    Total -
    %% Skip the bytes already sent.
    (Offset + Used).
",
        &[
            ("Header", "%% Include the payload before the checksum.", "+"),
            ("+", "%% Include the checksum bytes too.", "Trailer"),
            ("-", "%% Skip the bytes already sent.", "("),
        ],
    );
}

#[test]
fn tuple_element_comment_stays_before_its_comma() {
    assert_comments_in_place(
        "-module(frame).
frame(Key, Payload) ->
    {Key
     %% The encoder consumes a binary payload.
     , list_to_binary(Payload)}.
",
        &[("Key", "%% The encoder consumes a binary payload.", ",")],
    );
}

#[test]
fn map_field_comment_stays_before_its_comma() {
    assert_comments_in_place(
        "-module(metadata).
new(Key, Id) ->
    #{key => Key
      %% The ID is assigned by the sender.
      , id => Id}.

set_endpoint(Metadata, Host, Port) ->
    Metadata#{host := Host
      %% DNS resolution here does not select the port.
      , port := Port}.
",
        &[
            ("Key", "%% The ID is assigned by the sender.", ","),
            (
                "Host",
                "%% DNS resolution here does not select the port.",
                ",",
            ),
        ],
    );
}
