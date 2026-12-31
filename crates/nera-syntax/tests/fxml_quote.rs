use std::path::Path;

use nera_syntax::{ast::Expr, lexer::Lexer, parser::Parser, preproc::Preprocessor};

fn literal_form(expr: &Expr, parser: &Parser<'_>) -> String {
    match expr {
        Expr::Integer(value, _) => value.to_string(),
        Expr::Atom(id, _) => parser.resolve(*id).unwrap().to_string(),
        Expr::Nil(_) => "[]".into(),
        Expr::Tuple(items, _) => format!(
            "{{{}}}",
            items
                .iter()
                .map(|item| literal_form(item, parser))
                .collect::<Vec<_>>()
                .join(",")
        ),
        _ => panic!("expected a literal term: {expr:?}"),
    }
}

#[test]
fn fast_xml_quoted_remote_and_wildcard_match_otp_29() {
    let source = concat!(
        "-module(fxml_quote_probe).\n",
        "-compile({parse_transform, fxml_gen_pt}).\n",
        "-export([bare/0, wildcard/0]).\n",
        "bare() -> ast__mark_(error:badarg).\n",
        "wildcard() -> ast__mark_(_).\n",
    );
    let mut parser = Parser::new(source);
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &|_, _| false);
    assert_eq!(literal_form(&module.functions[0].clauses[0].body[0], &parser),
        "{tree,module_qualifier,{attr,{4,27},[],none},{module_qualifier,{atom,{4,22},error},{atom,{4,28},badarg}}}");
    assert_eq!(
        literal_form(&module.functions[1].clauses[0].body[0], &parser),
        "{var,{5,26},_}"
    );
}

#[test]
fn fast_xml_macro_keeps_otp_argument_locations() {
    let source = concat!(
        "-module(fxml_inline_probe).\n",
        "-compile({parse_transform, fxml_gen_pt}).\n",
        "-define(AST_MARK, ast__mark_).\n",
        "-define(AST(Code), ?AST_MARK(Code)).\n",
        "-export([bare/0, wildcard/0]).\n",
        "bare() -> ?AST(error:badarg).\n",
        "wildcard() -> ?AST(_).\n",
    );
    let mut preproc = Preprocessor::new(source, Path::new("fxml_inline_probe.erl"));
    let tokens = preproc.process(Lexer::lex_all(source).unwrap()).unwrap();
    let combined = preproc.take_combined_source();
    let mut parser = Parser::with_preprocessed(&combined, tokens, Default::default());
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &|_, _| false);
    assert_eq!(literal_form(&module.functions[0].clauses[0].body[0], &parser),
        "{tree,module_qualifier,{attr,{6,21},[],none},{module_qualifier,{atom,{6,16},error},{atom,{6,22},badarg}}}");
    assert_eq!(
        literal_form(&module.functions[1].clauses[0].body[0], &parser),
        "{var,{7,20},_}"
    );
}
