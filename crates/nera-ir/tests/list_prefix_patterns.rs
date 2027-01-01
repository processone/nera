#[cfg(target_env = "msvc")]
#[path = "../../nera-runtime/tests/support/msvc_metadata.rs"]
mod msvc_test_metadata;

use nera_ir::{
    ir::IrModule,
    lower::{IrBuilder, LowerError},
};
use nera_syntax::{ast::AtomId, parser::Parser};

fn lower(source: &str) -> Result<IrModule, LowerError> {
    let mut parser = Parser::new(source);
    let parsed = parser.parse_module();
    assert!(parsed.errors.is_empty(), "{source}: {:?}", parsed.errors);
    let (ir, _) = IrBuilder::lower_module(
        &parsed.module,
        AtomId(u32::MAX),
        AtomId(u32::MAX - 1),
        AtomId(u32::MAX - 2),
        parser.atom_names(),
        None,
    )?;
    Ok(ir)
}

#[test]
fn lowers_literal_prefixes_otp_29_accepts() {
    for prefix in ["[$a]", r#"[$a, 98 | "c"]"#, "[]", r#""ab""#] {
        let source = format!("-module(strip_prefix). strip({prefix} ++ Tail) -> Tail.");
        let result = lower(&source);
        assert!(result.is_ok(), "{prefix}: {:?}", result.err());
    }
}

#[test]
fn rejects_prefixes_otp_29_disallows() {
    for (prefix, invalid) in [
        ("[tag]", "tag"),
        ("[Head]", "Head"),
        ("[97 | Other]", "Other"),
        ("[-1]", "-1"),
        ("[1 + 2]", "1 + 2"),
        ("([97] ++ [98])", "[97] ++ [98]"),
        ("Prefix", "Prefix"),
    ] {
        let source = format!("-module(strip_prefix). strip({prefix} ++ Tail) -> Tail.");
        assert_illegal_pattern(&source, invalid);
    }
}

#[test]
fn rejects_non_scalar_binary_pattern_values_instead_of_compiling_subpatterns() {
    // OTP rejects each segment value even when its nested prefix or record
    // would be a valid pattern on its own.
    for value in [r#""a" ++ _Tail"#, "{[$a] ++ _Tail}", "#tag{}"] {
        let source =
            format!("-module(strip_prefix). -record(tag, {{}}). strip(<<({value}):8>>) -> ok.");
        assert_illegal_pattern(&source, value);
    }
}

fn assert_illegal_pattern(source: &str, invalid: &str) {
    assert!(
        matches!(lower(source), Err(LowerError::InvalidPattern(ref message, Some(span)))
            if message == "illegal pattern" && &source[span.start..span.end] == invalid),
        "expected an illegal pattern error on {invalid} in {source}"
    );
}
