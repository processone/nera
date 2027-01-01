use std::collections::HashMap;

use nera_ir::{
    bif_table::is_auto_import,
    ir::{Instruction, IrFunction, IrModule, Literal, Terminator, TypeTestKind},
    lower::IrBuilder,
    warnings::analyze_module,
};
use nera_syntax::{
    ast::{AtomId, BinOp},
    parser::Parser,
    semantic_tokens::collect_semantic_tokens,
};

fn check_and_lower(source: &str, last_use: &str) -> IrModule {
    lower_checked(source, last_use).0
}

/// Parse, transform, check and lower `source`, returning the atom names too.
fn lower_checked(source: &str, last_use: &str) -> (IrModule, HashMap<AtomId, String>) {
    let mut parser = Parser::new(source);
    let mut parsed = parser.parse_module();
    assert!(!parsed.has_errors(), "{:?}", parsed.errors);
    parser.apply_parse_transforms(&mut parsed.module, &is_auto_import);
    let mut names = parser.atom_names();
    let diagnostics = analyze_module(&parsed.module, &names, None);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let tokens = collect_semantic_tokens(&parsed.module, source);
    assert!(tokens
        .iter()
        .any(|token| Some(token.span.start) == source.rfind(last_use)));
    let copy = parsed.module.clone();
    let mut ids = (names.keys().map(|id| id.0).max().unwrap() + 1..).map(AtomId);
    let mut intern = |name: &str| {
        if let Some((&id, _)) = names.iter().find(|(_, value)| value.as_str() == name) {
            return id;
        }
        let id = ids.next().unwrap();
        names.insert(id, name.to_owned());
        id
    };
    let (true_id, false_id, self_id) = (intern("true"), intern("false"), intern("self"));
    let ir = IrBuilder::lower_module(&copy, true_id, false_id, self_id, names.clone(), None)
        .unwrap()
        .0;
    (ir, names)
}

fn instructions(function: &IrFunction) -> impl Iterator<Item = &Instruction> {
    function.blocks.iter().flat_map(|block| &block.instructions)
}

fn atom(names: &HashMap<AtomId, String>, name: &str) -> AtomId {
    *names.iter().find(|(_, value)| *value == name).unwrap().0
}

// NERA-939: a generated fixed-width packet pattern must be checked and lowered
// through the last cell, including the match-expression conversion and its tail.
#[test]
fn lower_long_list_pattern_on_two_mib_stack() {
    let width = 4096;
    let padding = std::iter::repeat_n("0", width - 2)
        .collect::<Vec<_>>()
        .join(", ");
    let source = format!(
        "-module(packet). -export([decode/1]). decode(Packet) -> [Tag, {padding}, Tag | Rest] = Packet, {{Tag, Rest}}."
    );
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(move || {
            let ir = check_and_lower(&source, "Rest]");
            let instructions = ir.functions[0]
                .blocks
                .iter()
                .flat_map(|block| &block.instructions);
            assert_eq!(
                instructions
                    .filter(|inst| matches!(
                        inst,
                        Instruction::TypeTest(_, TypeTestKind::IsList, _)
                    ))
                    .count(),
                width
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

// NERA-939: generated iodata assembly is right associative; generated totals
// form a left spine. Checking and lowering must reach both ends of each chain.
#[test]
fn lower_long_binary_chains_on_two_mib_stack() {
    let ops = 4096;
    let source = format!(
        "-module(packet). -export([bytes/2, size/2]). bytes(Chunk, Tail) -> {}Tail. size(Bytes, Extra) -> Bytes{} + Extra.",
        "Chunk ++ ".repeat(ops),
        " + Bytes".repeat(ops - 1)
    );
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(move || {
            let ir = check_and_lower(&source, "Extra.");
            let instructions = |i: usize| {
                ir.functions[i]
                    .blocks
                    .iter()
                    .flat_map(|block| &block.instructions)
            };
            assert_eq!(
                instructions(0)
                    .filter(|inst| matches!(
                        inst,
                        Instruction::BinOp(_, BinOp::ListAppend, ..)
                            | Instruction::BinOpAtLine(_, BinOp::ListAppend, ..)
                    ))
                    .count(),
                ops
            );
            assert_eq!(
                instructions(1)
                    .filter(|inst| matches!(inst, Instruction::Arithmetic(_)))
                    .count(),
                ops
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

// Generated packet filters read every header comparison through a short-circuit
// branch, both in guards and in bodies, without one stack frame per operator.
#[test]
fn lower_long_short_circuit_chains_on_two_mib_stack() {
    let ops = 1024;
    let allowed_codes = (0..=ops)
        .map(|code| format!("Code =:= {code}"))
        .collect::<Vec<_>>()
        .join(" orelse ");
    let uniform_tags = (1..=ops + 1)
        .map(|index| format!("element({index}, Tags) =:= Tag"))
        .collect::<Vec<_>>()
        .join(" andalso ");
    let source = format!(
        "-module(packet_filter). -export([allowed/1, classify/1, uniform/2]).
         allowed(Code) -> {allowed_codes}.
         classify(Code) when {allowed_codes} -> accepted;
         classify(_) -> rejected.
         uniform(Tag, Tags) -> {uniform_tags}."
    );
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(move || {
            let ir = check_and_lower(&source, "Tag.");
            assert_eq!(ir.functions.len(), 3);
            for function in &ir.functions {
                let branches_over_input = function
                    .blocks
                    .iter()
                    .filter(|block| {
                        let Terminator::Branch(condition, ..) = block.terminator else {
                            return false;
                        };
                        block.instructions.iter().any(|instruction| {
                            matches!(instruction, Instruction::BinOp(dst, BinOp::ExactEq, lhs, rhs)
                                if *dst == condition && (*lhs == function.params[0] || *rhs == function.params[0]))
                        })
                    })
                    .count();
                assert_eq!(branches_over_input, ops, "{}", function.mangled_name);
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

// Generated request routers match a long literal prefix, in a function head
// and in a match expression, through to the cell before the tail.
#[test]
fn lower_long_string_prefix_patterns_on_two_mib_stack() {
    let prefixes = 4096;
    let chain = "\"/\" ++ ".repeat(prefixes);
    let source = format!(
        "-module(router). -export([head/1, body/1]).
         head({chain}Rest) -> Rest.
         body(Path) -> {chain}Rest = Path, Rest."
    );
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(move || {
            let ir = check_and_lower(&source, "Rest.");
            assert_eq!(ir.functions.len(), 2);
            for function in &ir.functions {
                let cells = instructions(function)
                    .filter(|inst| {
                        matches!(inst, Instruction::TypeTest(_, TypeTestKind::IsList, _))
                    })
                    .count();
                assert_eq!(cells, prefixes, "{}", function.mangled_name);
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

// fast_xml's generators quote code as syntax trees: every operator of a
// chain, and every `++` of a string-prefix pattern, becomes one infix tree.
#[test]
fn lower_long_quoted_operator_chains_on_two_mib_stack() {
    let ops = 2048;
    let source = format!(
        "-module(codec_gen). -compile({{parse_transform, fxml_gen_pt}}).
         -export([total/0, route/0]).
         total() -> ast__mark_(Size{} + Extra).
         route() -> ast__mark_(fun({}Rest) -> Rest end).",
        " + Size".repeat(ops - 1),
        "\"/\" ++ ".repeat(ops),
    );
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(move || {
            let (ir, names) = lower_checked(&source, "route()");
            let infix = atom(&names, "infix_expr");
            assert_eq!(ir.functions.len(), 2);
            for function in &ir.functions {
                let trees = instructions(function)
                    .filter(|inst| matches!(inst, Instruction::Const(_, Literal::Atom(id)) if *id == infix))
                    .count();
                // Each infix tree names its kind twice: in the tree and in its data.
                assert_eq!(trees, 2 * ops, "{}", function.mangled_name);
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

// Generated session filters compare a long literal list in the head pattern,
// a map key, the guard and the body of one ets:fun2ms clause.
#[test]
fn lower_long_match_spec_lists_on_two_mib_stack() {
    let width = 4096;
    let items = std::iter::repeat_n("0", width)
        .collect::<Vec<_>>()
        .join(", ");
    let source = format!(
        "-module(session_filter). -compile({{parse_transform, ms_transform}}).
         -export([spec/0]).
         spec() -> ets:fun2ms(fun({{Key, #{{[{items}] := [{items} | Flags]}}}})
             when Flags =:= [{items}] -> [Key, {items} | Flags] end)."
    );
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(move || {
            let (ir, _) = lower_checked(&source, "spec()");
            let zeros = instructions(&ir.functions[0])
                .filter(|inst| matches!(inst, Instruction::Const(_, Literal::Integer(0))))
                .count();
            assert_eq!(zeros, 4 * width);
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn lower_long_match_spec_operators_on_two_mib_stack() {
    let ops = 2048;
    let source = format!(
        "-module(session_filter). -compile({{parse_transform, ms_transform}}).
         -export([spec/0]).
         spec() -> ets:fun2ms(fun({{X, Y}}) when X{} > Y -> X - (Y{}) end).",
        " + Y".repeat(ops),
        " + X".repeat(ops),
    );
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(move || {
            let (ir, names) = lower_checked(&source, "spec()");
            let add = atom(&names, "+");
            let additions = instructions(&ir.functions[0])
                .filter(
                    |inst| matches!(inst, Instruction::Const(_, Literal::Atom(id)) if *id == add),
                )
                .count();
            assert_eq!(additions, 2 * ops);
        })
        .unwrap()
        .join()
        .unwrap();
}
