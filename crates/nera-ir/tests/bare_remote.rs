#[cfg(target_env = "msvc")]
#[path = "../../nera-runtime/tests/support/msvc_metadata.rs"]
mod msvc_test_metadata;

use std::collections::HashMap;

use nera_ir::lower::{IrBuilder, LowerError};
use nera_syntax::{ast::AtomId, parser::Parser};

#[test]
fn untransformed_remote_expression_is_rejected() {
    let mut parser = Parser::new("-module(fxml_quote_probe). f() -> error:badarg.");
    let parsed = parser.parse_module();
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let names = (0..1000)
        .filter_map(|id| {
            parser
                .resolve(AtomId(id))
                .map(|name| (AtomId(id), name.to_owned()))
        })
        .collect::<HashMap<_, _>>();
    let result = IrBuilder::lower_module(
        &parsed.module,
        AtomId(1000),
        AtomId(1001),
        AtomId(1002),
        names,
        None,
    );
    assert!(
        matches!(result, Err(LowerError::Unsupported(message, Some(_))) if message == "bare remote expression outside a parse transform")
    );
}
