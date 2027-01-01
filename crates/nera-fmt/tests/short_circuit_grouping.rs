#[cfg(target_env = "msvc")]
#[path = "../../nera-runtime/tests/support/msvc_metadata.rs"]
mod msvc_test_metadata;

use nera_fmt::{config::FormatConfig, format_source};

fn assert_grouping(cases: &[(&str, &str)]) {
    for (expression, expected) in cases {
        let source = format!("f(A, B, C, D) -> {expression}.\n");
        let expected = format!("f(A, B, C, D) -> {expected}.\n");
        let formatted = format_source(&source, &FormatConfig::default()).unwrap();
        assert_eq!(formatted, expected, "{expression}");
    }
}

// OTP groups bare short-circuit chains on the right, but explicit left
// groups (including left operands inside a chain) must survive formatting.
#[test]
fn andalso_grouping_matches_otp() {
    assert_grouping(&[
        ("(A andalso B) andalso C", "(A andalso B) andalso C"),
        ("A andalso B andalso C", "A andalso B andalso C"),
        ("A andalso (B andalso C)", "A andalso B andalso C"),
        (
            "A andalso ((B andalso C) andalso D)",
            "A andalso (B andalso C) andalso D",
        ),
    ]);
}

#[test]
fn orelse_grouping_matches_otp() {
    assert_grouping(&[
        ("(A orelse B) orelse C", "(A orelse B) orelse C"),
        ("A orelse B orelse C", "A orelse B orelse C"),
        ("A orelse (B orelse C)", "A orelse B orelse C"),
        (
            "A orelse ((B orelse C) orelse D)",
            "A orelse (B orelse C) orelse D",
        ),
    ]);
}
