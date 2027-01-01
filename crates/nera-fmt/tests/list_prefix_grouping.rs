#[cfg(target_env = "msvc")]
#[path = "../../nera-runtime/tests/support/msvc_metadata.rs"]
mod msvc_test_metadata;

use nera_fmt::{config::FormatConfig, format_source};

#[test]
fn otp_29_list_prefix_keeps_a_parenthesized_tail_alias() {
    // Without the parentheses, the alias matches the whole argument, not the tail.
    let source = "strip([$a]++(Rest=[_])) -> Rest.\n";
    assert_eq!(
        format_source(source, &FormatConfig::default()).unwrap(),
        "strip([$a] ++ (Rest = [_])) -> Rest.\n"
    );
}
