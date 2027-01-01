#[cfg(target_env = "msvc")]
#[path = "../../nera-runtime/tests/support/msvc_metadata.rs"]
mod msvc_test_metadata;

mod support;

use nera_fmt::{config::FormatConfig, format_source};
use nera_syntax::lexer::Lexer;
use support::normalized;

fn assert_comment_neighbours(source: &str, expected: &[(&str, &str, &str)]) {
    let config = FormatConfig::default();
    let formatted = format_source(source, &config).unwrap();
    let lexed = Lexer::lex_all_with_comments(&formatted).unwrap();
    let neighbours: Vec<_> = lexed
        .comments
        .iter()
        .map(|(comment, span)| {
            let (_, before) = lexed
                .tokens
                .iter()
                .rfind(|(_, token)| token.end <= span.start)
                .unwrap();
            let (_, after) = lexed
                .tokens
                .iter()
                .find(|(_, token)| token.start >= span.end)
                .unwrap();
            (
                &formatted[before.start..before.end],
                comment.as_str(),
                &formatted[after.start..after.end],
            )
        })
        .collect();
    assert_eq!(neighbours, expected, "{formatted}");
    assert_eq!(normalized(&formatted).unwrap(), normalized(source).unwrap());
    assert_eq!(format_source(&formatted, &config).unwrap(), formatted);
}

// NERA-418: qualifier formatting used to drain this standalone comment.
#[test]
fn list_comprehension_comment_stays_before_separator() {
    assert_comment_neighbours(
        "-module(doubled).
doubled(Values) ->
    [X * 2
     %% Only non-negative inputs
     || X <- Values, X >= 0].
",
        &[("2", "%% Only non-negative inputs", "||")],
    );
}

// NERA-418 also covers a line comment following a binary comprehension body.
#[test]
fn binary_comprehension_body_line_comment_stays_before_separator() {
    assert_comment_neighbours(
        "-module(payload).
payload(Bytes) ->
    << <<Byte:8>> % One octet per input byte
       || Byte <- Bytes >>.
",
        &[(">>", "% One octet per input byte", "||")],
    );
}

// NERA-418: distinguish the separator token from `||` in a comment without
// pulling a comment on the qualifier side across it.
#[test]
fn comprehension_comments_stay_on_their_own_side_of_separator() {
    assert_comment_neighbours(
        "-module(payload).
payload(Rows) ->
    [begin
         {Key, Bytes} = Row,
         {Key, << <<Byte:8>> || Byte <- Bytes >>}
     end
     %% Each row is encoded before ||
     || % Skip rows without payloads
        Row <- Rows, element(2, Row) =/= []].
",
        &[
            ("end", "%% Each row is encoded before ||", "||"),
            ("||", "% Skip rows without payloads", "Row"),
        ],
    );
}
