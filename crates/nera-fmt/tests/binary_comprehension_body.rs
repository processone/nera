#[cfg(target_env = "msvc")]
#[path = "../../nera-runtime/tests/support/msvc_metadata.rs"]
mod msvc_test_metadata;

use nera_fmt::{config::FormatConfig, format_source};
use nera_syntax::{ast::Expr, parser::Parser};
use std::mem::discriminant;

const HEADER: &str = "-module(t).\n-define(M, <<1>>).\n-record(r, {a}).\n";

fn comprehension(body: &str) -> String {
    format!("{HEADER}f(X) -> << {body} || _ <- [a] >>.\n")
}

fn parsed_body(source: &str) -> Expr {
    let parsed = Parser::new(source).parse_module();
    assert!(!parsed.has_errors(), "{:?}\n{source}", parsed.errors);
    let Expr::BinComp(body, ..) = &parsed.module.functions[0].clauses[0].body[0] else {
        panic!("lost the binary comprehension: {source}");
    };
    (**body).clone()
}

// Formats the body, then checks the output reads as the same kind of
// expression and that a second format changes nothing.
fn check(written: &str, printed: &str) {
    let source = comprehension(written);
    let config = FormatConfig::default();
    let formatted = format_source(&source, &config).unwrap();
    assert!(
        formatted.contains(&format!("<< {printed} ||")),
        "{written} should print as {printed}:\n{formatted}"
    );
    assert_eq!(
        discriminant(&parsed_body(&source)),
        discriminant(&parsed_body(&formatted)),
        "{written} changed meaning:\n{formatted}"
    );
    assert_eq!(formatted, format_source(&formatted, &config).unwrap());
}

#[test]
fn call_bodies_keep_their_parentheses() {
    check("(erlang:error(boom))", "(erlang:error(boom))");
    check("(?MODULE:id(X))", "(?MODULE:id(X))");
    check("(id(1))", "(id(1))");

    // Leave an invalid call as written rather than silently fixing its syntax.
    let source = comprehension("id(1)");
    assert_eq!(
        format_source(&source, &FormatConfig::default()).unwrap(),
        source
    );
}

#[test]
fn bodies_otp_rejects_bare_get_parentheses() {
    for body in [
        "-1",
        "+1",
        "-1.5",
        "-123456789012345678901234567890",
        "-X",
        "not X",
        "X + 1",
        "X = 1",
        "self() ! X",
        "catch X",
        "#{a => X}",
        "#r{a = X}",
        "#r.a",
    ] {
        check(&format!("({body})"), &format!("({body})"));
    }
}

#[test]
fn bodies_valid_bare_keep_how_they_were_written() {
    for body in [
        "1", "1.5", "$a", "a", "\"s\"", "[]", "[X]", "{X}", "fun id/1", "?M",
    ] {
        check(body, body);
        check(&format!("({body})"), &format!("({body})"));
    }
}

#[test]
fn binary_and_variable_bodies_stay_bare() {
    for body in ["X", "<<X>>", "<<X, 1>>", "<< <<Y>> || Y <- [X] >>"] {
        check(body, body);
        check(&format!("({body})"), body);
    }
}

#[test]
fn a_parenthesis_in_a_leading_comment_is_not_a_parenthesis() {
    let source = format!("{HEADER}f(X) -> << % note (\n    1 || _ <- [a] >>.\n");
    let formatted = format_source(&source, &FormatConfig::default()).unwrap();
    assert!(
        formatted.contains("1 ||") && !formatted.contains("(1)"),
        "{formatted}"
    );
}

#[test]
fn bare_non_call_bodies_otp_rejects_are_left_as_written() {
    for body in ["-1", "+1", "#{a => X}", "#r{a = X}", "#r.a"] {
        let source = comprehension(body);
        assert_eq!(
            format_source(&source, &FormatConfig::default()).unwrap(),
            source
        );
    }
}

// OTP rejects these bodies, so the formatter has no valid form to print and
// must not delete the size, the type or the call.
#[test]
fn a_body_written_as_a_segment_is_left_as_written() {
    for body in ["X:16", "X/binary", "erlang:error(boom)", "X, X"] {
        let source = comprehension(body);
        assert_eq!(
            format_source(&source, &FormatConfig::default()).unwrap(),
            source
        );
    }
}

// erlc accepts a macro that is never used, whatever its body is.
#[test]
fn an_unused_macro_keeps_a_body_written_as_a_segment() {
    let source = "-module(t).\n-define(U(E), << E:8 || _ <- [a] >>).\n";
    assert_eq!(
        format_source(source, &FormatConfig::default()).unwrap(),
        source
    );
}
