#[cfg(target_env = "msvc")]
#[path = "../../nera-runtime/tests/support/msvc_metadata.rs"]
mod msvc_test_metadata;

use nera_ir::lower::{IrBuilder, LowerError};
use nera_syntax::{ast::AtomId, parser::Parser};

#[test]
fn otp_29_rejects_nonliteral_elements_and_invalid_list_prefixes() {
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
        let mut parser = Parser::new(&source);
        let parsed = parser.parse_module();
        assert!(parsed.errors.is_empty(), "{prefix}: {:?}", parsed.errors);
        let result = IrBuilder::lower_module(
            &parsed.module,
            AtomId(u32::MAX),
            AtomId(u32::MAX - 1),
            AtomId(u32::MAX - 2),
            parser.atom_names(),
            None,
        );
        assert!(
            matches!(result, Err(LowerError::InvalidPattern(ref message, Some(span)))
                if message == "illegal pattern" && &source[span.start..span.end] == invalid),
            "expected an illegal pattern error on {invalid} in {prefix}"
        );
    }
}
