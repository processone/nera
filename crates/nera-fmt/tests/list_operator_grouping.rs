#[cfg(target_env = "msvc")]
#[path = "../../nera-runtime/tests/support/msvc_metadata.rs"]
mod msvc_test_metadata;

use nera_fmt::{config::FormatConfig, format_source};

fn assert_formatted(expression: &str, expected: &str) {
    let source = format!("f(A,B,C) -> {expression}.\n");
    let formatted = format_source(&source, &FormatConfig::default()).unwrap();
    assert_eq!(formatted, format!("f(A, B, C) -> {expected}.\n"));
}

// Erlang's list operators share a right-associative precedence level, so
// dropping a left operand's parentheses changes the parsed tree.
#[test]
fn left_grouped_list_operators_keep_parentheses() {
    for expression in [
        "(A ++ B) ++ C",
        "(A ++ B) -- C",
        "(A -- B) ++ C",
        "(A -- B) -- C",
    ] {
        assert_formatted(expression, expression);
    }
}

#[test]
fn right_grouped_list_operators_print_without_parentheses() {
    for (expression, expected) in [
        ("A ++ (B ++ C)", "A ++ B ++ C"),
        ("A ++ (B -- C)", "A ++ B -- C"),
        ("A -- (B ++ C)", "A -- B ++ C"),
        ("A -- (B -- C)", "A -- B -- C"),
    ] {
        assert_formatted(expression, expected);
    }
}
