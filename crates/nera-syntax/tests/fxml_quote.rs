//! Unless otherwise noted, each expected term is the output of fast_xml's own
//! `fxml_gen_pt`, at the
//! commit pinned in `scripts/otp-coverage/corpus.txt`, for the same source
//! under OTP 29, written in `literal_form`'s notation.

use std::path::Path;

use nera_syntax::{ast::Expr, lexer::Lexer, parser::Parser, preproc::Preprocessor};

fn literal_form(expr: &Expr, parser: &Parser<'_>) -> String {
    match expr {
        Expr::Integer(value, _) => value.to_string(),
        Expr::BigInteger(digits, _) => digits.clone(),
        // Debug keeps the fraction of a whole float, as `~w` does: `0.0`, not `0`.
        Expr::Float(value, _) => format!("{value:?}"),
        Expr::String(value, _) => format!(
            "[{}]",
            value
                .chars()
                .map(|ch| (ch as u32).to_string())
                .collect::<Vec<_>>()
                .join(",")
        ),
        Expr::Atom(id, _) => parser.resolve(*id).unwrap().to_string(),
        Expr::Nil(_) => "[]".into(),
        Expr::Cons(_, _, _) => {
            let mut values = Vec::new();
            let mut tail = expr;
            while let Expr::Cons(head, next, _) = tail {
                values.push(literal_form(head, parser));
                tail = next;
            }
            assert!(
                matches!(tail, Expr::Nil(_)),
                "expected a proper literal list"
            );
            format!("[{}]", values.join(","))
        }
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

#[test]
fn fast_xml_quoted_lists_match_otp_29() {
    let source = concat!(
        "-module(fxml_lists_probe).\n",
        "-compile({parse_transform, fxml_gen_pt}).\n",
        "-export([items/0]).\n",
        "items() -> [ast__mark_([A]), ast__mark_([A|[]]), ast__mark_([A|[B]]), ast__mark_([A,B|C])].\n",
    );
    let mut parser = Parser::new(source);
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &|_, _| false);
    assert_eq!(
        literal_form(&module.functions[0].clauses[0].body[0], &parser),
        concat!(
        "[{tree,list,{attr,{4,24},[],none},{list,[{var,{4,25},A}],none}},",
        "{tree,list,{attr,{4,41},[],none},{list,[{var,{4,42},A}],none}},",
        "{tree,list,{attr,{4,61},[],none},{list,[{var,{4,62},A},{var,{4,65},B}],none}},",
        "{tree,list,{attr,{4,82},[],none},{list,[{var,{4,83},A},{var,{4,85},B}],{var,{4,87},C}}}]"
    )
    );
}

#[test]
fn fast_xml_antiquotation_matches_otp_29() {
    use nera_syntax::ast::CallTarget;
    let source = concat!(
        "-module(fxml_anti_probe).\n",
        "-compile({parse_transform, fxml_gen_pt}).\n",
        "-export([items/2]).\n",
        "items(InVar, Name) -> {ast__mark_('?InVar'), ast__mark_('?a(Name)'), ast__mark_('?@')}.\n",
        "a(Term) -> Term.\n",
    );
    let mut parser = Parser::new(source);
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &|_, _| false);
    let Expr::Tuple(items, _) = &module.functions[0].clauses[0].body[0] else {
        panic!("expected tuple");
    };
    assert!(matches!(&items[0], Expr::Variable(id, _) if parser.resolve(*id) == Some("InVar")));
    let Expr::Call(CallTarget::Local(name, _), args, _) = &items[1] else {
        panic!("expected antiquoted call");
    };
    assert_eq!(parser.resolve(*name), Some("a"));
    assert!(matches!(&args[..], [Expr::Variable(id, _)] if parser.resolve(*id) == Some("Name")));
    assert_eq!(literal_form(&items[2], &parser), "{atom,{4,81},?@}");
}

#[test]
fn fast_xml_calls_binaries_and_matches_match_otp_29() {
    let source = concat!(
        "-module(fxml_calls_probe).\n",
        "-compile({parse_transform, fxml_gen_pt}).\n",
        "-export([items/0]).\n",
        "items() -> [ast__mark_(get_mod(Name, XMLNS)), ast__mark_(Mod:do_decode(Name, XMLNS, El, Opts)), ast__mark_(XMLNS == <<>>), ast__mark_(XMLNS = get_attr(<<\"xmlns\">>, Attrs, TopXMLNS))].\n",
    );
    let mut parser = Parser::new(source);
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &|_, _| false);
    assert_eq!(literal_form(&module.functions[0].clauses[0].body[0], &parser), concat!(
        "[{tree,application,{attr,{4,24},[],none},{application,{atom,{4,24},get_mod},[{var,{4,32},Name},{var,{4,38},XMLNS}]}},",
        "{tree,application,{attr,{4,58},[],none},{application,{tree,module_qualifier,{attr,{4,61},[],none},{module_qualifier,{var,{4,58},Mod},{atom,{4,62},do_decode}}},[{var,{4,72},Name},{var,{4,78},XMLNS},{var,{4,85},El},{var,{4,89},Opts}]}},",
        "{tree,infix_expr,{attr,{4,114},[],none},{infix_expr,{tree,operator,{attr,{4,114},[],none},==},{var,{4,108},XMLNS},{tree,binary,{attr,{4,117},[],none},[]}}},",
        "{tree,match_expr,{attr,{4,135},[],none},{match_expr,{var,{4,135},XMLNS},{tree,application,{attr,{4,143},[],none},{application,{atom,{4,143},get_attr},[{tree,binary,{attr,{4,152},[],none},[{tree,binary_field,{attr,{4,154},[],none},{binary_field,{string,{4,154},[120,109,108,110,115]},[]}}]},{var,{4,165},Attrs},{var,{4,172},TopXMLNS}]}}}}]"
    ));
}

#[test]
fn fast_xml_case_and_fun_match_otp_29() {
    let source = concat!(
        "-module(fxml_control_probe).\n",
        "-compile({parse_transform, fxml_gen_pt}).\n",
        "-export([items/0]).\n",
        "items() -> [ast__mark_(case VLabel of none -> InVar; _ -> [{field,Res}|InVar] end), ast__mark_(fun({jid,_U,_S,_R}) -> [_U,_S,_R] end)].\n",
    );
    let mut parser = Parser::new(source);
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &|_, _| false);
    assert_eq!(literal_form(&module.functions[0].clauses[0].body[0], &parser), concat!(
        "[{tree,case_expr,{attr,{4,24},[],none},{case_expr,{var,{4,29},VLabel},[",
        "{tree,clause,{attr,{4,39},[],none},{clause,[{atom,{4,39},none}],none,[{var,{4,47},InVar}]}},",
        "{tree,clause,{attr,{4,54},[],none},{clause,[{var,{4,54},_}],none,[{tree,list,{attr,{4,59},[],none},{list,[{tree,tuple,{attr,{4,60},[],none},[{atom,{4,61},field},{var,{4,67},Res}]}],{var,{4,72},InVar}}}]}}]}},",
        "{tree,fun_expr,{attr,{4,96},[],none},[{tree,clause,{attr,{4,99},[],none},{clause,[{tree,tuple,{attr,{4,100},[],none},[{atom,{4,101},jid},{var,{4,105},_U},{var,{4,108},_S},{var,{4,111},_R}]}],none,[{tree,list,{attr,{4,119},[],none},{list,[{var,{4,120},_U},{var,{4,123},_S},{var,{4,126},_R}],none}}]}}]}]"
    ));
}

#[test]
fn fast_xml_try_catch_matches_otp_29() {
    let source = concat!(
        "-module(fxml_try_probe).\n",
        "-compile({parse_transform, fxml_gen_pt}).\n",
        "-export([items/0]).\n",
        "items() -> ast__mark_(try decode(El) of JSON -> encode_json(JSON) catch _:_ -> [<<\"XmlString\">>, fxml:element_to_binary(El)] end).\n",
    );
    let mut parser = Parser::new(source);
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &|_, _| false);
    assert_eq!(literal_form(&module.functions[0].clauses[0].body[0], &parser), concat!(
        "{tree,try_expr,{attr,{4,23},[],none},{try_expr,",
        "[{tree,application,{attr,{4,27},[],none},{application,{atom,{4,27},decode},[{var,{4,34},El}]}}],",
        "[{tree,clause,{attr,{4,41},[],none},{clause,[{var,{4,41},JSON}],none,[{tree,application,{attr,{4,49},[],none},{application,{atom,{4,49},encode_json},[{var,{4,61},JSON}]}}]}}],",
        "[{tree,clause,{attr,{4,73},[],none},{clause,[{tree,class_qualifier,{attr,0,[],none},{class_qualifier,{var,{4,73},_},{var,{4,75},_},{var,{4,75},_}}}],none,",
        "[{tree,list,{attr,{4,80},[],none},{list,[{tree,binary,{attr,{4,81},[],none},[{tree,binary_field,{attr,{4,83},[],none},{binary_field,{string,{4,83},[88,109,108,83,116,114,105,110,103]},[]}}]},",
        "{tree,application,{attr,{4,98},[],none},{application,{tree,module_qualifier,{attr,{4,102},[],none},{module_qualifier,{atom,{4,98},fxml},{atom,{4,103},element_to_binary}}},[{var,{4,121},El}]}}],none}}]}}],[]}}"
    ));
}

#[test]
fn fast_xml_catch_classes_match_otp_29() {
    let source = concat!(
        "-module(fxml_catch_probe).\n",
        "-compile({parse_transform, fxml_gen_pt}).\n",
        "-export([items/0]).\n",
        "items() -> [ast__mark_(try f() catch Reason -> Reason end), ast__mark_(try f() catch error:Reason:Stack -> Stack end)].\n",
    );
    let mut parser = Parser::new(source);
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &|_, _| false);
    assert_eq!(literal_form(&module.functions[0].clauses[0].body[0], &parser), concat!(
        "[{tree,try_expr,{attr,{4,24},[],none},{try_expr,[{tree,application,{attr,{4,28},[],none},{application,{atom,{4,28},f},[]}}],[],",
        "[{tree,clause,{attr,{4,38},[],none},{clause,[{var,{4,38},Reason}],none,[{var,{4,48},Reason}]}}],[]}},",
        "{tree,try_expr,{attr,{4,72},[],none},{try_expr,[{tree,application,{attr,{4,76},[],none},{application,{atom,{4,76},f},[]}}],[],",
        "[{tree,clause,{attr,{4,86},[],none},{clause,[{tree,class_qualifier,{attr,0,[],none},{class_qualifier,{atom,{4,86},error},{var,{4,92},Reason},{var,{4,99},Stack}}}],none,[{var,{4,108},Stack}]}}],[]}}]"
    ));
}

#[test]
fn fast_xml_guard_alternatives_match_otp_29() {
    let source = concat!(
        "-module(fxml_guard_probe).\n",
        "-compile({parse_transform, fxml_gen_pt}).\n",
        "-export([items/0]).\n",
        "items() -> ast__mark_(fun(X) when is_atom(X), X =/= none; X =:= ok -> X end).\n",
    );
    let mut parser = Parser::new(source);
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &|_, _| false);
    assert_eq!(literal_form(&module.functions[0].clauses[0].body[0], &parser), concat!(
        "{tree,fun_expr,{attr,{4,23},[],none},[{tree,clause,{attr,{4,26},[],none},{clause,[{var,{4,27},X}],",
        "{tree,disjunction,{attr,0,[],none},[{tree,conjunction,{attr,0,[],none},[{tree,application,{attr,{4,35},[],none},{application,{atom,{4,35},is_atom},[{var,{4,43},X}]}},",
        "{tree,infix_expr,{attr,{4,49},[],none},{infix_expr,{tree,operator,{attr,{4,49},[],none},=/=},{var,{4,47},X},{atom,{4,53},none}}}]},",
        "{tree,conjunction,{attr,0,[],none},[{tree,infix_expr,{attr,{4,61},[],none},{infix_expr,{tree,operator,{attr,{4,61},[],none},=:=},{var,{4,59},X},{atom,{4,65},ok}}}]}]},",
        "[{var,{4,71},X}]}}]}"
    ));
}

#[test]
fn fast_xml_prefix_catch_block_and_send_match_otp_29() {
    let source = concat!(
        "-module(fxml_extra_probe).\n",
        "-compile({parse_transform, fxml_gen_pt}).\n",
        "-export([items/1, foo/1]).\n",
        "items(X) -> [ast__mark_(-X), ast__mark_(catch foo(X)), ast__mark_(begin foo(X), X end), ast__mark_(if X > 0 -> X; true -> 0 end), ast__mark_(receive {msg, M} -> M after 1000 -> timeout end), ast__mark_(X ! pong), ast__mark_(fun foo/1), ast__mark_(#{name => X})].\n",
        "foo(X) -> X.\n",
    );
    let mut parser = Parser::new(source);
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &|_, _| false);
    let Expr::Cons(prefix, rest, _) = &module.functions[0].clauses[0].body[0] else {
        panic!("expected a list")
    };
    assert_eq!(literal_form(prefix, &parser), "{tree,prefix_expr,{attr,{4,25},[],none},{prefix_expr,{tree,operator,{attr,{4,25},[],none},-},{var,{4,26},X}}}");
    let Expr::Cons(catch, rest, _) = &**rest else {
        panic!("expected catch")
    };
    assert_eq!(literal_form(catch, &parser), "{tree,catch_expr,{attr,{4,41},[],none},{tree,application,{attr,{4,47},[],none},{application,{atom,{4,47},foo},[{var,{4,51},X}]}}}");
    let Expr::Cons(block, rest, _) = &**rest else {
        panic!("expected block")
    };
    assert_eq!(literal_form(block, &parser), "{tree,block_expr,{attr,{4,67},[],none},[{tree,application,{attr,{4,73},[],none},{application,{atom,{4,73},foo},[{var,{4,77},X}]}},{var,{4,81},X}]}");
    let Expr::Cons(_, rest, _) = &**rest else {
        panic!("expected if")
    };
    let Expr::Cons(_, rest, _) = &**rest else {
        panic!("expected receive")
    };
    let Expr::Cons(send, _, _) = &**rest else {
        panic!("expected send")
    };
    assert_eq!(literal_form(send, &parser), "{tree,infix_expr,{attr,{4,205},[],none},{infix_expr,{tree,operator,{attr,{4,205},[],none},!},{var,{4,203},X},{atom,{4,207},pong}}}");
}

#[test]
fn fast_xml_if_and_receive_clauses_match_otp_29() {
    let source = concat!(
        "-module(fxml_receive_probe).\n",
        "-compile({parse_transform, fxml_gen_pt}).\n",
        "-export([items/0]).\n",
        "items() -> [ast__mark_(if X > 0 -> X; true -> 0 end), ast__mark_(receive {msg, M} -> M after 1000 -> timeout end), ast__mark_(receive stop -> ok end)].\n",
    );
    let mut parser = Parser::new(source);
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &|_, _| false);
    assert_eq!(literal_form(&module.functions[0].clauses[0].body[0], &parser), concat!(
        "[{tree,if_expr,{attr,{4,24},[],none},[{tree,clause,{attr,{4,27},[],none},{clause,[],{tree,disjunction,{attr,0,[],none},[{tree,conjunction,{attr,0,[],none},[{tree,infix_expr,{attr,{4,29},[],none},{infix_expr,{tree,operator,{attr,{4,29},[],none},>},{var,{4,27},X},{integer,{4,31},0}}}]}]},[{var,{4,36},X}]}},",
        "{tree,clause,{attr,{4,39},[],none},{clause,[],{tree,disjunction,{attr,0,[],none},[{tree,conjunction,{attr,0,[],none},[{atom,{4,39},true}]}]},[{integer,{4,47},0}]}}]},",
        "{tree,receive_expr,{attr,{4,66},[],none},{receive_expr,[{tree,clause,{attr,{4,74},[],none},{clause,[{tree,tuple,{attr,{4,74},[],none},[{atom,{4,75},msg},{var,{4,80},M}]}],none,[{var,{4,86},M}]}}],{integer,{4,94},1000},[{atom,{4,102},timeout}]}},",
        "{tree,receive_expr,{attr,{4,127},[],none},{receive_expr,[{tree,clause,{attr,{4,135},[],none},{clause,[{atom,{4,135},stop}],none,[{atom,{4,143},ok}]}}],none,[]}}]"
    ));
}

#[test]
fn fast_xml_map_construction_and_update_match_otp_29() {
    let source = concat!(
        "-module(fxml_maps_probe).\n",
        "-compile({parse_transform, fxml_gen_pt}).\n",
        "-export([items/1]).\n",
        "items(M) -> [ast__mark_(#{name => value, id => 7}), ast__mark_(M#{name := value, id => 7})].\n",
    );
    let mut parser = Parser::new(source);
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &|_, _| false);
    assert_eq!(literal_form(&module.functions[0].clauses[0].body[0], &parser), concat!(
        "[{tree,map_expr,{attr,{4,25},[],none},{map_expr,none,[{tree,map_field_assoc,{attr,{4,32},[],none},{map_field_assoc,{atom,{4,27},name},{atom,{4,35},value}}},{tree,map_field_assoc,{attr,{4,45},[],none},{map_field_assoc,{atom,{4,42},id},{integer,{4,48},7}}}]}},",
        "{tree,map_expr,{attr,{4,65},[],none},{map_expr,{var,{4,64},M},[{tree,map_field_exact,{attr,{4,72},[],none},{map_field_exact,{atom,{4,67},name},{atom,{4,75},value}}},{tree,map_field_assoc,{attr,{4,85},[],none},{map_field_assoc,{atom,{4,82},id},{integer,{4,88},7}}}]}}]"
    ));
}

#[test]
fn fast_xml_fun_references_match_otp_29() {
    let source = concat!(
        "-module(fxml_funref_probe).\n",
        "-compile({parse_transform, fxml_gen_pt}).\n",
        "-export([items/0]).\n",
        "items() -> [ast__mark_(fun foo/1), ast__mark_(fun lists:reverse/1), ast__mark_(fun Mod:Fun/Arity)].\n",
    );
    let mut parser = Parser::new(source);
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &|_, _| false);
    assert_eq!(literal_form(&module.functions[0].clauses[0].body[0], &parser), concat!(
        "[{tree,implicit_fun,{attr,{4,24},[],none},{tree,arity_qualifier,{attr,0,[],none},{arity_qualifier,{tree,atom,{attr,{4,24},[],none},foo},{tree,integer,{attr,{4,24},[],none},1}}}},",
        "{tree,implicit_fun,{attr,{4,47},[],none},{tree,module_qualifier,{attr,0,[],none},{module_qualifier,{atom,{4,51},lists},{tree,arity_qualifier,{attr,0,[],none},{arity_qualifier,{atom,{4,57},reverse},{integer,{4,65},1}}}}}},",
        "{tree,implicit_fun,{attr,{4,80},[],none},{tree,module_qualifier,{attr,0,[],none},{module_qualifier,{var,{4,84},Mod},{tree,arity_qualifier,{attr,0,[],none},{arity_qualifier,{var,{4,88},Fun},{var,{4,92},Arity}}}}}}]"
    ));
}

#[test]
fn fast_xml_typed_binary_segments_match_otp_29() {
    let source = concat!(
        "-module(fxml_binary_probe).\n",
        "-compile({parse_transform, fxml_gen_pt}).\n",
        "-export([items/0]).\n",
        "items() -> [ast__mark_(<<Value:16/integer-signed-big, Data/binary>>), ast__mark_(<<N:8/unit:2>>)].\n",
    );
    let mut parser = Parser::new(source);
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &|_, _| false);
    assert_eq!(literal_form(&module.functions[0].clauses[0].body[0], &parser), concat!(
        "[{tree,binary,{attr,{4,24},[],none},[{tree,binary_field,{attr,{4,26},[],none},{binary_field,{tree,size_qualifier,{attr,0,[],none},{size_qualifier,{var,{4,26},Value},{integer,{4,32},16}}},[{tree,atom,{attr,{4,26},[],none},integer},{tree,atom,{attr,{4,26},[],none},signed},{tree,atom,{attr,{4,26},[],none},big}]}},",
        "{tree,binary_field,{attr,{4,55},[],none},{binary_field,{var,{4,55},Data},[{tree,atom,{attr,{4,55},[],none},binary}]}}]},",
        "{tree,binary,{attr,{4,82},[],none},[{tree,binary_field,{attr,{4,84},[],none},{binary_field,{tree,size_qualifier,{attr,0,[],none},{size_qualifier,{var,{4,84},N},{integer,{4,86},8}}},[{tree,size_qualifier,{attr,{4,84},[],none},{size_qualifier,{tree,atom,{attr,0,[],none},unit},{tree,integer,{attr,0,[],none},2}}}]}}]}]"
    ));
}

#[test]
fn fast_xml_binary_aliases_and_sized_patterns_match_otp_29() {
    let source = concat!(
        "-module(fxml_bits_probe).\n",
        "-compile({parse_transform, fxml_gen_pt}).\n",
        "-export([items/0]).\n",
        "items() -> [ast__mark_(<<A/bits, B/bitstring, C/bytes>>), ast__mark_(case B of <<X:16/signed>> -> X end)].\n",
    );
    let mut parser = Parser::new(source);
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &|_, _| false);
    assert_eq!(literal_form(&module.functions[0].clauses[0].body[0], &parser), concat!(
        "[{tree,binary,{attr,{4,24},[],none},[{tree,binary_field,{attr,{4,26},[],none},{binary_field,{var,{4,26},A},[{tree,atom,{attr,{4,26},[],none},bits}]}},{tree,binary_field,{attr,{4,34},[],none},{binary_field,{var,{4,34},B},[{tree,atom,{attr,{4,34},[],none},bitstring}]}},{tree,binary_field,{attr,{4,47},[],none},{binary_field,{var,{4,47},C},[{tree,atom,{attr,{4,47},[],none},bytes}]}}]},",
        "{tree,case_expr,{attr,{4,70},[],none},{case_expr,{var,{4,75},B},[{tree,clause,{attr,{4,80},[],none},{clause,[{tree,binary,{attr,{4,80},[],none},[{tree,binary_field,{attr,{4,82},[],none},{binary_field,{tree,size_qualifier,{attr,0,[],none},{size_qualifier,{var,{4,82},X},{integer,{4,84},16}}},[{tree,atom,{attr,{4,82},[],none},signed}]}}]}],none,[{var,{4,99},X}]}}]}}]"
    ));
}

#[test]
fn fast_xml_record_forms_match_otp_29() {
    let source = concat!(
        "-module(fxml_records_probe).\n",
        "-compile({parse_transform, fxml_gen_pt}).\n",
        "-export([items/1]).\n",
        "-record(user, {name, age}).\n",
        "items(R) -> [ast__mark_(#user{name = Alice}), ast__mark_(R#user{age = Age}), ast__mark_(R#user.name), ast__mark_(#user.age), ast__mark_(case R of #user{name = N} -> N end)].\n",
    );
    let mut parser = Parser::new(source);
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &|_, _| false);
    assert_eq!(literal_form(&module.functions[0].clauses[0].body[0], &parser), concat!(
        "[{tree,record_expr,{attr,{5,25},[],none},{record_expr,none,{tree,atom,{attr,{5,25},[],none},user},[{tree,record_field,{attr,{5,31},[],none},{record_field,{atom,{5,31},name},{var,{5,38},Alice}}}]}},",
        "{tree,record_expr,{attr,{5,59},[],none},{record_expr,{var,{5,58},R},{tree,atom,{attr,{5,59},[],none},user},[{tree,record_field,{attr,{5,65},[],none},{record_field,{atom,{5,65},age},{var,{5,71},Age}}}]}},",
        "{tree,record_access,{attr,{5,90},[],none},{record_access,{var,{5,89},R},{tree,atom,{attr,{5,90},[],none},user},{atom,{5,96},name}}},",
        "{tree,record_index_expr,{attr,{5,114},[],none},{record_index_expr,{tree,atom,{attr,{5,114},[],none},user},{atom,{5,120},age}}},",
        "{tree,case_expr,{attr,{5,137},[],none},{case_expr,{var,{5,142},R},[{tree,clause,{attr,{5,147},[],none},{clause,[{tree,record_expr,{attr,{5,147},[],none},{record_expr,none,{tree,atom,{attr,{5,147},[],none},user},[{tree,record_field,{attr,{5,153},[],none},{record_field,{atom,{5,153},name},{var,{5,160},N}}}]}}],none,[{var,{5,166},N}]}}]}}]"
    ));
}

#[test]
fn fast_xml_list_and_binary_comprehensions_match_otp_29() {
    let source = concat!(
        "-module(fxml_comp_probe).\n",
        "-compile({parse_transform, fxml_gen_pt}).\n",
        "-export([items/0]).\n",
        "items() -> [ast__mark_([X || X <- List, X > 0]), ast__mark_(<< <<X>> || <<X>> <= Data >>), ast__mark_([X || X <:- List])].\n",
    );
    let mut parser = Parser::new(source);
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &|_, _| false);
    assert_eq!(literal_form(&module.functions[0].clauses[0].body[0], &parser), concat!(
        "[{tree,list_comp,{attr,{4,24},[],none},{list_comp,{var,{4,25},X},[{tree,generator,{attr,{4,32},[],none},{generator,{var,{4,30},X},{var,{4,35},List}}},{tree,infix_expr,{attr,{4,43},[],none},{infix_expr,{tree,operator,{attr,{4,43},[],none},>},{var,{4,41},X},{integer,{4,45},0}}}]}},",
        "{tree,binary_comp,{attr,{4,61},[],none},{binary_comp,{tree,binary,{attr,{4,64},[],none},[{tree,binary_field,{attr,{4,66},[],none},{binary_field,{var,{4,66},X},[]}}]},[{tree,binary_generator,{attr,{4,79},[],none},{binary_generator,{tree,binary,{attr,{4,73},[],none},[{tree,binary_field,{attr,{4,75},[],none},{binary_field,{var,{4,75},X},[]}}]},{var,{4,82},Data}}}]}},",
        "{tree,list_comp,{attr,{4,103},[],none},{list_comp,{var,{4,104},X},[{tree,strict_generator,{attr,{4,111},[],none},{strict_generator,{var,{4,109},X},{var,{4,115},List}}}]}}]"
    ));
}

#[test]
fn fast_xml_map_comprehension_matches_otp_29() {
    let source = concat!(
        "-module(fxml_mapcomp_probe).\n",
        "-compile({parse_transform, fxml_gen_pt}).\n",
        "-export([items/0]).\n",
        "items() -> ast__mark_(#{K => V || K := V <- Map}).\n",
    );
    let mut parser = Parser::new(source);
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &|_, _| false);
    assert_eq!(literal_form(&module.functions[0].clauses[0].body[0], &parser), "{tree,map_comp,{attr,{4,23},[],none},{map_comp,{tree,map_field_assoc,{attr,{4,27},[],none},{map_field_assoc,{var,{4,25},K},{var,{4,30},V}}},[{tree,map_generator,{attr,{4,42},[],none},{map_generator,{tree,map_field_exact,{attr,{4,37},[],none},{map_field_exact,{var,{4,35},K},{var,{4,40},V}}},{var,{4,45},Map}}}]}}");
}

#[test]
fn fast_xml_record_builtins_are_quoted_before_expansion_as_in_otp_29() {
    let source = concat!(
        "-module(fxml_record_bif_probe).\n",
        "-compile({parse_transform, fxml_gen_pt}).\n",
        "-export([items/0]).\n",
        "-record(user, {name, age}).\n",
        "items() -> [ast__mark_(is_record(Item, user)), ast__mark_(record_info(fields, user))].\n",
    );
    let mut parser = Parser::new(source);
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &|_, _| false);
    assert_eq!(literal_form(&module.functions[0].clauses[0].body[0], &parser), concat!(
        "[{tree,application,{attr,{5,24},[],none},{application,{atom,{5,24},is_record},[{var,{5,34},Item},{atom,{5,40},user}]}},",
        "{tree,application,{attr,{5,59},[],none},{application,{atom,{5,59},record_info},[{atom,{5,71},fields},{atom,{5,79},user}]}}]"
    ));
}

#[test]
fn fast_xml_named_fun_matches_otp_29() {
    let source = concat!(
        "-module(fxml_named_probe).\n",
        "-compile({parse_transform, fxml_gen_pt}).\n",
        "-export([items/0]).\n",
        "items() -> ast__mark_(fun Loop(0) -> done; Loop(N) -> Loop(N-1) end).\n",
    );
    let mut parser = Parser::new(source);
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &|_, _| false);
    assert_eq!(literal_form(&module.functions[0].clauses[0].body[0], &parser), concat!(
        "{tree,named_fun_expr,{attr,{4,23},[],none},{named_fun_expr,{tree,variable,{attr,{4,23},[],none},Loop},[",
        "{tree,clause,{attr,{4,27},[],none},{clause,[{integer,{4,32},0}],none,[{atom,{4,38},done}]}},",
        "{tree,clause,{attr,{4,44},[],none},{clause,[{var,{4,49},N}],none,[{tree,application,{attr,{4,55},[],none},{application,{var,{4,55},Loop},[{tree,infix_expr,{attr,{4,61},[],none},{infix_expr,{tree,operator,{attr,{4,61},[],none},-},{var,{4,60},N},{integer,{4,62},1}}}]}}]}}]}}"
    ));
}

#[test]
fn fast_xml_maybe_expression_matches_otp_29() {
    let source = concat!(
        "-module(fxml_maybe_probe).\n",
        "-compile({parse_transform, fxml_gen_pt}).\n",
        "-export([items/0]).\n",
        "items() -> ast__mark_(maybe {ok, Value} ?= fetch(), Value else Error -> Error end).\n",
    );
    let mut parser = Parser::new(source);
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &|_, _| false);
    assert_eq!(literal_form(&module.functions[0].clauses[0].body[0], &parser), concat!(
        "{tree,maybe_expr,{attr,{4,23},[],none},{maybe_expr,[{tree,maybe_match_expr,{attr,{4,41},[],none},{maybe_match_expr,",
        "{tree,tuple,{attr,{4,29},[],none},[{atom,{4,30},ok},{var,{4,34},Value}]},{tree,application,{attr,{4,44},[],none},{application,{atom,{4,44},fetch},[]}}}},{var,{4,53},Value}],",
        "{tree,else_expr,{attr,{4,59},[],none},[{tree,clause,{attr,{4,64},[],none},{clause,[{var,{4,64},Error}],none,[{var,{4,73},Error}]}}]}}}"
    ));
}

#[test]
fn fast_xml_map_patterns_match_otp_29() {
    let source = concat!(
        "-module(fxml_mappat_probe).\n",
        "-compile({parse_transform, fxml_gen_pt}).\n",
        "-export([items/0]).\n",
        "items() -> [ast__mark_(case M of #{name := N, id := 7} -> N; #{} -> none end), ast__mark_(fun({ok, #{{a, b} := [H|_]}}) -> H end), ast__mark_(#{key := Value} = M), ast__mark_(#{key => Value} = M)].\n",
    );
    let mut parser = Parser::new(source);
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &|_, _| false);
    assert_eq!(literal_form(&module.functions[0].clauses[0].body[0], &parser), concat!(
        "[{tree,case_expr,{attr,{4,24},[],none},{case_expr,{var,{4,29},M},[",
        "{tree,clause,{attr,{4,34},[],none},{clause,[{tree,map_expr,{attr,{4,34},[],none},{map_expr,none,[{tree,map_field_exact,{attr,{4,41},[],none},{map_field_exact,{atom,{4,36},name},{var,{4,44},N}}},{tree,map_field_exact,{attr,{4,50},[],none},{map_field_exact,{atom,{4,47},id},{integer,{4,53},7}}}]}}],none,[{var,{4,59},N}]}},",
        "{tree,clause,{attr,{4,62},[],none},{clause,[{map,{4,62},[]}],none,[{atom,{4,69},none}]}}]}},",
        "{tree,fun_expr,{attr,{4,91},[],none},[{tree,clause,{attr,{4,94},[],none},{clause,[{tree,tuple,{attr,{4,95},[],none},[{atom,{4,96},ok},{tree,map_expr,{attr,{4,100},[],none},{map_expr,none,[{tree,map_field_exact,{attr,{4,109},[],none},{map_field_exact,{tree,tuple,{attr,{4,102},[],none},[{atom,{4,103},a},{atom,{4,106},b}]},{tree,list,{attr,{4,112},[],none},{list,[{var,{4,113},H}],{var,{4,115},_}}}}}]}}]}],none,[{var,{4,124},H}]}}]},",
        "{tree,match_expr,{attr,{4,143},[],none},{match_expr,{tree,map_expr,{attr,{4,143},[],none},{map_expr,none,[{tree,map_field_exact,{attr,{4,149},[],none},{map_field_exact,{atom,{4,145},key},{var,{4,152},Value}}}]}},{var,{4,161},M}}},",
        "{tree,match_expr,{attr,{4,176},[],none},{match_expr,{tree,map_expr,{attr,{4,176},[],none},{map_expr,none,[{tree,map_field_assoc,{attr,{4,182},[],none},{map_field_assoc,{atom,{4,178},key},{var,{4,185},Value}}}]}},{var,{4,194},M}}}]"
    ));
}

#[test]
fn fast_xml_string_concatenation_patterns_match_otp_29() {
    let source = concat!(
        "-module(fxml_concat_probe).\n",
        "-compile({parse_transform, fxml_gen_pt}).\n",
        "-export([items/0]).\n",
        "items() -> [ast__mark_(case S of \"xmlns:\" ++ Prefix -> Prefix end), ast__mark_(fun(\"a\" \"b\" ++ \"c\" ++ [C|_]) -> C end), ast__mark_(\"pre\" ++ Rest = S), ast__mark_([H] ++ Rest = S)].\n",
    );
    let mut parser = Parser::new(source);
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &|_, _| false);
    assert_eq!(literal_form(&module.functions[0].clauses[0].body[0], &parser), concat!(
        "[{tree,case_expr,{attr,{4,24},[],none},{case_expr,{var,{4,29},S},[{tree,clause,{attr,{4,34},[],none},{clause,[",
        "{tree,infix_expr,{attr,{4,43},[],none},{infix_expr,{tree,operator,{attr,{4,43},[],none},++},{string,{4,34},[120,109,108,110,115,58]},{var,{4,46},Prefix}}}],none,[{var,{4,56},Prefix}]}}]}},",
        "{tree,fun_expr,{attr,{4,80},[],none},[{tree,clause,{attr,{4,83},[],none},{clause,[",
        "{tree,infix_expr,{attr,{4,92},[],none},{infix_expr,{tree,operator,{attr,{4,92},[],none},++},{string,{4,84},[97,98]},",
        "{tree,infix_expr,{attr,{4,99},[],none},{infix_expr,{tree,operator,{attr,{4,99},[],none},++},{string,{4,95},[99]},{tree,list,{attr,{4,102},[],none},{list,[{var,{4,103},C}],{var,{4,105},_}}}}}}}],none,[{var,{4,112},C}]}}]},",
        "{tree,match_expr,{attr,{4,131},[],none},{match_expr,{tree,infix_expr,{attr,{4,137},[],none},{infix_expr,{tree,operator,{attr,{4,137},[],none},++},{string,{4,131},[112,114,101]},{var,{4,140},Rest}}},{var,{4,147},S}}},",
        "{tree,match_expr,{attr,{4,162},[],none},{match_expr,{tree,infix_expr,{attr,{4,166},[],none},{infix_expr,{tree,operator,{attr,{4,166},[],none},++},{tree,list,{attr,{4,162},[],none},{list,[{var,{4,163},H}],none}},{var,{4,169},Rest}}},{var,{4,176},S}}}]"
    ));
}

#[test]
fn fast_xml_empty_maps_and_tuples_stay_leaves_as_in_otp_29() {
    let source = concat!(
        "-module(fxml_empty_probe).\n",
        "-compile({parse_transform, fxml_gen_pt}).\n",
        "-export([items/1]).\n",
        "items(M) -> [ast__mark_(#{}), ast__mark_({}), ast__mark_(case M of {} -> M#{} end)].\n",
    );
    let mut parser = Parser::new(source);
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &|_, _| false);
    assert_eq!(literal_form(&module.functions[0].clauses[0].body[0], &parser), concat!(
        "[{map,{4,25},[]},{tuple,{4,42},[]},",
        "{tree,case_expr,{attr,{4,58},[],none},{case_expr,{var,{4,63},M},[{tree,clause,{attr,{4,68},[],none},{clause,[{tuple,{4,68},[]}],none,[{tree,map_expr,{attr,{4,75},[],none},{map_expr,{var,{4,74},M},[]}}]}}]}}]"
    ));
}

#[test]
fn fast_xml_character_literals_match_otp_29() {
    let source = concat!(
        "-module(fxml_chars_probe).\n",
        "-compile({parse_transform, fxml_gen_pt}).\n",
        "-define(AST(E), ast__mark_(E)).\n",
        "-define(LETTER, $a).\n",
        "-export([forms/0]).\n",
        "forms() ->\n",
        "    [?AST({?LETTER, 97, $\\n, $é, -$a, +$a}),\n",
        "     ?AST($a = Subject),\n",
        "     ?AST(fun(-$a) -> negative; ($\\n) -> newline end),\n",
        "     ?AST(+ +$a = Counter)].\n",
    );
    let mut preproc = Preprocessor::new(source, Path::new("fxml_chars_probe.erl"));
    let tokens = preproc.process(Lexer::lex_all(source).unwrap()).unwrap();
    let combined = preproc.take_combined_source();
    let mut parser = Parser::with_preprocessed(&combined, tokens, Default::default());
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &|_, _| false);
    assert_eq!(literal_form(&module.functions[0].clauses[0].body[0], &parser), concat!(
        "[{tree,tuple,{attr,{7,11},[],none},[{char,{7,13},97},{integer,{7,21},97},{char,{7,25},10},{char,{7,30},233},",
        "{tree,prefix_expr,{attr,{7,34},[],none},{prefix_expr,{tree,operator,{attr,{7,34},[],none},-},{char,{7,35},97}}},",
        "{tree,prefix_expr,{attr,{7,39},[],none},{prefix_expr,{tree,operator,{attr,{7,39},[],none},+},{char,{7,40},97}}}]},",
        "{tree,match_expr,{attr,{8,11},[],none},{match_expr,{char,{8,11},97},{var,{8,16},Subject}}},",
        "{tree,fun_expr,{attr,{9,11},[],none},[{tree,clause,{attr,{9,14},[],none},{clause,[",
        "{tree,prefix_expr,{attr,{9,15},[],none},{prefix_expr,{tree,operator,{attr,{9,15},[],none},-},{char,{9,16},97}}}],none,[{atom,{9,23},negative}]}},",
        "{tree,clause,{attr,{9,33},[],none},{clause,[{char,{9,34},10}],none,[{atom,{9,42},newline}]}}]},",
        "{tree,match_expr,{attr,{10,11},[],none},{match_expr,",
        "{tree,prefix_expr,{attr,{10,11},[],none},{prefix_expr,{tree,operator,{attr,{10,11},[],none},+},",
        "{tree,prefix_expr,{attr,{10,13},[],none},{prefix_expr,{tree,operator,{attr,{10,13},[],none},+},{char,{10,14},97}}}}},{var,{10,19},Counter}}}]"
    ));
}

/// erl_parse keeps a sign written before a number as a prefix operator over
/// the unsigned number, in expressions and patterns alike.
#[test]
fn fast_xml_signed_numbers_match_otp_29() {
    let source = concat!(
        "-module(fxml_signed_probe).\n",
        "-compile({parse_transform, fxml_gen_pt}).\n",
        "-define(AST(E), ast__mark_(E)).\n",
        "-export([forms/0]).\n",
        "forms() ->\n",
        "    [?AST({-1, +1, -1.5, +2.5, - 7, +(4), -0.0}),\n",
        "     ?AST(- -1), ?AST(+ +1), ?AST(+(-1)), ?AST(-(+2)),\n",
        "     ?AST(-123456789012345678901234567890), ?AST(-9223372036854775808),\n",
        "     ?AST(fun(-1) -> negative; (+1) -> positive; (-2.5) -> float end),\n",
        "     ?AST(-1 = Subject), ?AST(<<-1:8>>)].\n",
    );
    let mut preproc = Preprocessor::new(source, Path::new("fxml_signed_probe.erl"));
    let tokens = preproc.process(Lexer::lex_all(source).unwrap()).unwrap();
    let combined = preproc.take_combined_source();
    let mut parser = Parser::with_preprocessed(&combined, tokens, Default::default());
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &|_, _| false);
    assert_eq!(literal_form(&module.functions[0].clauses[0].body[0], &parser), concat!(
        "[{tree,tuple,{attr,{6,11},[],none},[",
        "{tree,prefix_expr,{attr,{6,12},[],none},{prefix_expr,{tree,operator,{attr,{6,12},[],none},-},{integer,{6,13},1}}},",
        "{tree,prefix_expr,{attr,{6,16},[],none},{prefix_expr,{tree,operator,{attr,{6,16},[],none},+},{integer,{6,17},1}}},",
        "{tree,prefix_expr,{attr,{6,20},[],none},{prefix_expr,{tree,operator,{attr,{6,20},[],none},-},{float,{6,21},1.5}}},",
        "{tree,prefix_expr,{attr,{6,26},[],none},{prefix_expr,{tree,operator,{attr,{6,26},[],none},+},{float,{6,27},2.5}}},",
        "{tree,prefix_expr,{attr,{6,32},[],none},{prefix_expr,{tree,operator,{attr,{6,32},[],none},-},{integer,{6,34},7}}},",
        "{tree,prefix_expr,{attr,{6,37},[],none},{prefix_expr,{tree,operator,{attr,{6,37},[],none},+},{integer,{6,39},4}}},",
        "{tree,prefix_expr,{attr,{6,43},[],none},{prefix_expr,{tree,operator,{attr,{6,43},[],none},-},{float,{6,44},0.0}}}]},",
        "{tree,prefix_expr,{attr,{7,11},[],none},{prefix_expr,{tree,operator,{attr,{7,11},[],none},-},",
        "{tree,prefix_expr,{attr,{7,13},[],none},{prefix_expr,{tree,operator,{attr,{7,13},[],none},-},{integer,{7,14},1}}}}},",
        "{tree,prefix_expr,{attr,{7,23},[],none},{prefix_expr,{tree,operator,{attr,{7,23},[],none},+},",
        "{tree,prefix_expr,{attr,{7,25},[],none},{prefix_expr,{tree,operator,{attr,{7,25},[],none},+},{integer,{7,26},1}}}}},",
        "{tree,prefix_expr,{attr,{7,35},[],none},{prefix_expr,{tree,operator,{attr,{7,35},[],none},+},",
        "{tree,prefix_expr,{attr,{7,37},[],none},{prefix_expr,{tree,operator,{attr,{7,37},[],none},-},{integer,{7,38},1}}}}},",
        "{tree,prefix_expr,{attr,{7,48},[],none},{prefix_expr,{tree,operator,{attr,{7,48},[],none},-},",
        "{tree,prefix_expr,{attr,{7,50},[],none},{prefix_expr,{tree,operator,{attr,{7,50},[],none},+},{integer,{7,51},2}}}}},",
        "{tree,prefix_expr,{attr,{8,11},[],none},{prefix_expr,{tree,operator,{attr,{8,11},[],none},-},{integer,{8,12},123456789012345678901234567890}}},",
        "{tree,prefix_expr,{attr,{8,50},[],none},{prefix_expr,{tree,operator,{attr,{8,50},[],none},-},{integer,{8,51},9223372036854775808}}},",
        "{tree,fun_expr,{attr,{9,11},[],none},[",
        "{tree,clause,{attr,{9,14},[],none},{clause,[{tree,prefix_expr,{attr,{9,15},[],none},{prefix_expr,{tree,operator,{attr,{9,15},[],none},-},{integer,{9,16},1}}}],none,[{atom,{9,22},negative}]}},",
        "{tree,clause,{attr,{9,32},[],none},{clause,[{tree,prefix_expr,{attr,{9,33},[],none},{prefix_expr,{tree,operator,{attr,{9,33},[],none},+},{integer,{9,34},1}}}],none,[{atom,{9,40},positive}]}},",
        "{tree,clause,{attr,{9,50},[],none},{clause,[{tree,prefix_expr,{attr,{9,51},[],none},{prefix_expr,{tree,operator,{attr,{9,51},[],none},-},{float,{9,52},2.5}}}],none,[{atom,{9,60},float}]}}]},",
        "{tree,match_expr,{attr,{10,11},[],none},{match_expr,",
        "{tree,prefix_expr,{attr,{10,11},[],none},{prefix_expr,{tree,operator,{attr,{10,11},[],none},-},{integer,{10,12},1}}},{var,{10,16},Subject}}},",
        "{tree,binary,{attr,{10,31},[],none},[{tree,binary_field,{attr,{10,33},[],none},{binary_field,{tree,size_qualifier,{attr,0,[],none},{size_qualifier,",
        "{tree,prefix_expr,{attr,{10,33},[],none},{prefix_expr,{tree,operator,{attr,{10,33},[],none},-},{integer,{10,34},1}}},{integer,{10,36},8}}},[]}}]}]"
    ));
}

#[test]
fn fast_xml_arithmetic_patterns_match_otp_29() {
    let source = concat!(
        "-module(fxml_arithmetic_probe).\n",
        "-compile({parse_transform, fxml_gen_pt}).\n",
        "-define(ONE, 1).\n",
        "quoted() -> ast__mark_(fun(1 + 2) -> three end).\n",
        "nested() -> ast__mark_(fun({(2 * (3 + 4) - 5 - 1), -$a + 1.5, ?ONE + ?ONE}) -> ok end).\n",
        "case_pattern(X) -> ast__mark_(case X of (1 bsl 4) -> ok end).\n",
        "binary() -> ast__mark_(fun(<<(?ONE + 2):8/integer>>) -> ok end).\n",
    );
    let mut preproc = Preprocessor::new(source, Path::new("fxml_arithmetic_probe.erl"));
    let tokens = preproc.process(Lexer::lex_all(source).unwrap()).unwrap();
    let combined = preproc.take_combined_source();
    let mut parser = Parser::with_preprocessed(&combined, tokens, Default::default());
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &|_, _| false);
    let quote = |i: usize| literal_form(&module.functions[i].clauses[0].body[0], &parser);
    // OTP 29 epp (column annotations enabled), then erl_syntax_lib:map/2.
    assert_eq!(quote(0), concat!(
        "{tree,fun_expr,{attr,{4,24},[],none},[{tree,clause,{attr,{4,27},[],none},{clause,[",
        "{tree,infix_expr,{attr,{4,30},[],none},{infix_expr,{tree,operator,{attr,{4,30},[],none},+},{integer,{4,28},1},{integer,{4,32},2}}}],none,[{atom,{4,38},three}]}}]}"
    ));
    assert_eq!(quote(1), concat!(
        "{tree,fun_expr,{attr,{5,24},[],none},[{tree,clause,{attr,{5,27},[],none},{clause,[{tree,tuple,{attr,{5,28},[],none},[",
        "{tree,infix_expr,{attr,{5,46},[],none},{infix_expr,{tree,operator,{attr,{5,46},[],none},-},",
        "{tree,infix_expr,{attr,{5,42},[],none},{infix_expr,{tree,operator,{attr,{5,42},[],none},-},",
        "{tree,infix_expr,{attr,{5,32},[],none},{infix_expr,{tree,operator,{attr,{5,32},[],none},*},{integer,{5,30},2},",
        "{tree,infix_expr,{attr,{5,37},[],none},{infix_expr,{tree,operator,{attr,{5,37},[],none},+},{integer,{5,35},3},{integer,{5,39},4}}}}},{integer,{5,44},5}}},{integer,{5,48},1}}},",
        "{tree,infix_expr,{attr,{5,56},[],none},{infix_expr,{tree,operator,{attr,{5,56},[],none},+},",
        "{tree,prefix_expr,{attr,{5,52},[],none},{prefix_expr,{tree,operator,{attr,{5,52},[],none},-},{char,{5,53},97}}},{float,{5,58},1.5}}},",
        "{tree,infix_expr,{attr,{5,68},[],none},{infix_expr,{tree,operator,{attr,{5,68},[],none},+},{integer,{5,64},1},{integer,{5,71},1}}}]}],none,[{atom,{5,80},ok}]}}]}"
    ));
    assert_eq!(quote(2), concat!(
        "{tree,case_expr,{attr,{6,31},[],none},{case_expr,{var,{6,36},X},[{tree,clause,{attr,{6,42},[],none},{clause,[",
        "{tree,infix_expr,{attr,{6,44},[],none},{infix_expr,{tree,operator,{attr,{6,44},[],none},bsl},{integer,{6,42},1},{integer,{6,48},4}}}],none,[{atom,{6,54},ok}]}}]}}"
    ));
    assert_eq!(quote(3), concat!(
        "{tree,fun_expr,{attr,{7,24},[],none},[{tree,clause,{attr,{7,27},[],none},{clause,[{tree,binary,{attr,{7,28},[],none},[",
        "{tree,binary_field,{attr,{7,32},[],none},{binary_field,{tree,size_qualifier,{attr,0,[],none},{size_qualifier,",
        "{tree,infix_expr,{attr,{7,36},[],none},{infix_expr,{tree,operator,{attr,{7,36},[],none},+},{integer,{7,32},1},{integer,{7,38},2}}},{integer,{7,41},8}}},",
        "[{tree,atom,{attr,{7,32},[],none},integer}]}}]}],none,[{atom,{7,57},ok}]}}]}"
    ));
}

/// epp moves a macro's body to the macro name at each use.
#[test]
fn fast_xml_macro_bodies_match_otp_29() {
    let source = concat!(
        "-module(fxml_bodies_probe).\n",
        "-compile({parse_transform, fxml_gen_pt}).\n",
        "-define(AST(E), ast__mark_(E)).\n",
        "-define(ATOM, 'an atom').\n",
        "-define(INT, 97).\n",
        "-define(FLOAT, 1.5).\n",
        "-define(STR, \"ab\").\n",
        "-define(VAR, Value).\n",
        "-define(TAGGED(X), {tagged, X, [1, Rest]}).\n",
        "-export([forms/0]).\n",
        "forms() ->\n",
        "    [?AST({?ATOM, ?INT, ?FLOAT, ?STR, ?VAR, -?INT}), ?AST(?INT),\n",
        "     ?AST(?TAGGED({x, ?INT})),\n",
        "     ?AST(fun(?VAR, ?INT, ?STR) -> ?ATOM(?FLOAT) end),\n",
        "     ?AST(M#{?ATOM := ?INT}), ?AST(?INT)].\n",
    );
    let mut preproc = Preprocessor::new(source, Path::new("fxml_bodies_probe.erl"));
    let tokens = preproc.process(Lexer::lex_all(source).unwrap()).unwrap();
    let combined = preproc.take_combined_source();
    let mut parser = Parser::with_preprocessed(&combined, tokens, Default::default());
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &|_, _| false);
    assert_eq!(literal_form(&module.functions[0].clauses[0].body[0], &parser), concat!(
        "[{tree,tuple,{attr,{12,11},[],none},[{atom,{12,13},an atom},{integer,{12,20},97},{float,{12,26},1.5},{string,{12,34},[97,98]},{var,{12,40},Value},{tree,prefix_expr,{attr,{12,45},[],none},{prefix_expr,{tree,operator,{attr,{12,45},[],none},-},{integer,{12,47},97}}}]},",
        "{integer,{12,60},97},",
        "{tree,tuple,{attr,{13,12},[],none},[{atom,{13,12},tagged},{tree,tuple,{attr,{13,19},[],none},[{atom,{13,20},x},{integer,{13,24},97}]},{tree,list,{attr,{13,27},[],none},{list,[{integer,{13,27},1},{var,{13,27},Rest}],none}}]},",
        "{tree,fun_expr,{attr,{14,11},[],none},[{tree,clause,{attr,{14,14},[],none},{clause,[{var,{14,16},Value},{integer,{14,22},97},{string,{14,28},[97,98]}],none,[{tree,application,{attr,{14,37},[],none},{application,{atom,{14,37},an atom},[{float,{14,43},1.5}]}}]}}]},",
        "{tree,map_expr,{attr,{15,12},[],none},{map_expr,{var,{15,11},M},[{tree,map_field_exact,{attr,{15,20},[],none},{map_field_exact,{atom,{15,15},an atom},{integer,{15,24},97}}}]}},",
        "{integer,{15,37},97}]"
    ));
}

#[test]
fn fast_xml_signed_patterns_match_otp_29() {
    let source = concat!(
        "-module(fxml_signed_patterns_probe).\n",
        "-compile({parse_transform, fxml_gen_pt}).\n",
        "clauses(X) -> ast__mark_(case X of - -1 -> a; -(2) -> b; -(1 + 2) -> c; - -1 * -(3) -> d end).\n",
        "binary() -> ast__mark_(fun(<<-(2):8, -(1 + 2):8>>) -> ok end).\n",
        "match(X) -> ast__mark_(-(2) = X).\n",
    );
    let mut parser = Parser::new(source);
    let result = parser.parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &|_, _| false);
    let quote = |i: usize| literal_form(&module.functions[i].clauses[0].body[0], &parser);
    // OTP 29 epp (column annotations enabled), then erl_syntax_lib:map/2.
    assert_eq!(quote(0), concat!(
        "{tree,case_expr,{attr,{3,26},[],none},{case_expr,{var,{3,31},X},[",
        "{tree,clause,{attr,{3,36},[],none},{clause,[",
        "{tree,prefix_expr,{attr,{3,36},[],none},{prefix_expr,{tree,operator,{attr,{3,36},[],none},-},",
        "{tree,prefix_expr,{attr,{3,38},[],none},{prefix_expr,{tree,operator,{attr,{3,38},[],none},-},{integer,{3,39},1}}}}}],none,[{atom,{3,44},a}]}},",
        "{tree,clause,{attr,{3,47},[],none},{clause,[",
        "{tree,prefix_expr,{attr,{3,47},[],none},{prefix_expr,{tree,operator,{attr,{3,47},[],none},-},{integer,{3,49},2}}}],none,[{atom,{3,55},b}]}},",
        "{tree,clause,{attr,{3,58},[],none},{clause,[",
        "{tree,prefix_expr,{attr,{3,58},[],none},{prefix_expr,{tree,operator,{attr,{3,58},[],none},-},{tree,infix_expr,{attr,{3,62},[],none},{infix_expr,{tree,operator,{attr,{3,62},[],none},+},{integer,{3,60},1},{integer,{3,64},2}}}}}],none,[{atom,{3,70},c}]}},",
        "{tree,clause,{attr,{3,73},[],none},{clause,[{tree,infix_expr,{attr,{3,78},[],none},{infix_expr,{tree,operator,{attr,{3,78},[],none},*},",
        "{tree,prefix_expr,{attr,{3,73},[],none},{prefix_expr,{tree,operator,{attr,{3,73},[],none},-},",
        "{tree,prefix_expr,{attr,{3,75},[],none},{prefix_expr,{tree,operator,{attr,{3,75},[],none},-},{integer,{3,76},1}}}}},",
        "{tree,prefix_expr,{attr,{3,80},[],none},{prefix_expr,{tree,operator,{attr,{3,80},[],none},-},{integer,{3,82},3}}}}}],none,[{atom,{3,88},d}]}}]}}"
    ));
    assert_eq!(quote(1), concat!(
        "{tree,fun_expr,{attr,{4,24},[],none},[",
        "{tree,clause,{attr,{4,27},[],none},{clause,[{tree,binary,{attr,{4,28},[],none},[{tree,binary_field,{attr,{4,30},[],none},{binary_field,{tree,size_qualifier,{attr,0,[],none},{size_qualifier,",
        "{tree,prefix_expr,{attr,{4,30},[],none},{prefix_expr,{tree,operator,{attr,{4,30},[],none},-},{integer,{4,32},2}}},{integer,{4,35},8}}},[]}},{tree,binary_field,{attr,{4,38},[],none},{binary_field,{tree,size_qualifier,{attr,0,[],none},{size_qualifier,",
        "{tree,prefix_expr,{attr,{4,38},[],none},{prefix_expr,{tree,operator,{attr,{4,38},[],none},-},{tree,infix_expr,{attr,{4,42},[],none},{infix_expr,{tree,operator,{attr,{4,42},[],none},+},{integer,{4,40},1},{integer,{4,44},2}}}}},{integer,{4,47},8}}},[]}}]}],none,[{atom,{4,55},ok}]}}]}"
    ));
    assert_eq!(quote(2), concat!(
        "{tree,match_expr,{attr,{5,24},[],none},{match_expr,",
        "{tree,prefix_expr,{attr,{5,24},[],none},{prefix_expr,{tree,operator,{attr,{5,24},[],none},-},{integer,{5,26},2}}},{var,{5,31},X}}}"
    ));
}
