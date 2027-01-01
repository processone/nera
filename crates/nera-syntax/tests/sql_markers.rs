#[cfg(target_env = "msvc")]
#[path = "../../nera-runtime/tests/support/msvc_metadata.rs"]
mod msvc_test_metadata;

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

#[test]
fn roster_boolean_result_matches_otp_29_query_record() {
    use nera_syntax::ast::CallTarget;
    let source = concat!(
        "-module(sql_typed_roster_probe).\n",
        "-compile({parse_transform, ejabberd_sql_pt}).\n",
        "-define(SQL(S), sql__mark_(S)).\n",
        "-export([query/2]).\n",
        "query(LUser, LServer) -> ?SQL(\"select @(username)s, @(jid)s, @(nick)s, @(subscription)s, @(approved)b, @(ask)s, @(askmessage)s, @(server)s, @(subscribe)s, @(type)s from rosterusers where username=%(LUser)s and %(LServer)H\").\n",
    );
    let mut preproc = Preprocessor::new(source, Path::new("sql_typed_roster_probe.erl"));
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
    for (clause, hash) in clauses.iter().zip(["Q29244623", "Q20543764"]) {
        let Expr::RecordCreate { fields, .. } = &clause.body[0] else {
            panic!("expected a query record")
        };
        let field = |name| {
            &fields
                .iter()
                .find(|field| field.field_name.and_then(|id| parser.resolve(id)) == Some(name))
                .unwrap()
                .value
        };
        let Expr::Binary(segments, _) = field("hash") else {
            panic!("expected a binary hash")
        };
        assert!(
            matches!(&segments[..], [segment] if matches!(&segment.value, Expr::String(value, _) if value == hash))
        );
        let Expr::Fun(None, formatter, _) = field("format_res") else {
            panic!("expected a result formatter")
        };
        let Expr::Tuple(values, _) = &formatter[0].body[0] else {
            panic!("expected result tuple")
        };
        assert_eq!(values.len(), 10);
        let Expr::Call(CallTarget::Remote(module, function), args, _) = &values[4] else {
            panic!("expected boolean conversion")
        };
        assert!(
            matches!(&**module, Expr::Atom(name, _) if parser.resolve(*name) == Some("ejabberd_sql"))
        );
        assert!(
            matches!(&**function, Expr::Atom(name, _) if parser.resolve(*name) == Some("to_bool"))
        );
        assert!(
            matches!(&args[..], [Expr::Variable(name, _)] if parser.resolve(*name) == Some("__V4"))
        );
    }
}

#[test]
fn last_activity_integer_result_matches_otp_29_query_record() {
    let source = concat!(
        "-module(sql_last_probe).\n",
        "-compile({parse_transform, ejabberd_sql_pt}).\n",
        "-define(SQL(S), sql__mark_(S)).\n",
        "-export([query/2]).\n",
        "query(LUser, LServer) -> ?SQL(\"select @(seconds)d, @(state)s from last where username=%(LUser)s and %(LServer)H\").\n",
    );
    let mut preproc = Preprocessor::new(source, Path::new("sql_last_probe.erl"));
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
    for (clause, hash) in clauses.iter().zip(["Q48810930", "Q102782797"]) {
        let Expr::RecordCreate { fields, .. } = &clause.body[0] else {
            panic!("expected a query record")
        };
        let field = |name| {
            &fields
                .iter()
                .find(|field| field.field_name.and_then(|id| parser.resolve(id)) == Some(name))
                .unwrap()
                .value
        };
        let Expr::Binary(segments, _) = field("hash") else {
            panic!("expected a binary hash")
        };
        assert!(
            matches!(&segments[..], [segment] if matches!(&segment.value, Expr::String(value, _) if value == hash))
        );
        let Expr::Fun(None, formatter, _) = field("format_res") else {
            panic!("expected a result formatter")
        };
        let Expr::Tuple(values, _) = &formatter[0].body[0] else {
            panic!("expected result tuple")
        };
        assert!(
            matches!(&values[..], [Expr::If(clauses, _), Expr::Variable(_, _)] if clauses.len() == 2)
        );
    }
}

#[test]
fn fast_auth_timestamp_results_match_otp_29_query_record() {
    use nera_syntax::ast::CallTarget;
    let source = concat!(
        "-module(sql_fast_auth_probe).\n",
        "-compile({parse_transform, ejabberd_sql_pt}).\n",
        "-define(SQL(S), sql__mark_(S)).\n",
        "-export([query/3]).\n",
        "query(LUser, UAs, LServer) -> ?SQL(\"select @(type)s, @(token)s, @(created_at)t, @(expires)t from auth_fast_tokens where username=%(LUser)s and ua=%(UAs)s and %(LServer)H\").\n",
    );
    let mut preproc = Preprocessor::new(source, Path::new("sql_fast_auth_probe.erl"));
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
    for (clause, hash) in clauses.iter().zip(["Q65378693", "Q122927802"]) {
        let Expr::RecordCreate { fields, .. } = &clause.body[0] else {
            panic!("expected a query record")
        };
        let field = |name| {
            &fields
                .iter()
                .find(|field| field.field_name.and_then(|id| parser.resolve(id)) == Some(name))
                .unwrap()
                .value
        };
        let Expr::Binary(segments, _) = field("hash") else {
            panic!("expected a binary hash")
        };
        assert!(
            matches!(&segments[..], [segment] if matches!(&segment.value, Expr::String(value, _) if value == hash))
        );
        let Expr::Fun(None, formatter, _) = field("format_res") else {
            panic!("expected a result formatter")
        };
        let Expr::Tuple(values, _) = &formatter[0].body[0] else {
            panic!("expected result tuple")
        };
        assert_eq!(values.len(), 4);
        for (index, value) in values.iter().enumerate().skip(2) {
            let Expr::Call(CallTarget::Remote(module, function), args, _) = value else {
                panic!("expected timestamp conversion")
            };
            assert!(
                matches!(&**module, Expr::Atom(name, _) if parser.resolve(*name) == Some("ejabberd_sql"))
            );
            assert!(
                matches!(&**function, Expr::Atom(name, _) if parser.resolve(*name) == Some("to_timestamp"))
            );
            assert!(
                matches!(&args[..], [Expr::Variable(name, _), Expr::Variable(db, _)] if parser.resolve(*name) == Some(&format!("__V{index}")) && parser.resolve(*db) == Some("__DbType"))
            );
        }
    }
}

#[test]
fn roster_insert_matches_otp_29_query_records() {
    use nera_syntax::ast::Pattern;
    let source = concat!(
        "-module(sql_insert_probe).\n",
        "-compile({parse_transform, ejabberd_sql_pt}).\n",
        "-define(SQL_INSERT(T, Fs), sql_insert__mark_(T, Fs)).\n",
        "-export([query/3]).\n",
        "query(LUser, LServer, Ver) -> ?SQL_INSERT(\"roster_version\", [\"username=%(LUser)s\", \"server_host=%(LServer)s\", \"version=%(Ver)s\"]).\n",
    );
    let mut preproc = Preprocessor::new(source, Path::new("sql_insert_probe.erl"));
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
    for (clause, hash, names) in clauses
        .iter()
        .zip(["Q8382854", "Q89394652"])
        .zip([vec!["__V2", "__V1", "__V0"], vec!["__V2", "__V0"]])
        .map(|((a, b), c)| (a, b, c))
    {
        let Expr::RecordCreate { fields, .. } = &clause.body[0] else {
            panic!("expected a query record")
        };
        let field = |name| {
            &fields
                .iter()
                .find(|field| field.field_name.and_then(|id| parser.resolve(id)) == Some(name))
                .unwrap()
                .value
        };
        let Expr::Binary(segments, _) = field("hash") else {
            panic!("expected a binary hash")
        };
        assert!(
            matches!(&segments[..], [segment] if matches!(&segment.value, Expr::String(value, _) if value == hash))
        );
        let Expr::Fun(None, formatter, _) = field("format_query") else {
            panic!("expected a query formatter")
        };
        let mut tail = &formatter[0].patterns[0];
        let mut variables = Vec::new();
        while let Pattern::Cons(head, next, _) = tail {
            let Pattern::Variable(name, _) = &**head else {
                panic!("expected a parameter")
            };
            variables.push(parser.resolve(*name).unwrap());
            tail = next;
        }
        assert!(matches!(tail, Pattern::Nil(_)));
        assert_eq!(variables, names);
        let Expr::Tuple(loc, _) = field("loc") else {
            panic!("expected location")
        };
        assert!(
            matches!(&loc[..], [_, Expr::Tuple(position, _)] if matches!(&position[..], [Expr::Integer(5, _), Expr::Integer(62, _)]))
        );
    }
}

#[test]
fn roster_upsert_backends_match_otp_29_query_records() {
    fn hashes(expr: &Expr, parser: &Parser<'_>, output: &mut Vec<String>) {
        match expr {
            Expr::Case(value, clauses, _) => {
                hashes(value, parser, output);
                for clause in clauses {
                    for item in &clause.body {
                        hashes(item, parser, output);
                    }
                }
            }
            Expr::Fun(_, clauses, _) => {
                for clause in clauses {
                    for item in &clause.body {
                        hashes(item, parser, output);
                    }
                }
            }
            Expr::Call(_, args, _) => {
                for arg in args {
                    hashes(arg, parser, output);
                }
            }
            Expr::RecordCreate { fields, .. } => {
                let hash = fields
                    .iter()
                    .find(|field| {
                        field.field_name.and_then(|id| parser.resolve(id)) == Some("hash")
                    })
                    .unwrap();
                let Expr::Binary(segments, _) = &hash.value else {
                    panic!("expected a query hash")
                };
                let [segment] = &segments[..] else {
                    panic!("expected one hash segment")
                };
                let Expr::String(value, _) = &segment.value else {
                    panic!("expected a literal hash")
                };
                output.push(value.clone());
            }
            _ => (),
        }
    }
    let source = concat!(
        "-module(sql_upsert_probe).\n",
        "-compile({parse_transform, ejabberd_sql_pt}).\n",
        "-define(SQL_UPSERT_MARK, sql_upsert__mark_).\n",
        "-export([query/3]).\n",
        "query(LUser, LServer, Version) -> ?SQL_UPSERT_MARK(\"roster_version\", [\"!username=%(LUser)s\", \"!server_host=%(LServer)s\", \"version=%(Version)s\"]).\n",
    );
    let mut preproc = Preprocessor::new(source, Path::new("sql_upsert_probe.erl"));
    let tokens = preproc.process(Lexer::lex_all(source).unwrap()).unwrap();
    let combined = preproc.take_combined_source();
    let mut parser = Parser::with_preprocessed(&combined, tokens, Default::default());
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &|_, _| false);
    let body = &module.functions[0].clauses[0].body[0];
    let Expr::Case(_, schemas, _) = body else {
        panic!("expected a schema check")
    };
    for schema in schemas {
        let Expr::Fun(None, branches, _) = &schema.body[0] else {
            panic!("expected backend dispatch")
        };
        assert_eq!(branches.len(), 5);
        assert!(branches[0].guard.is_some() && branches[1].guard.is_some());
        assert!(branches[2..].iter().all(|branch| branch.guard.is_none()));
    }
    let mut found = Vec::new();
    hashes(body, &parser, &mut found);
    assert_eq!(
        found,
        [
            "Q35157715",
            "Q84645260",
            "Q91586212",
            "Q85140566",
            "Q36798349",
            "Q80039865",
            "Q36798349",
            "Q85140566",
            "Q89607198",
            "Q126711189",
            "Q60056977",
            "Q79242538",
            "Q25138982",
            "Q81311450",
            "Q25138982",
            "Q79242538",
        ]
    );
}

#[test]
fn pubsub_like_escape_matches_otp_29_query_record() {
    use nera_syntax::ast::CallTarget;
    let source = concat!(
        "-module(sql_escape_probe).\n",
        "-compile({parse_transform, ejabberd_sql_pt}).\n",
        "-define(SQL(S), sql__mark_(S)).\n",
        "-export([query/3]).\n",
        "query(Host, Service, Pattern) -> ?SQL(\"DELETE FROM pubsub_node where host=%(Host)s or host=%(Service)s or host like %(Pattern)s %ESCAPE\").\n",
    );
    let mut preproc = Preprocessor::new(source, Path::new("sql_escape_probe.erl"));
    let tokens = preproc.process(Lexer::lex_all(source).unwrap()).unwrap();
    let combined = preproc.take_combined_source();
    let mut parser = Parser::with_preprocessed(&combined, tokens, Default::default());
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &|_, _| false);
    let Expr::RecordCreate { fields, .. } = &module.functions[0].clauses[0].body[0] else {
        panic!("expected a query record")
    };
    let field = |name| {
        &fields
            .iter()
            .find(|field| field.field_name.and_then(|id| parser.resolve(id)) == Some(name))
            .unwrap()
            .value
    };
    let Expr::Binary(segments, _) = field("hash") else {
        panic!("expected a binary hash")
    };
    assert!(
        matches!(&segments[..], [segment] if matches!(&segment.value, Expr::String(value, _) if value == "Q61544528"))
    );
    let Expr::Fun(None, formatter, _) = field("args") else {
        panic!("expected an argument formatter")
    };
    let mut tail = &formatter[0].body[0];
    let mut values = Vec::new();
    while let Expr::Cons(head, next, _) = tail {
        values.push(&**head);
        tail = next;
    }
    assert!(matches!(tail, Expr::Nil(_)));
    assert_eq!(values.len(), 4);
    let Expr::Call(CallTarget::Expr(access), args, _) = values[3] else {
        panic!("expected the escape call")
    };
    assert!(args.is_empty());
    assert!(
        matches!(&**access, Expr::RecordAccess { field_name, .. } if parser.resolve(*field_name) == Some("like_escape"))
    );
}

#[test]
fn invite_timestamp_query_and_insert_match_otp_29_backends() {
    use nera_syntax::ast::CallTarget;
    let source = concat!(
        "-module(sql_time_probe).\n",
        "-compile({parse_transform, ejabberd_sql_pt}).\n",
        "-define(SQL(S), sql__mark_(S)).\n",
        "-define(SQL_INSERT(T, F), sql_insert__mark_(T, F)).\n",
        "query(NOW) -> ?SQL(\"DELETE FROM invite_token WHERE expires < %(NOW)t\").\n",
        "insert(LUser, Timestamp) -> ?SQL_INSERT(\"muc_room\", [\"username=%(LUser)s\", \"created_at=%(Timestamp)t\"]).\n",
    );
    let mut preproc = Preprocessor::new(source, Path::new("sql_time_probe.erl"));
    let tokens = preproc.process(Lexer::lex_all(source).unwrap()).unwrap();
    let combined = preproc.take_combined_source();
    let mut parser = Parser::with_preprocessed(&combined, tokens, Default::default());
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &|_, _| false);
    for (function, hash) in module.functions.iter().zip(["Q33349618", "Q100522808"]) {
        let mut tail = &function.clauses[0].body[0];
        for (backend, postgres) in [("pgsql", true), ("any", false)] {
            let Expr::Cons(entry, next, _) = tail else {
                panic!("expected a backend list")
            };
            let Expr::Tuple(pair, _) = &**entry else {
                panic!("expected a backend tuple")
            };
            assert!(
                matches!(&pair[0], Expr::Atom(name, _) if parser.resolve(*name) == Some(backend))
            );
            let Expr::RecordCreate { fields, .. } = &pair[1] else {
                panic!("expected a query record")
            };
            let field = |name| {
                &fields
                    .iter()
                    .find(|field| field.field_name.and_then(|id| parser.resolve(id)) == Some(name))
                    .unwrap()
                    .value
            };
            assert!(
                matches!(field("hash"), Expr::Binary(segments, _) if matches!(&segments[..], [segment] if matches!(&segment.value, Expr::String(value, _) if value == hash)))
            );
            let Expr::Fun(None, args, _) = field("args") else {
                panic!("expected arguments")
            };
            let mut args_tail = &args[0].body[0];
            let mut last = None;
            while let Expr::Cons(value, next, _) = args_tail {
                last = Some(&**value);
                args_tail = next;
            }
            assert!(
                matches!(last, Some(Expr::Call(CallTarget::Expr(access), _, _)) if matches!(&**access, Expr::RecordAccess { field_name, .. } if parser.resolve(*field_name) == Some("timestamp")))
            );
            let Expr::Fun(None, formatter, _) = field("format_query") else {
                panic!("expected formatter")
            };
            let mut chunks = &formatter[0].body[0];
            let mut strings = Vec::new();
            while let Expr::Cons(value, next, _) = chunks {
                if let Expr::Binary(segments, _) = &**value {
                    if let [segment] = &segments[..] {
                        if let Expr::String(value, _) = &segment.value {
                            strings.push(value.as_str());
                        }
                    }
                }
                chunks = next;
            }
            assert_eq!(strings.contains(&"to_timestamp("), postgres);
            assert_eq!(strings.contains(&", 'YYYY-MM-DD HH24:MI:SS')"), postgres);
            tail = next;
        }
        assert!(matches!(tail, Expr::Nil(_)));
    }
}

#[test]
fn timestamp_upsert_wraps_postgresql_parameters_as_otp_29() {
    let source = concat!(
        "-module(sql_time_probe).\n",
        "-compile({parse_transform, ejabberd_sql_pt}).\n",
        "-define(SQL_UPSERT(T, F), sql_upsert__mark_(T, F)).\n",
        "upsert(Token, ExpiresT) -> ?SQL_UPSERT(\"invite_token\", [\"!token=%(Token)s\", \"expires=%(ExpiresT)t\"]).\n",
    );
    let mut preproc = Preprocessor::new(source, Path::new("sql_time_probe.erl"));
    let tokens = preproc.process(Lexer::lex_all(source).unwrap()).unwrap();
    let combined = preproc.take_combined_source();
    let mut parser = Parser::with_preprocessed(&combined, tokens, Default::default());
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &|_, _| false);
    let Expr::Fun(None, branches, _) = &module.functions[0].clauses[0].body[0] else {
        panic!("expected backend dispatch")
    };
    let Expr::Call(_, args, _) = &branches[0].body[0] else {
        panic!("expected PostgreSQL query")
    };
    let Expr::RecordCreate { fields, .. } = &args[0] else {
        panic!("expected a query record")
    };
    let field = |name| {
        &fields
            .iter()
            .find(|field| field.field_name.and_then(|id| parser.resolve(id)) == Some(name))
            .unwrap()
            .value
    };
    assert!(
        matches!(field("hash"), Expr::Binary(segments, _) if matches!(&segments[..], [segment] if matches!(&segment.value, Expr::String(value, _) if value == "Q81639366")))
    );
    let Expr::Fun(None, formatter, _) = field("format_query") else {
        panic!("expected formatter")
    };
    let mut tail = &formatter[0].body[0];
    let mut wrappers = 0;
    while let Expr::Cons(value, next, _) = tail {
        if matches!(&**value, Expr::Binary(segments, _) if matches!(&segments[..], [segment] if matches!(&segment.value, Expr::String(value, _) if value == "to_timestamp(")))
        {
            wrappers += 1;
        }
        tail = next;
    }
    assert_eq!(wrappers, 2);
}

#[test]
fn matching_users_list_query_matches_otp_29_backends() {
    use nera_syntax::ast::CallTarget;
    let source = concat!(
        "-module(sql_list_probe).\n",
        "-compile({parse_transform, ejabberd_sql_pt}).\n",
        "-define(SQL(S), sql__mark_(S)).\n",
        "-export([query/1]).\n",
        "query(LUsers) -> ?SQL(\"select @(distinct username)s from users where username in %(LUsers)ls\").\n",
    );
    let mut preproc = Preprocessor::new(source, Path::new("sql_list_probe.erl"));
    let tokens = preproc.process(Lexer::lex_all(source).unwrap()).unwrap();
    let combined = preproc.take_combined_source();
    let mut parser = Parser::with_preprocessed(&combined, tokens, Default::default());
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &|_, _| false);
    let mut tail = &module.functions[0].clauses[0].body[0];
    for (backend, hash, conversion, escape, text) in [
        (
            "pgsql",
            "Q21988805",
            "to_array",
            "in_array_string",
            "select distinct username from users where username = any(",
        ),
        (
            "any",
            "Q22969",
            "to_list",
            "string",
            "select distinct username from users where username in ",
        ),
    ] {
        let Expr::Cons(entry, next, _) = tail else {
            panic!("expected a backend list")
        };
        let Expr::Tuple(pair, _) = &**entry else {
            panic!("expected a backend tuple")
        };
        assert!(matches!(&pair[0], Expr::Atom(name, _) if parser.resolve(*name) == Some(backend)));
        let Expr::RecordCreate { fields, .. } = &pair[1] else {
            panic!("expected a query record")
        };
        let field = |name| {
            &fields
                .iter()
                .find(|field| field.field_name.and_then(|id| parser.resolve(id)) == Some(name))
                .unwrap()
                .value
        };
        assert!(
            matches!(field("hash"), Expr::Binary(segments, _) if matches!(&segments[..], [segment] if matches!(&segment.value, Expr::String(value, _) if value == hash)))
        );
        assert!(matches!(field("flags"), Expr::Integer(1, _)));
        let Expr::Fun(None, args, _) = field("args") else {
            panic!("expected argument formatter")
        };
        let Expr::Cons(call, _, _) = &args[0].body[0] else {
            panic!("expected argument")
        };
        assert!(
            matches!(&**call, Expr::Call(CallTarget::Remote(module, function), values, _) if matches!(&**module, Expr::Atom(name, _) if parser.resolve(*name) == Some("ejabberd_sql")) && matches!(&**function, Expr::Atom(name, _) if parser.resolve(*name) == Some(conversion)) && matches!(&values[0], Expr::RecordAccess { field_name, .. } if parser.resolve(*field_name) == Some(escape)))
        );
        let Expr::Fun(None, formatter, _) = field("format_query") else {
            panic!("expected query formatter")
        };
        let Expr::Cons(first, rest, _) = &formatter[0].body[0] else {
            panic!("expected SQL chunks")
        };
        assert!(
            matches!(&**first, Expr::Binary(segments, _) if matches!(&segments[..], [segment] if matches!(&segment.value, Expr::String(value, _) if value == text)))
        );
        let Expr::Cons(_, after_param, _) = &**rest else {
            panic!("expected parameter")
        };
        if backend == "pgsql" {
            assert!(
                matches!(&**after_param, Expr::Cons(value, _, _) if matches!(&**value, Expr::Binary(segments, _) if matches!(&segments[..], [segment] if matches!(&segment.value, Expr::String(value, _) if value == ")"))))
            );
        } else {
            assert!(matches!(&**after_param, Expr::Nil(_)));
        }
        tail = next;
    }
    assert!(matches!(tail, Expr::Nil(_)));
}

#[test]
fn integer_and_boolean_list_parameters_match_otp_29() {
    let source = concat!(
        "-module(sql_list_types).\n",
        "-compile({parse_transform, ejabberd_sql_pt}).\n",
        "-define(SQL(S), sql__mark_(S)).\n",
        "ids(IDs) -> ?SQL(\"select @(id)d from archive where id in %(IDs)ld\").\n",
        "flags(Flags) -> ?SQL(\"select @(active)b from accounts where active in %(Flags)lb\").\n",
    );
    let mut preproc = Preprocessor::new(source, Path::new("sql_list_types.erl"));
    let tokens = preproc.process(Lexer::lex_all(source).unwrap()).unwrap();
    let combined = preproc.take_combined_source();
    let mut parser = Parser::with_preprocessed(&combined, tokens, Default::default());
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &|_, _| false);
    for (function, hashes) in module
        .functions
        .iter()
        .zip([["Q77118287", "Q26824046"], ["Q2476405", "Q77087679"]])
    {
        let mut tail = &function.clauses[0].body[0];
        for hash in hashes {
            let Expr::Cons(entry, next, _) = tail else {
                panic!("expected a backend list")
            };
            let Expr::Tuple(pair, _) = &**entry else {
                panic!("expected a backend tuple")
            };
            let Expr::RecordCreate { fields, .. } = &pair[1] else {
                panic!("expected a query record")
            };
            let value = &fields
                .iter()
                .find(|field| field.field_name.and_then(|id| parser.resolve(id)) == Some("hash"))
                .unwrap()
                .value;
            assert!(
                matches!(value, Expr::Binary(segments, _) if matches!(&segments[..], [segment] if matches!(&segment.value, Expr::String(value, _) if value == hash)))
            );
            tail = next;
        }
        assert!(matches!(tail, Expr::Nil(_)));
    }
}
