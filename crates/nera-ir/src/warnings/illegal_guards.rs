//! Detect illegal expressions in guard contexts.
//!
//! Erlang restricts guard expressions to side-effect-free operations: comparisons,
//! type tests, arithmetic, boolean operators, and a specific set of guard BIFs.
//! This pass walks all guards in a module and rejects anything outside that whitelist.

use std::collections::{HashMap, HashSet};

use nera_syntax::ast::{self, AtomId, CallTarget, Guard};
use nera_syntax::error::Diagnostic;
use nera_syntax::span::Span;

/// Guard-safe BIFs: `(module, function, arity)`.
///
/// All of these are auto-imported from `erlang` and legal in guard position.
const GUARD_BIFS: &[(&str, &str, u32)] = &[
    // Type tests
    ("erlang", "is_atom", 1),
    ("erlang", "is_binary", 1),
    ("erlang", "is_bitstring", 1),
    ("erlang", "is_boolean", 1),
    ("erlang", "is_float", 1),
    ("erlang", "is_function", 1),
    ("erlang", "is_function", 2),
    ("erlang", "is_integer", 1),
    ("erlang", "is_list", 1),
    ("erlang", "is_map", 1),
    ("erlang", "is_map_key", 2),
    ("erlang", "is_number", 1),
    ("erlang", "is_pid", 1),
    ("erlang", "is_port", 1),
    ("erlang", "is_record", 2),
    ("erlang", "is_record", 3),
    ("erlang", "is_reference", 1),
    ("erlang", "is_tuple", 1),
    // Other guard BIFs
    ("erlang", "abs", 1),
    ("erlang", "binary_part", 2),
    ("erlang", "binary_part", 3),
    ("erlang", "ceil", 1),
    ("erlang", "floor", 1),
    ("erlang", "is_integer", 3),
    ("erlang", "is_record", 1),
    ("erlang", "bit_size", 1),
    ("erlang", "byte_size", 1),
    ("erlang", "element", 2),
    ("erlang", "float", 1),
    ("erlang", "hd", 1),
    ("erlang", "length", 1),
    ("erlang", "map_get", 2),
    ("erlang", "map_size", 1),
    ("erlang", "max", 2),
    ("erlang", "min", 2),
    ("erlang", "node", 0),
    ("erlang", "node", 1),
    ("erlang", "round", 1),
    ("erlang", "self", 0),
    ("erlang", "size", 1),
    ("erlang", "tl", 1),
    ("erlang", "trunc", 1),
    ("erlang", "tuple_size", 1),
];

struct GuardContext<'a> {
    atom_names: &'a HashMap<AtomId, String>,
    policy: &'a crate::resolution::ResolutionPolicy,
    record_def: &'a dyn Fn(AtomId) -> Option<&'a ast::RecordDef>,
    active_defaults: Vec<(AtomId, AtomId)>,
    rejected_updates: HashSet<Span>,
}

/// Returns the full spans of the record updates it rejects. Updates from one
/// macro use share the location their errors point at, so only these spans
/// tell them apart.
pub(super) fn check_illegal_guards(
    module: &ast::Module,
    atom_names: &HashMap<AtomId, String>,
    policy: &crate::resolution::ResolutionPolicy,
    diagnostics: &mut Vec<Diagnostic>,
) -> HashSet<Span> {
    let records: HashMap<_, _> = module
        .records
        .iter()
        .map(|record| (record.name, record))
        .collect();
    let mut context = GuardContext {
        atom_names,
        policy,
        record_def: &|name| records.get(&name).copied(),
        active_defaults: Vec::new(),
        rejected_updates: HashSet::new(),
    };
    for func in &module.functions {
        check_illegal_guards_fn(func, &mut context, diagnostics);
    }
    for record in &module.records {
        for field in &record.fields {
            if let Some(default) = &field.default {
                check_nested_guards(default, &mut context, diagnostics);
            }
        }
    }
    context.rejected_updates
}

fn check_illegal_guards_fn(
    func: &ast::Function,
    context: &mut GuardContext<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    for clause in &func.clauses {
        if let Some(guard) = &clause.guard {
            validate_guard(guard, context, diagnostics);
        }
    }
    // Also check guards in nested expressions (case, if, receive, try, fun).
    for clause in &func.clauses {
        for expr in &clause.body {
            check_nested_guards(expr, context, diagnostics);
        }
    }
}

/// Recurse through any expression to find nested guards (case/if/receive/try/fun clauses).
fn check_nested_guards(
    expr: &ast::Expr,
    context: &mut GuardContext<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    match expr {
        ast::Expr::Case(scrutinee, clauses, _) => {
            check_nested_guards(scrutinee, context, diagnostics);
            for clause in clauses {
                if let Some(guard) = &clause.guard {
                    validate_guard(guard, context, diagnostics);
                }
                for e in &clause.body {
                    check_nested_guards(e, context, diagnostics);
                }
            }
        }
        ast::Expr::If(clauses, _) => {
            for clause in clauses {
                validate_guard(&clause.guard, context, diagnostics);
                for e in &clause.body {
                    check_nested_guards(e, context, diagnostics);
                }
            }
        }
        ast::Expr::Receive(clauses, after, _) => {
            for clause in clauses {
                if let Some(guard) = &clause.guard {
                    validate_guard(guard, context, diagnostics);
                }
                for e in &clause.body {
                    check_nested_guards(e, context, diagnostics);
                }
            }
            if let Some(after) = after {
                check_nested_guards(&after.timeout, context, diagnostics);
                for e in &after.body {
                    check_nested_guards(e, context, diagnostics);
                }
            }
        }
        ast::Expr::Try {
            body,
            of_clauses,
            catch_clauses,
            after_body,
            ..
        } => {
            for e in body {
                check_nested_guards(e, context, diagnostics);
            }
            for clause in of_clauses {
                if let Some(guard) = &clause.guard {
                    validate_guard(guard, context, diagnostics);
                }
                for e in &clause.body {
                    check_nested_guards(e, context, diagnostics);
                }
            }
            for clause in catch_clauses {
                if let Some(guard) = &clause.guard {
                    validate_guard(guard, context, diagnostics);
                }
                for e in &clause.body {
                    check_nested_guards(e, context, diagnostics);
                }
            }
            if let Some(after) = after_body {
                for e in after {
                    check_nested_guards(e, context, diagnostics);
                }
            }
        }
        ast::Expr::Fun(_, clauses, _) => {
            for clause in clauses {
                if let Some(guard) = &clause.guard {
                    validate_guard(guard, context, diagnostics);
                }
                for e in &clause.body {
                    check_nested_guards(e, context, diagnostics);
                }
            }
        }
        ast::Expr::Block(exprs, _) => {
            for e in exprs {
                check_nested_guards(e, context, diagnostics);
            }
        }
        ast::Expr::Match(_, rhs, _) => {
            check_nested_guards(rhs, context, diagnostics);
        }
        ast::Expr::Tuple(exprs, _) => {
            for e in exprs.leaves() {
                check_nested_guards(e, context, diagnostics);
            }
        }
        ast::Expr::Cons(..) => {
            for part in expr.list_parts() {
                check_nested_guards(part, context, diagnostics);
            }
        }
        ast::Expr::Remote(hd, tl, _) => {
            check_nested_guards(hd, context, diagnostics);
            check_nested_guards(tl, context, diagnostics);
        }
        ast::Expr::BinOp(..) => {
            for part in expr.binop_operands() {
                check_nested_guards(part, context, diagnostics);
            }
        }
        ast::Expr::UnaryOp(_, operand, _) => {
            check_nested_guards(operand, context, diagnostics);
        }
        ast::Expr::Call(target, args, _) => {
            match target {
                CallTarget::Expr(callee) => check_nested_guards(callee, context, diagnostics),
                CallTarget::Remote(module, function) => {
                    check_nested_guards(module, context, diagnostics);
                    check_nested_guards(function, context, diagnostics);
                }
                CallTarget::Local(..) | CallTarget::Variable(..) => {}
            }
            for a in args {
                check_nested_guards(a, context, diagnostics);
            }
        }
        ast::Expr::FunRef(ast::FunRefTarget::DynamicRemote(module, function, arity), _) => {
            check_nested_guards(module, context, diagnostics);
            check_nested_guards(function, context, diagnostics);
            check_nested_guards(arity, context, diagnostics);
        }
        ast::Expr::Send(lhs, rhs, _) => {
            check_nested_guards(lhs, context, diagnostics);
            check_nested_guards(rhs, context, diagnostics);
        }
        ast::Expr::MapComp(..) => {}
        ast::Expr::ListComp(expr, qualifiers, _) | ast::Expr::BinComp(expr, qualifiers, _) => {
            check_nested_guards(expr, context, diagnostics);
            for q in qualifiers {
                match q {
                    ast::LcQualifier::MapGenerator { .. } => {}
                    ast::LcQualifier::Generator(_, e, _)
                    | ast::LcQualifier::BinGenerator(_, e, _) => {
                        check_nested_guards(e, context, diagnostics);
                    }
                    ast::LcQualifier::Filter(e, _) => {
                        check_nested_guards(e, context, diagnostics);
                    }
                }
            }
        }
        ast::Expr::Map(fields, _) => {
            for f in fields {
                check_nested_guards(&f.key, context, diagnostics);
                check_nested_guards(&f.value, context, diagnostics);
            }
        }
        ast::Expr::MapUpdate(base, fields, _) => {
            check_nested_guards(base, context, diagnostics);
            for f in fields {
                check_nested_guards(&f.key, context, diagnostics);
                check_nested_guards(&f.value, context, diagnostics);
            }
        }
        ast::Expr::Binary(segments, _) => {
            for seg in segments {
                check_nested_guards(&seg.value, context, diagnostics);
                if let Some(size) = &seg.size {
                    check_nested_guards(size, context, diagnostics);
                }
            }
        }
        ast::Expr::Throw(e, _) | ast::Expr::Catch(e, _) => {
            check_nested_guards(e, context, diagnostics);
        }
        ast::Expr::RecordCreate { fields, .. } => {
            for f in fields {
                check_nested_guards(&f.value, context, diagnostics);
            }
        }
        ast::Expr::RecordUpdate { base, fields, .. } => {
            check_nested_guards(base, context, diagnostics);
            for f in fields {
                check_nested_guards(&f.value, context, diagnostics);
            }
        }
        ast::Expr::RecordAccess { base, .. } => {
            check_nested_guards(base, context, diagnostics);
        }
        ast::Expr::Maybe {
            body, else_clauses, ..
        } => {
            for item in body {
                match item {
                    ast::MaybeExpr::Expr(e) => check_nested_guards(e, context, diagnostics),
                    ast::MaybeExpr::CondMatch(_, e, _) => {
                        check_nested_guards(e, context, diagnostics);
                    }
                }
            }
            for clause in else_clauses {
                if let Some(guard) = &clause.guard {
                    validate_guard(guard, context, diagnostics);
                }
                for e in &clause.body {
                    check_nested_guards(e, context, diagnostics);
                }
            }
        }
        // Leaf nodes: no nested guards possible.
        ast::Expr::Integer(..)
        | ast::Expr::Char(..)
        | ast::Expr::BigInteger(_, _)
        | ast::Expr::Float(..)
        | ast::Expr::Atom(..)
        | ast::Expr::String(..)
        | ast::Expr::Nil(..)
        | ast::Expr::Variable(..)
        | ast::Expr::FunRef(ast::FunRefTarget::Local(..) | ast::FunRefTarget::Remote(..), _)
        | ast::Expr::RecordIndex { .. } => {}
        ast::Expr::MacroCall { args, .. } => {
            if let Some(args) = args {
                for arg in args {
                    check_nested_guards(arg, context, diagnostics);
                }
            }
        }
    }
}

/// Validate a guard node, dispatching to expression validation.
fn validate_guard(
    guard: &Guard,
    context: &mut GuardContext<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    match guard {
        Guard::Test(expr) => validate_guard_expr(expr, context, diagnostics),
        Guard::Conjunction(exprs) => {
            for expr in exprs {
                validate_guard_expr(expr, context, diagnostics);
            }
        }
        Guard::Disjunction(guards) => {
            for g in guards {
                validate_guard(g, context, diagnostics);
            }
        }
    }
}

/// Whether the entire filter is a guard expression under the module's call
/// resolution policy. Reuse guard validation so BIFs, operators and nested
/// expressions have one whitelist; ordinary calls keep ordinary exceptions.
pub(crate) fn is_guard_expr(
    expr: &ast::Expr,
    atom_names: &HashMap<AtomId, String>,
    policy: &crate::resolution::ResolutionPolicy,
    records: &HashMap<AtomId, ast::RecordDef>,
) -> bool {
    let mut diagnostics = Vec::new();
    let mut context = GuardContext {
        atom_names,
        policy,
        record_def: &|name| records.get(&name),
        active_defaults: Vec::new(),
        rejected_updates: HashSet::new(),
    };
    validate_guard_expr(expr, &mut context, &mut diagnostics);
    diagnostics.is_empty()
}

/// Validate a single expression in guard position.
fn validate_guard_expr(
    expr: &ast::Expr,
    context: &mut GuardContext<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    match expr {
        // Always legal in guards:
        ast::Expr::Variable(..)
        | ast::Expr::Integer(..)
        | ast::Expr::Char(..)
        | ast::Expr::BigInteger(_, _)
        | ast::Expr::Float(..)
        | ast::Expr::Atom(..)
        | ast::Expr::String(..)
        | ast::Expr::Nil(..) => {}

        ast::Expr::BinOp(..) => {
            let mut pending = vec![expr];
            while let Some(expr) = pending.pop() {
                match expr {
                    ast::Expr::BinOp(
                        ast::BinOp::ListAppend | ast::BinOp::ListSubtract,
                        _,
                        _,
                        span,
                    ) => {
                        emit_illegal_guard_expr(span.anchor, diagnostics);
                    }
                    ast::Expr::BinOp(_, lhs, rhs, _) => {
                        pending.extend([rhs.as_ref(), lhs.as_ref()])
                    }
                    operand => validate_guard_expr(operand, context, diagnostics),
                }
            }
        }
        ast::Expr::UnaryOp(_, operand, _) => {
            validate_guard_expr(operand, context, diagnostics);
        }

        // Tuple, cons, map construction — legal for comparison in guards.
        ast::Expr::Tuple(exprs, _) => {
            for e in exprs.leaves() {
                validate_guard_expr(e, context, diagnostics);
            }
        }
        ast::Expr::Cons(..) => {
            for part in expr.list_parts() {
                validate_guard_expr(part, context, diagnostics);
            }
        }
        ast::Expr::Map(fields, _) => {
            for f in fields {
                validate_guard_expr(&f.key, context, diagnostics);
                validate_guard_expr(&f.value, context, diagnostics);
            }
        }
        ast::Expr::MapUpdate(base, fields, _) => {
            validate_guard_expr(base, context, diagnostics);
            for f in fields {
                validate_guard_expr(&f.key, context, diagnostics);
                validate_guard_expr(&f.value, context, diagnostics);
            }
        }

        // Record field access and index — legal in guards.
        ast::Expr::RecordAccess { base, .. } => {
            validate_guard_expr(base, context, diagnostics);
        }
        ast::Expr::RecordIndex { .. } => {}

        ast::Expr::RecordCreate {
            record_name,
            fields,
            span,
        } => {
            for f in fields {
                validate_guard_expr(&f.value, context, diagnostics);
            }
            // OTP checks the declared defaults of unnamed fields in guard syntax,
            // even when a wildcard supplies their values at runtime.
            if let Some(definition) = (context.record_def)(*record_name) {
                for field in &definition.fields {
                    let Some(default) = &field.default else {
                        continue;
                    };
                    if fields.iter().any(|f| f.field_name == Some(field.name)) {
                        continue;
                    }
                    let key = (*record_name, field.name);
                    // A malformed recursive record definition must not recurse
                    // forever. A nested construction can still override this field.
                    if context.active_defaults.contains(&key) {
                        emit_illegal_guard_expr(*span, diagnostics);
                        continue;
                    }
                    let first = diagnostics.len();
                    context.active_defaults.push(key);
                    validate_guard_expr(default, context, diagnostics);
                    context.active_defaults.pop();
                    // The declaration can be legal outside a guard. Report the
                    // construction that uses its default in this guard instead.
                    for diagnostic in &mut diagnostics[first..] {
                        diagnostic.span = Some(*span);
                    }
                }
            }
        }
        ast::Expr::RecordUpdate { anchor, span, .. } => {
            // An update in a default is still checked where it is declared.
            if context.active_defaults.is_empty() {
                context.rejected_updates.insert(*span);
            }
            emit_illegal_guard_expr(*anchor, diagnostics);
        }

        // Binary construction — allowed since OTP 26.
        ast::Expr::Binary(segments, _) => {
            for seg in segments {
                validate_guard_expr(&seg.value, context, diagnostics);
                if let Some(size) = &seg.size {
                    validate_guard_expr(size, context, diagnostics);
                }
            }
        }

        // Function calls — must be guard BIFs.
        ast::Expr::Call(target, args, span) => {
            validate_guard_call(target, args, *span, context, diagnostics);
        }

        // Everything else is illegal in guards.
        ast::Expr::Remote(_, _, span) => emit_illegal_guard_expr(span.anchor, diagnostics),
        ast::Expr::Match(_, _, span) => emit_illegal_guard_expr(span.expression, diagnostics),
        ast::Expr::Send(_, _, span) => emit_illegal_guard_expr(span.anchor, diagnostics),
        ast::Expr::Case(_, _, span) => emit_illegal_guard_expr(*span, diagnostics),
        ast::Expr::If(_, span) => emit_illegal_guard_expr(*span, diagnostics),
        ast::Expr::Receive(_, _, span) => emit_illegal_guard_expr(*span, diagnostics),
        ast::Expr::Block(_, span) => emit_illegal_guard_expr(*span, diagnostics),
        ast::Expr::Fun(_, _, span) => emit_illegal_guard_expr(*span, diagnostics),
        ast::Expr::FunRef(_, span) => emit_illegal_guard_expr(*span, diagnostics),
        ast::Expr::Throw(_, span) => emit_illegal_guard_expr(*span, diagnostics),
        ast::Expr::Catch(_, span) => emit_illegal_guard_expr(*span, diagnostics),
        ast::Expr::MapComp(..) => {}
        ast::Expr::ListComp(_, _, span) => emit_illegal_guard_expr(*span, diagnostics),
        ast::Expr::BinComp(_, _, span) => emit_illegal_guard_expr(*span, diagnostics),
        ast::Expr::Try { span, .. } => emit_illegal_guard_expr(*span, diagnostics),
        ast::Expr::Maybe { span, .. } => emit_illegal_guard_expr(*span, diagnostics),
        ast::Expr::MacroCall { span, .. } => emit_illegal_guard_expr(*span, diagnostics),
    }
}

/// Validate a function call in guard position.
fn validate_guard_call(
    target: &CallTarget,
    args: &[ast::Expr],
    span: Span,
    context: &mut GuardContext<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let arity = args.len() as u32;

    match target {
        CallTarget::Local(name_id, _) => {
            let name = match context.atom_names.get(name_id) {
                Some(s) => s.as_str(),
                None => {
                    // Atom name not found — can happen when atom_names is
                    // built from a different interner state (e.g. incremental
                    // parse cache in the LSP). Skip the check to avoid false
                    // positives.
                    return;
                }
            };

            // Check if this is a known guard BIF (auto-imported from erlang).
            let module = match context.policy.resolve(*name_id, arity) {
                crate::resolution::Resolution::AutoImport => Some("erlang"),
                crate::resolution::Resolution::Import(module) => {
                    context.atom_names.get(&module).map(String::as_str)
                }
                _ => None,
            };
            if module.is_some_and(|module| is_guard_bif(module, name, arity)) {
                // Valid guard BIF — validate arguments recursively.
                for arg in args {
                    validate_guard_expr(arg, context, diagnostics);
                }
            } else {
                // Local function call — illegal in guard.
                diagnostics.push(
                    Diagnostic::error_at(
                        format!("call to local function '{}/{}' is illegal in guard", name, arity),
                        span,
                    )
                    .with_code("illegal_guard_local_call")
                    .with_hint(
                        "guards can only contain comparisons, type tests, arithmetic, and guard BIFs",
                    ),
                );
            }
        }
        CallTarget::Remote(mod_expr, fun_expr) => {
            // Only erlang:guard_bif calls are allowed.
            if let (ast::Expr::Atom(mod_id, _), ast::Expr::Atom(fun_id, _)) =
                (mod_expr.as_ref(), fun_expr.as_ref())
            {
                let mod_name = match context.atom_names.get(mod_id) {
                    Some(s) => s.as_str(),
                    None => return,
                };
                let fun_name = match context.atom_names.get(fun_id) {
                    Some(s) => s.as_str(),
                    None => return,
                };

                if is_guard_bif(mod_name, fun_name, arity)
                    || is_guard_operator_function(mod_name, fun_name, arity)
                {
                    for arg in args {
                        validate_guard_expr(arg, context, diagnostics);
                    }
                } else {
                    diagnostics.push(
                        Diagnostic::error_at(
                            format!(
                                "call to '{}:{}/{}' is illegal in guard",
                                mod_name, fun_name, arity
                            ),
                            span,
                        )
                        .with_code("illegal_guard_expr")
                        .with_hint(
                            "guards can only contain comparisons, type tests, arithmetic, and guard BIFs",
                        ),
                    );
                }
            } else {
                // Dynamic remote call (Mod:Fun(Args)) — illegal in guard.
                emit_illegal_guard_expr(span, diagnostics);
            }
        }
        CallTarget::Variable(_, _) => {
            // Variable call (F(Args)) — illegal in guard.
            emit_illegal_guard_expr(span, diagnostics);
        }
        CallTarget::Expr(_) => {
            // Arbitrary-expression call (E)(Args) — illegal in guard.
            emit_illegal_guard_expr(span, diagnostics);
        }
    }
}

/// Check whether `module:function/arity` is a known guard BIF.
fn is_guard_bif(module: &str, function: &str, arity: u32) -> bool {
    GUARD_BIFS
        .iter()
        .any(|&(m, f, a)| m == module && f == function && a == arity)
}

/// Whether `module:function/arity` is an arithmetic, boolean or comparison
/// operator called by name, such as `erlang:'+'(X, 1)`. OTP accepts these in
/// guards only fully qualified; `++`, `--` and `!` stay illegal, as do
/// unqualified or imported operator names.
fn is_guard_operator_function(module: &str, function: &str, arity: u32) -> bool {
    module == "erlang"
        && match arity {
            1 => matches!(function, "+" | "-" | "bnot" | "not"),
            2 => matches!(
                function,
                "+" | "-"
                    | "*"
                    | "/"
                    | "div"
                    | "rem"
                    | "band"
                    | "bor"
                    | "bxor"
                    | "bsl"
                    | "bsr"
                    | "and"
                    | "or"
                    | "xor"
                    | "=="
                    | "/="
                    | "=<"
                    | "<"
                    | ">="
                    | ">"
                    | "=:="
                    | "=/="
            ),
            _ => false,
        }
}

/// Emit a generic "illegal guard expression" error.
fn emit_illegal_guard_expr(span: Span, diagnostics: &mut Vec<Diagnostic>) {
    diagnostics.push(
        Diagnostic::error_at("illegal guard expression", span)
            .with_code("illegal_guard_expr")
            .with_hint(
                "guards can only contain comparisons, type tests, arithmetic, and guard BIFs",
            ),
    );
}
