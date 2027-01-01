//! OTP 29 language forms that the syntax crate expands before analysis and
//! lowering: record_info/2, is_record/2,3 and EEP 58 map comprehensions.
//! Each must lower to IR and analyze without the errors the unexpanded forms
//! raised.
#[cfg(target_env = "msvc")]
#[path = "../../nera-runtime/tests/support/msvc_metadata.rs"]
mod msvc_test_metadata;

use nera_ir::{lower::IrBuilder, warnings};
use nera_syntax::{ast::AtomId, error::Severity, parser::Parser};
use std::collections::HashMap;

fn analyze_and_lower(source: &str) -> Vec<String> {
    let mut parser = Parser::new(source);
    let result = parser.parse_module();
    assert!(!result.has_errors(), "{:?}", result.errors);
    let mut module = result.module;
    parser.apply_parse_transforms(&mut module, &nera_ir::bif_table::is_auto_import);
    let names: HashMap<AtomId, String> = (0..2000)
        .filter_map(|n| {
            parser
                .resolve(AtomId(n))
                .map(|name| (AtomId(n), name.to_owned()))
        })
        .collect();
    let id = |name: &str, fallback| {
        names
            .iter()
            .find(|(_, n)| n.as_str() == name)
            .map_or(AtomId(fallback), |(id, _)| *id)
    };
    IrBuilder::lower_module(
        &module,
        id("true", 9998),
        id("false", 9999),
        id("self", 9997),
        names.clone(),
        None,
    )
    .unwrap_or_else(|error| panic!("{source}: {error}"));
    warnings::analyze_module(&module, &names, None)
        .into_iter()
        .filter(|d| d.severity == Severity::Error || d.code.as_deref() == Some("unused_record"))
        .map(|d| format!("{:?}: {}", d.code, d.message))
        .collect()
}

#[test]
fn record_forms_lower_in_bodies_guards_and_funs() {
    let problems = analyze_and_lower(
        "-module(p). -export([f/1, g/1, h/0]). -record(r, {a, b}). \
         f(X) when is_record(X, r) -> yes; f(X) when is_record(X, r, 3) -> sized; f(_) -> no. \
         g(X) -> {is_record(X, r), erlang:is_record(X, r, 3)}. \
         h() -> {record_info(fields, r), record_info(size, r), fun() -> record_info(size, r) end}.",
    );
    assert!(problems.is_empty(), "{problems:?}");
}

#[test]
fn a_record_used_only_by_an_expanded_form_is_not_unused() {
    // erl_lint counts is_record(X, r) as a use of r; so must the analysis
    // that runs after the form is expanded.
    let problems =
        analyze_and_lower("-module(p). -export([f/1]). -record(r, {a}). f(X) -> is_record(X, r).");
    assert!(problems.is_empty(), "{problems:?}");
    let problems = analyze_and_lower(
        "-module(p). -export([f/0]). -record(r, {a}). f() -> record_info(size, r).",
    );
    assert!(problems.is_empty(), "{problems:?}");
}

#[test]
fn map_comprehensions_lower_with_filters_strict_generators_and_nesting() {
    let problems = analyze_and_lower(
        "-module(p). -export([f/1, g/1, h/1]). \
         f(M) -> #{K => V * 2 || K := V <- M, V > 0}. \
         g(M) -> [K || K := 1 <:- M]. \
         h(L) -> #{X => #{Y => X || Y <- L} || X <- L}.",
    );
    assert!(problems.is_empty(), "{problems:?}");
}

#[test]
fn two_map_generators_in_one_comprehension_bind_separate_sources() {
    let problems = analyze_and_lower(
        "-module(p). -export([f/2]). f(A, B) -> #{{K, L} => {V, W} || K := V <- A, L := W <- B}.",
    );
    assert!(problems.is_empty(), "{problems:?}");
}
