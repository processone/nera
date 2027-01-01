use nera_fmt::{config::FormatConfig, format_source};
use nera_syntax::{
    ast::{BinOp, Expr},
    parser::Parser,
};

// NERA-939: formatting generated iodata on a 2 MiB editor thread must keep
// its right-associated append chain, including when a call has layout choices.
#[test]
fn format_long_append_chain_on_two_mib_stack() {
    let appends = 1536;
    let source = format!(
        "-module(packet). encode(Chunk, Trailer) -> iolist_to_binary({}Trailer).",
        "Chunk ++ ".repeat(appends)
    );
    std::thread::Builder::new().stack_size(2 * 1024 * 1024).spawn(move || {
        let formatted = format_source(&source, &FormatConfig::default()).unwrap();
        assert_ne!(formatted, source);
        let mut parser = Parser::new(&formatted);
        let parsed = parser.parse_module();
        assert!(!parsed.has_errors(), "{:?}", parsed.errors);
        let Expr::Call(_, args, _) = &parsed.module.functions[0].clauses[0].body[0] else {
            panic!("expected iolist_to_binary call");
        };
        let mut current = &args[0];
        for _ in 0..appends {
            let Expr::BinOp(BinOp::ListAppend, lhs, rhs, _) = current else {
                panic!("append chain ended early");
            };
            assert!(matches!(lhs.as_ref(), Expr::Variable(id, _) if parser.resolve(*id) == Some("Chunk")));
            current = rhs;
        }
        assert!(matches!(current, Expr::Variable(id, _) if parser.resolve(*id) == Some("Trailer")));
    }).unwrap().join().unwrap();
}
