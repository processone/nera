use std::path::Path;

use nera_syntax::{ast::Expr, lexer::Lexer, parser::Parser, preproc::Preprocessor};

#[test]
fn roster_sql_marker_matches_otp_29_query_records() {
    let source = concat!(
        "-module(sql_roster_probe).\n",
        "-compile({parse_transform, ejabberd_sql_pt}).\n",
        "-define(SQL(S), sql__mark_(S)).\n",
        "-export([query/2]).\n",
        "query(LUser, LServer) -> ?SQL(\"select @(version)s from roster_version where username = %(LUser)s and %(LServer)H\").\n",
    );
    let mut preproc = Preprocessor::new(source, Path::new("sql_roster_probe.erl"));
    let tokens = preproc.process(Lexer::lex_all(source).unwrap()).unwrap();
    let combined = preproc.take_combined_source();
    let mut parser = Parser::with_preprocessed(&combined, tokens, Default::default());
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &|_, _| false);
    let Expr::Case(_, clauses, _) = &module.functions[0].clauses[0].body[0] else {
        panic!("expected a schema check")
    };
    assert_eq!(clauses.len(), 2);
    for (clause, expected_hash, parameter_count) in clauses
        .iter()
        .zip(["Q117795104", "Q101054048"])
        .zip([2, 1])
        .map(|((a, b), c)| (a, b, c))
    {
        let Expr::RecordCreate {
            record_name,
            fields,
            ..
        } = &clause.body[0]
        else {
            panic!("expected a query record")
        };
        assert_eq!(parser.resolve(*record_name), Some("sql_query"));
        let field = |name| {
            &fields
                .iter()
                .find(|field| field.field_name.and_then(|id| parser.resolve(id)) == Some(name))
                .unwrap()
                .value
        };
        let Expr::Binary(hash, _) = field("hash") else {
            panic!("expected a binary hash")
        };
        assert!(
            matches!(&hash[..], [segment] if matches!(&segment.value, Expr::String(value, _) if value == expected_hash))
        );
        let Expr::Fun(None, args, _) = field("args") else {
            panic!("expected an argument formatter")
        };
        let mut tail = &args[0].body[0];
        let mut count = 0;
        while let Expr::Cons(_, next, _) = tail {
            count += 1;
            tail = next;
        }
        assert!(matches!(tail, Expr::Nil(_)));
        assert_eq!(count, parameter_count);
        assert!(matches!(field("flags"), Expr::Integer(0, _)));
        let Expr::Tuple(loc, _) = field("loc") else {
            panic!("expected a source location")
        };
        assert!(
            matches!(&loc[..], [Expr::Atom(name, _), Expr::Tuple(position, _)] if parser.resolve(*name) == Some("sql_roster_probe") && matches!(&position[..], [Expr::Integer(5, _), Expr::Integer(31, _)]))
        );
    }
}
