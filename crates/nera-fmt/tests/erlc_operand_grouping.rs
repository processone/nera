#[cfg(target_env = "msvc")]
#[path = "../../nera-runtime/tests/support/msvc_metadata.rs"]
mod msvc_test_metadata;

use nera_fmt::{config::FormatConfig, format_source};
use nera_syntax::parser::Parser;

fn format(source: &str) -> String {
    format_source(source, &FormatConfig::default()).unwrap()
}

fn assert_kept(expression: &str) {
    let source = format!("f(A, B, R, M) -> {expression}.\n");
    // The formatter leaves a function it cannot parse as written.
    let parsed = Parser::new(&source).parse_module();
    assert!(!parsed.has_errors(), "{expression}: {:?}", parsed.errors);
    let formatted = format(&source);
    assert_eq!(formatted, source, "lost grouping of {expression}");
}

// These test programs compile with erlc, so their formatted output must too:
// erlc rejects `A < B =:= ...` and `id(...)#r{...}` with syntax errors.
#[test]
fn fixtures_keep_the_parentheses_erlc_needs() {
    for (source, expression) in [
        (
            include_str!("../../../tests/atom_order.erl"),
            "(A < B) =:= (atom_to_list(A) < atom_to_list(B))",
        ),
        (
            include_str!("../../../tests/lc_bad_filter.erl"),
            "(id(#r{}))#r{a = 2}",
        ),
        (
            include_str!("../../../tests/try_operation_short_circuit.erl"),
            "(id(notamap))#{a => 1}",
        ),
    ] {
        let formatted = format(source);
        assert!(
            formatted.contains(expression),
            "lost {expression}:\n{formatted}"
        );
        assert_eq!(format(&formatted), formatted);
    }
}

// Comparisons do not associate in Erlang, on either side.
#[test]
fn comparison_operands_of_comparisons_keep_parentheses() {
    for expression in ["(A < B) < M", "(A =< B) == M", "(A == B) =/= (A < B)"] {
        assert_kept(expression);
    }
}

// erlc takes only a primary expression, or an update of the same kind, before
// `#`. Without parentheses it rejects a call, a map before a record name and a
// record before `#{`, and it reads an operator or a match as applying to the
// update instead.
#[test]
fn update_and_access_bases_keep_parentheses() {
    for expression in [
        "(id(R))#r.a",
        "(m:id(R))#r.a",
        "(id(R))#r{a = 1}",
        "(#{})#r{a = 1}",
        "(R#r{})#{a => 1}",
        "(R#r.a)#{b => 1}",
        "(M#{a => 1})#r.a",
        "(A + B)#{a => 1}",
        "(-A)#r.a",
        "(A = B)#r{a = 1}",
        "(A ! B)#{a => 1}",
        "(fun id/1)#{a => 1}",
        "(1)#{a => 1}",
        "(-1.5)#{a => 1}",
        "(?M)#r{a = 1}",
        // `catch` takes the whole access or update: `catch R#r.a`.
        "(catch R)#r.a",
        "(catch R)#r{a = 1}",
        "(catch M)#{a => 1}",
    ] {
        assert_kept(expression);
    }
}

// `=`, `!` and `catch` take everything to their right, so they keep their
// parentheses as the target of a send, as does a macro that may expand to one.
#[test]
fn send_targets_keep_parentheses() {
    for expression in [
        "(A = B) ! M",
        "(A ! B) ! M",
        "(catch A) ! M",
        "(?M) ! M",
        "(?M(A)) ! M",
    ] {
        assert_kept(expression);
    }
}
