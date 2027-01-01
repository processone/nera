use nera_syntax::{
    ast::{CallTarget, Expr},
    lexer::Lexer,
    parser::Parser,
    preproc::Preprocessor,
};

// NERA-939: releasing a parsed catalogue must not recurse once per entry.
#[test]
fn drop_long_list_on_two_mib_stack() {
    let entries = 20_000;
    let catalogue = (0..entries)
        .map(|id| format!("{{field_{id}, {id}}}"))
        .collect::<Vec<_>>()
        .join(", ");
    let source = format!("-module(catalogue). fields() -> [{catalogue}].");
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(move || {
            let parsed = Parser::new(&source).parse_module();
            assert!(!parsed.has_errors(), "{:?}", parsed.errors);
            assert_eq!(
                parsed.module.functions[0].clauses[0].body[0]
                    .list_parts()
                    .count(),
                entries + 1
            );
            drop(parsed);
        })
        .unwrap()
        .join()
        .unwrap();
}

// NERA-939: PropEr's transform must find the native types throughout a list.
#[test]
fn rewrite_long_type_list_on_two_mib_stack() {
    let entries = 4096;
    let types = std::iter::repeat_n("integer()", entries)
        .collect::<Vec<_>>()
        .join(", ");
    let source = format!(
        "-module(packet_prop). -compile({{parse_transform, proper_transformer}}). prop() -> proper:forall([{types}], fun is_list/1)."
    );
    std::thread::Builder::new().stack_size(2 * 1024 * 1024).spawn(move || {
        let mut parser = Parser::new(&source);
        let mut parsed = parser.parse_module();
        assert!(!parsed.has_errors(), "{:?}", parsed.errors);
        parser.apply_parse_transforms(&mut parsed.module, &|_, _| false);
        let Expr::Call(_, args, _) = &parsed.module.functions[0].clauses[0].body[0] else {
            panic!("expected proper:forall call");
        };
        let mut parts = args[0].list_parts();
        for part in parts.by_ref().take(entries) {
            let Expr::Call(CallTarget::Remote(_, name), args, _) = part else {
                panic!("expected rewritten native type call");
            };
            assert!(matches!(name.as_ref(), Expr::Atom(id, _) if parser.resolve(*id) == Some("native_type")));
            assert!(matches!(&args[1], Expr::String(text, _) if text == "integer()"));
        }
        assert!(matches!(parts.next(), Some(Expr::Nil(_))));
        assert!(parts.next().is_none());
    }).unwrap().join().unwrap();
}

// A generated feature condition reaches the first available release and skips
// the unsupported remainder without growing the preprocessor's thread stack.
#[test]
fn evaluate_long_preprocessor_condition_on_two_mib_stack() {
    let unavailable = "?OTP_RELEASE == 0 orelse ".repeat(32_768);
    let source = format!(
        "-module(version_gate).
         -if({unavailable}(true andalso ?OTP_RELEASE >= 25) orelse unavailable()).
         protocol() -> modern.
         -else.
         protocol() -> legacy.
         -endif."
    );
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(move || {
            let mut preproc = Preprocessor::new(&source, std::path::Path::new("version_gate.erl"));
            preproc.set_otp_release(29);
            let tokens = preproc.process(Lexer::lex_all(&source).unwrap()).unwrap();
            let combined = preproc.take_combined_source();
            let mut parser = Parser::with_preprocessed(&combined, tokens, Default::default());
            let parsed = parser.parse_module();
            assert!(!parsed.has_errors(), "{:?}", parsed.errors);
            assert!(
                matches!(parsed.module.functions[0].clauses[0].body.as_slice(),
                [Expr::Atom(id, _)] if parser.resolve(*id) == Some("modern"))
            );
        })
        .unwrap()
        .join()
        .unwrap();
}
