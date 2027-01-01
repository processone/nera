#[cfg(target_env = "msvc")]
#[path = "../../nera-runtime/tests/support/msvc_metadata.rs"]
mod msvc_test_metadata;

use nera_fmt::{config::FormatConfig, format_source};
use nera_syntax::{
    ast::{CallTarget, Expr},
    parser::Parser,
};

#[test]
fn generator_remote_expression_survives_formatting() {
    let source = "-module(fxml_quote_probe).\nf() -> ast__mark_(error:badarg).\n";
    let formatted = format_source(source, &FormatConfig::default()).unwrap();
    let mut parser = Parser::new(&formatted);
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let Expr::Call(CallTarget::Local(_, _), args, _) =
        &result.module.functions[0].clauses[0].body[0]
    else {
        panic!("expected marker call");
    };
    let Expr::Remote(module, function, _) = &args[0] else {
        panic!("expected remote expression");
    };
    assert!(matches!(module.as_ref(), Expr::Atom(id, _) if parser.resolve(*id) == Some("error")));
    assert!(
        matches!(function.as_ref(), Expr::Atom(id, _) if parser.resolve(*id) == Some("badarg"))
    );
    assert_eq!(
        format_source(&formatted, &FormatConfig::default()).unwrap(),
        formatted
    );
}
