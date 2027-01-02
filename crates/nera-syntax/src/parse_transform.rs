//! Parse transforms that rewrite function bodies, implemented by Nera itself.
//!
//! Nera never runs a transform module. It reproduces the effect of the ones it
//! knows on the parsed module, after `Parser::parse_module` and before
//! lowering. Transforms that only add exports act inside the parser instead.

mod fxml;
mod sql;

use std::collections::HashSet;

use string_interner::{DefaultStringInterner, DefaultSymbol, Symbol};

use crate::ast::BinOp;
use crate::ast::{
    AfterClause, AtomId, CallTarget, CaseClause, Expr, FunRefTarget, FunctionClause, Guard,
    LcQualifier, MaybeExpr, Module, OperationSpan, Pattern,
};
use crate::preproc::PreprocessedTokens;
use crate::span::Span;

mod match_spec;

/// PropEr's `?MAX_ARITY` (`proper_internal.hrl`): the largest arity its
/// `vararg` transform gives a generated fun.
const VARARG_MAX_ARITY: usize = 20;

/// Apply each known transform the module declares, in declaration order except
/// for `fxml_gen_pt`, which goes first.
/// `written` gives the text of the call whose function name has that span;
/// `respelled` gives the module's tokens, each with a span of its own;
/// `is_auto_import` is OTP's `erl_internal:bif/2`.
pub(crate) fn apply(
    module: &mut Module,
    interner: &mut DefaultStringInterner,
    written: &dyn Fn(Span) -> Option<String>,
    respelled: &dyn Fn() -> (String, PreprocessedTokens),
    location: &dyn Fn(Span) -> (usize, usize),
    is_auto_import: &dyn Fn(&str, u32) -> bool,
    native_types: bool,
) {
    // Quotes find their marker by its order in the module as it was written, so
    // they go in before another transform can move one.
    if module
        .parse_transforms
        .iter()
        .any(|&transform| resolve(interner, transform) == Some("fxml_gen_pt"))
    {
        fxml::apply(module, interner, respelled(), location);
    }
    for transform in module.parse_transforms.clone() {
        match resolve(interner, transform) {
            Some("ejabberd_sql_pt") => {
                let marker = intern(interner, "sql__mark_");
                let insert_marker = intern(interner, "sql_insert__mark_");
                let upsert_marker = intern(interner, "sql_upsert__mark_");
                let name = module.name;
                walk_module(
                    &mut sql::Sql {
                        atoms: interner,
                        location,
                        marker,
                        insert_marker,
                        upsert_marker,
                        module: name,
                    },
                    module,
                );
            }
            Some("ms_transform") => match_spec::apply(module, interner),
            Some("vararg") => {
                let mut rewrite = Vararg {
                    make_fun: intern(interner, "MAKE_FUN"),
                    // X1 is the last argument, as in PropEr's transform.
                    params: (1..=VARARG_MAX_ARITY)
                        .map(|n| intern(interner, &format!("X{n}")))
                        .collect(),
                };
                walk_module(&mut rewrite, module);
            }
            Some("proper_transformer") => {
                let [proper, forall, proper_types, bind, native_type] =
                    ["proper", "forall", "proper_types", "bind", "native_type"]
                        .map(|name| intern(interner, name));
                let mut calls: HashSet<_> =
                    module.functions.iter().map(|f| (f.name, f.arity)).collect();
                calls.extend(
                    module
                        .imports
                        .iter()
                        .flat_map(|i| i.functions.iter().map(|f| (f.name, f.arity))),
                );
                let mut rewrite = ProperTransformer {
                    proper,
                    forall,
                    proper_types,
                    bind,
                    native_type,
                    module: module.name,
                    calls,
                    // The transform reads only the listed form of no_auto_import.
                    no_auto_import: module
                        .no_auto_import
                        .functions
                        .iter()
                        .map(|f| (f.name, f.arity))
                        .collect(),
                    interner,
                    written,
                    is_auto_import,
                    native_types,
                };
                walk_module(&mut rewrite, module);
            }
            _ => {}
        }
    }
    expand_record_forms(module, interner);
    expand_map_comprehensions(module, interner);
}

fn intern(interner: &mut DefaultStringInterner, name: &str) -> AtomId {
    AtomId(interner.get_or_intern(name).to_usize() as u32)
}

fn resolve(interner: &DefaultStringInterner, id: AtomId) -> Option<&str> {
    interner.resolve(DefaultSymbol::try_from_usize(id.0 as usize)?)
}

fn operator_name(op: BinOp) -> &'static str {
    match op {
        BinOp::Add => "+",
        BinOp::Sub => "-",
        BinOp::Mul => "*",
        BinOp::Div => "/",
        BinOp::IntDiv => "div",
        BinOp::Rem => "rem",
        BinOp::Eq => "==",
        BinOp::ExactEq => "=:=",
        BinOp::NotEq => "/=",
        BinOp::ExactNotEq => "=/=",
        BinOp::Lt => "<",
        BinOp::Gt => ">",
        BinOp::LtEq => "=<",
        BinOp::GtEq => ">=",
        BinOp::And => "and",
        BinOp::Or => "or",
        BinOp::Xor => "xor",
        BinOp::Andalso => "andalso",
        BinOp::Orelse => "orelse",
        BinOp::Band => "band",
        BinOp::Bor => "bor",
        BinOp::Bxor => "bxor",
        BinOp::Bsl => "bsl",
        BinOp::Bsr => "bsr",
        BinOp::ListAppend => "++",
        BinOp::ListSubtract => "--",
    }
}

/// A body rewrite: change `expr` in place and return true, or return false
/// to have its parts visited.
trait Rewrite {
    fn rewrite(&mut self, expr: &mut Expr) -> bool;

    /// Called with `true` on entering a guard and `false` on leaving it.
    fn in_guard(&mut self, _entered: bool) {}
}

fn walk_module(rewrite: &mut impl Rewrite, module: &mut Module) {
    for function in &mut module.functions {
        for clause in &mut function.clauses {
            walk_function_clause(rewrite, clause);
        }
    }
    for record in &mut module.records {
        for field in &mut record.fields {
            if let Some(default) = &mut field.default {
                walk(rewrite, default);
            }
        }
    }
}

fn walk_function_clause(rewrite: &mut impl Rewrite, clause: &mut FunctionClause) {
    if let Some(guard) = &mut clause.guard {
        walk_guard(rewrite, guard);
    }
    walk_body(rewrite, &mut clause.body);
}

fn walk_body(rewrite: &mut impl Rewrite, body: &mut [Expr]) {
    for expr in body {
        walk(rewrite, expr);
    }
}

fn walk_guard(rewrite: &mut impl Rewrite, guard: &mut Guard) {
    rewrite.in_guard(true);
    walk_guard_tests(rewrite, guard);
    rewrite.in_guard(false);
}

fn walk_guard_tests(rewrite: &mut impl Rewrite, guard: &mut Guard) {
    match guard {
        Guard::Test(expr) => walk(rewrite, expr),
        Guard::Conjunction(exprs) => walk_body(rewrite, exprs),
        Guard::Disjunction(guards) => guards.iter_mut().for_each(|g| walk_guard_tests(rewrite, g)),
    }
}

fn walk_clause(rewrite: &mut impl Rewrite, guard: &mut Option<Guard>, body: &mut [Expr]) {
    if let Some(guard) = guard {
        walk_guard(rewrite, guard);
    }
    walk_body(rewrite, body);
}

fn walk_case_clauses(rewrite: &mut impl Rewrite, clauses: &mut [CaseClause]) {
    for clause in clauses {
        walk_clause(rewrite, &mut clause.guard, &mut clause.body);
    }
}

fn walk_qualifiers(rewrite: &mut impl Rewrite, qualifiers: &mut [LcQualifier]) {
    for qualifier in qualifiers {
        match qualifier {
            LcQualifier::Generator(_, source, _)
            | LcQualifier::BinGenerator(_, source, _)
            | LcQualifier::MapGenerator { source, .. }
            | LcQualifier::Filter(source, _) => walk(rewrite, source),
        }
    }
}

/// Visit every expression the module can evaluate. Patterns are skipped:
/// neither transform has anything to rewrite in them.
fn walk(rewrite: &mut impl Rewrite, expr: &mut Expr) {
    let mut pending = Vec::new();
    let mut next = Some(expr);
    while let Some(expr) = next {
        if !rewrite.rewrite(expr) {
            match expr {
                Expr::Tuple(elems, _) => pending.extend(elems.iter_mut().rev()),
                Expr::Cons(left, right, _) | Expr::BinOp(_, left, right, _) => {
                    pending.extend([&mut **right, &mut **left]);
                }
                _ => walk_other_children(rewrite, expr),
            }
        }
        next = pending.pop();
    }
}

/// Walk the parts of an expression that `rewrite` has already declined.
fn walk_other_children(rewrite: &mut impl Rewrite, expr: &mut Expr) {
    match expr {
        Expr::Integer(..)
        | Expr::Char(..)
        | Expr::BigInteger(..)
        | Expr::Float(..)
        | Expr::Atom(..)
        | Expr::String(..)
        | Expr::Nil(_)
        | Expr::Variable(..)
        | Expr::RecordIndex { .. } => {}
        Expr::FunRef(target, _) => {
            if let FunRefTarget::DynamicRemote(module, function, arity) = target {
                walk(rewrite, module);
                walk(rewrite, function);
                walk(rewrite, arity);
            }
        }
        Expr::Block(exprs, _) => walk_body(rewrite, exprs),
        Expr::Tuple(..) | Expr::Cons(..) | Expr::BinOp(..) => unreachable!(),
        Expr::Send(left, right, _) | Expr::Remote(left, right, _) => {
            walk(rewrite, left);
            walk(rewrite, right);
        }
        Expr::UnaryOp(_, inner, _)
        | Expr::Match(_, inner, _)
        | Expr::Throw(inner, _)
        | Expr::Catch(inner, _)
        | Expr::RecordAccess { base: inner, .. } => walk(rewrite, inner),
        Expr::Case(scrutinee, clauses, _) => {
            walk(rewrite, scrutinee);
            walk_case_clauses(rewrite, clauses);
        }
        Expr::If(clauses, _) => {
            for clause in clauses {
                walk_guard(rewrite, &mut clause.guard);
                walk_body(rewrite, &mut clause.body);
            }
        }
        Expr::Receive(clauses, after, _) => {
            walk_case_clauses(rewrite, clauses);
            if let Some(AfterClause { timeout, body, .. }) = after {
                walk(rewrite, timeout);
                walk_body(rewrite, body);
            }
        }
        Expr::Call(target, args, _) => {
            match target {
                CallTarget::Local(..) | CallTarget::Variable(..) => {}
                CallTarget::Remote(module, function) => {
                    walk(rewrite, module);
                    walk(rewrite, function);
                }
                CallTarget::Expr(callee) => walk(rewrite, callee),
            }
            walk_body(rewrite, args);
        }
        Expr::Binary(segments, _) => {
            for segment in segments {
                walk(rewrite, &mut segment.value);
                if let Some(size) = &mut segment.size {
                    walk(rewrite, size);
                }
            }
        }
        Expr::Map(fields, _) => {
            for field in fields {
                walk(rewrite, &mut field.key);
                walk(rewrite, &mut field.value);
            }
        }
        Expr::MapUpdate(base, fields, _) => {
            walk(rewrite, base);
            for field in fields {
                walk(rewrite, &mut field.key);
                walk(rewrite, &mut field.value);
            }
        }
        Expr::ListComp(template, qualifiers, _) | Expr::BinComp(template, qualifiers, _) => {
            walk(rewrite, template);
            walk_qualifiers(rewrite, qualifiers);
        }
        Expr::MapComp(field, qualifiers, _) => {
            walk(rewrite, &mut field.key);
            walk(rewrite, &mut field.value);
            walk_qualifiers(rewrite, qualifiers);
        }
        Expr::Try {
            body,
            of_clauses,
            catch_clauses,
            after_body,
            ..
        } => {
            walk_body(rewrite, body);
            walk_case_clauses(rewrite, of_clauses);
            for clause in catch_clauses {
                walk_clause(rewrite, &mut clause.guard, &mut clause.body);
            }
            if let Some(after) = after_body {
                walk_body(rewrite, after);
            }
        }
        Expr::Fun(_, clauses, _) => {
            for clause in clauses {
                walk_function_clause(rewrite, clause);
            }
        }
        Expr::RecordCreate { fields, .. } => {
            for field in fields {
                walk(rewrite, &mut field.value);
            }
        }
        Expr::RecordUpdate { base, fields, .. } => {
            walk(rewrite, base);
            for field in fields {
                walk(rewrite, &mut field.value);
            }
        }
        Expr::Maybe {
            body, else_clauses, ..
        } => {
            for item in body {
                match item {
                    MaybeExpr::Expr(inner) | MaybeExpr::CondMatch(_, inner, _) => {
                        walk(rewrite, inner)
                    }
                }
            }
            walk_case_clauses(rewrite, else_clauses);
        }
        Expr::MacroCall { args, .. } => {
            if let Some(args) = args {
                walk_body(rewrite, args);
            }
        }
    }
}

/// PropEr's `vararg`: each local call `'MAKE_FUN'(Arity, Handler, Err)` becomes
///
/// ```erlang
/// case Arity of
///     0 -> fun() -> Handler([]) end;
///     1 -> fun(X1) -> Handler([X1]) end;
///     2 -> fun(X2, X1) -> Handler([X2, X1]) end;
///     ...
///     20 -> fun(X20, ..., X1) -> Handler([X20, ..., X1]) end;
///     _ -> Err()
/// end
/// ```
///
/// Like the original, it works on syntax: `Handler` is copied into every
/// clause, and the three arguments themselves are not searched for further
/// calls.
struct Vararg {
    make_fun: AtomId,
    params: Vec<AtomId>,
}

impl Rewrite for Vararg {
    fn rewrite(&mut self, expr: &mut Expr) -> bool {
        let Expr::Call(CallTarget::Local(name, _), args, span) = expr else {
            return false;
        };
        if *name != self.make_fun || args.len() != 3 {
            return false;
        }
        let span = *span;
        let mut args = std::mem::take(args).into_iter();
        let (arity, handler, err) = (
            args.next().unwrap(),
            args.next().unwrap(),
            args.next().unwrap(),
        );
        *expr = self.wrapper(arity, handler, err, span);
        true
    }
}

impl Vararg {
    /// Every generated node takes the span of the `'MAKE_FUN'` call, so
    /// diagnostics in the expansion point at the code that produced it.
    fn wrapper(&self, arity: Expr, handler: Expr, err: Expr, span: Span) -> Expr {
        let mut clauses: Vec<CaseClause> = (0..=VARARG_MAX_ARITY)
            .map(|n| {
                let params = &self.params[..n];
                let args = params.iter().fold(Expr::Nil(span), |tail, &param| {
                    Expr::Cons(Expr::Variable(param, span).into(), tail.into(), span)
                });
                let call = Expr::Call(call_target(handler.clone()), vec![args], span);
                let fun = Expr::Fun(
                    None,
                    vec![FunctionClause {
                        name_span: span,
                        params_span: span,
                        patterns: params
                            .iter()
                            .rev()
                            .map(|&param| Pattern::Variable(param, span))
                            .collect(),
                        guard: None,
                        body: vec![call],
                        span,
                    }],
                    span,
                );
                CaseClause {
                    pattern: Pattern::Integer(n as i64, span),
                    guard: None,
                    body: vec![fun],
                    span,
                }
            })
            .collect();
        clauses.push(CaseClause {
            pattern: Pattern::Wildcard(span),
            guard: None,
            body: vec![Expr::Call(call_target(err), Vec::new(), span)],
            span,
        });
        Expr::Case(Box::new(arity), clauses, span)
    }
}

/// The callee of a generated `Callee(Args)`, shaped as the parser would read
/// that source: a variable or a local function name, else any expression.
fn call_target(callee: Expr) -> CallTarget {
    match callee {
        Expr::Variable(name, span) => CallTarget::Variable(name, span),
        Expr::Atom(name, span) => CallTarget::Local(name, span),
        other => CallTarget::Expr(Box::new(other)),
    }
}

/// The type part of PropEr's `proper_transformer` (its export part is in the
/// parser). In the type argument of `proper:forall/2` and
/// `proper_types:bind/3`, which `?FORALL`, `?LET` and `?LETSHRINK` expand to,
/// a local call that names no function of the module, import or auto-imported
/// BIF refers to an Erlang type. The transform passes it to
/// `proper_types:native_type/2` as text, or as a compiled type form when
/// building the native type server alongside the property.
///
/// The original looks inside other modules' compiled code to treat a remote
/// call to an exported type the same way. Nera keeps remote calls as calls.
struct ProperTransformer<'a> {
    proper: AtomId,
    forall: AtomId,
    proper_types: AtomId,
    bind: AtomId,
    native_type: AtomId,
    module: AtomId,
    /// The module's functions and imports.
    calls: HashSet<(AtomId, u32)>,
    no_auto_import: HashSet<(AtomId, u32)>,
    interner: &'a mut DefaultStringInterner,
    written: &'a dyn Fn(Span) -> Option<String>,
    is_auto_import: &'a dyn Fn(&str, u32) -> bool,
    native_types: bool,
}

impl Rewrite for ProperTransformer<'_> {
    fn rewrite(&mut self, expr: &mut Expr) -> bool {
        let Expr::Call(CallTarget::Remote(module, function), args, _) = expr else {
            return false;
        };
        let (Expr::Atom(module, _), Expr::Atom(function, _)) = (module.as_ref(), function.as_ref())
        else {
            return false;
        };
        if (*module, *function, args.len()) == (self.proper, self.forall, 2) {
            self.rewrite_type(&mut args[0]);
            walk(self, &mut args[1]);
            true
        } else if (*module, *function, args.len()) == (self.proper_types, self.bind, 3) {
            // The third argument, ShrinkToParts, is left as written.
            self.rewrite_type(&mut args[0]);
            walk(self, &mut args[1]);
            true
        } else {
            false
        }
    }
}

impl ProperTransformer<'_> {
    fn native_type_form(&mut self, expr: &Expr, name: AtomId, span: Span) -> Expr {
        let mut forms = crate::type_forms::Forms::new(&[], &|_| "", self.interner, span);
        let (tag, form) = match forms.expression(expr) {
            Some(form) => ("$nera_type_form", form),
            None => ("$nera_unparsed_type", Expr::Atom(name, span)),
        };
        let tag = forms.atom(tag);
        Expr::tuple(vec![tag, form], span)
    }

    fn rewrite_type(&mut self, expr: &mut Expr) {
        let mut pending = vec![expr];
        while let Some(expr) = pending.pop() {
            if let Expr::Call(CallTarget::Local(name, name_span), args, span) = expr {
                let call = (*name, args.len() as u32);
                let auto_imported = || {
                    resolve(self.interner, call.0)
                        .is_some_and(|name| (self.is_auto_import)(name, call.1))
                        && !self.no_auto_import.contains(&call)
                };
                if !self.calls.contains(&call) && !auto_imported() {
                    let span = *span;
                    let ty = if self.native_types {
                        // Different macro expansions can share source spans.
                        self.native_type_form(expr, call.0, span)
                    } else if let Some(text) = (self.written)(*name_span) {
                        Expr::String(text, span)
                    } else {
                        continue;
                    };
                    *expr = Expr::Call(
                        CallTarget::Remote(
                            Box::new(Expr::Atom(self.proper_types, span)),
                            Box::new(Expr::Atom(self.native_type, span)),
                        ),
                        vec![Expr::Atom(self.module, span), ty],
                        span,
                    );
                    continue;
                }
            }
            match expr {
                Expr::Cons(head, tail, _) | Expr::BinOp(BinOp::ListAppend, head, tail, _) => {
                    pending.extend([&mut **tail, &mut **head]);
                }
                Expr::Tuple(args, _) => pending.extend(args.iter_mut().rev()),
                Expr::Call(CallTarget::Local(..), args, _) => {
                    pending.extend(args.iter_mut().rev());
                }
                Expr::Call(CallTarget::Remote(module, function), args, _) => {
                    if matches!(
                        (module.as_ref(), function.as_ref()),
                        (Expr::Atom(..), Expr::Atom(..))
                    ) {
                        pending.extend(args.iter_mut().rev());
                    }
                }
                _ => {}
            }
        }
    }
}

/// `erl_expand_records` for the forms that read a record definition at
/// compile time: `is_record(T, R)`, `is_record(T, R, N)`, `record_info(fields, R)`
/// and `record_info(size, R)`; `is_record` may also be written `erlang:is_record`
/// (`erlang:record_info` does not exist on BEAM). A form is
/// left as written when its record is undefined, its arguments are not
/// literals, or the module defines or de-imports the local name; lowering then
/// reports it as unsupported.
fn expand_record_forms(module: &mut Module, interner: &mut DefaultStringInterner) {
    let [is_record, record_info, erlang, is_tuple, tuple_size, element, fields, size, true_atom, false_atom] =
        [
            "is_record",
            "record_info",
            "erlang",
            "is_tuple",
            "tuple_size",
            "element",
            "fields",
            "size",
            "true",
            "false",
        ]
        .map(|name| intern(interner, name));
    let mut rewrite = RecordForms {
        is_record,
        record_info,
        erlang,
        is_tuple,
        tuple_size,
        element,
        fields,
        size,
        true_atom,
        false_atom,
        records: module
            .records
            .iter()
            .map(|r| (r.name, r.fields.iter().map(|f| f.name).collect()))
            .collect(),
        local: module.functions.iter().map(|f| (f.name, f.arity)).collect(),
        no_auto_import_all: module.no_auto_import.all,
        no_auto_import: module
            .no_auto_import
            .functions
            .iter()
            .map(|f| (f.name, f.arity))
            .collect(),
        guard_depth: 0,
        used: HashSet::new(),
    };
    walk_module(&mut rewrite, module);
    module.expanded_record_forms = rewrite.used;
}

struct RecordForms {
    is_record: AtomId,
    record_info: AtomId,
    erlang: AtomId,
    is_tuple: AtomId,
    tuple_size: AtomId,
    element: AtomId,
    fields: AtomId,
    size: AtomId,
    true_atom: AtomId,
    false_atom: AtomId,
    records: std::collections::HashMap<AtomId, Vec<AtomId>>,
    local: HashSet<(AtomId, u32)>,
    no_auto_import_all: bool,
    no_auto_import: HashSet<(AtomId, u32)>,
    guard_depth: u32,
    used: HashSet<AtomId>,
}

impl Rewrite for RecordForms {
    fn in_guard(&mut self, entered: bool) {
        if entered {
            self.guard_depth += 1
        } else {
            self.guard_depth -= 1
        }
    }

    fn rewrite(&mut self, expr: &mut Expr) -> bool {
        let Expr::Call(target, args, span) = expr else {
            return false;
        };
        let key = (
            match target {
                CallTarget::Local(name, _) => *name,
                CallTarget::Remote(module, function) => {
                    match (module.as_ref(), function.as_ref()) {
                        (Expr::Atom(module, _), Expr::Atom(function, _))
                            if *module == self.erlang =>
                        {
                            *function
                        }
                        _ => return false,
                    }
                }
                _ => return false,
            },
            args.len() as u32,
        );
        if key.0 != self.is_record && key.0 != self.record_info {
            return false;
        }
        let local_call = matches!(target, CallTarget::Local(..));
        if !local_call && key.0 == self.record_info {
            return false;
        }
        if local_call
            && (self.local.contains(&key)
                || self.no_auto_import_all
                || self.no_auto_import.contains(&key))
        {
            return false;
        }
        let span = *span;
        let rewritten = match (key, args.as_slice()) {
            ((name, 2), [kind, Expr::Atom(record, _)]) if name == self.record_info => {
                let Some(fields) = self.records.get(record) else {
                    return false;
                };
                match kind {
                    Expr::Atom(kind, _) if *kind == self.fields => {
                        fields.iter().rev().fold(Expr::Nil(span), |tail, &field| {
                            Expr::Cons(Expr::Atom(field, span).into(), tail.into(), span)
                        })
                    }
                    Expr::Atom(kind, _) if *kind == self.size => {
                        Expr::Integer(fields.len() as i64 + 1, span)
                    }
                    _ => return false,
                }
            }
            ((name, 2), [_, Expr::Atom(record, _)]) if name == self.is_record => {
                let Some(fields) = self.records.get(record) else {
                    return false;
                };
                let (record, size) = (*record, fields.len() + 1);
                let term = self.take_term(args);
                self.record_test(term, record, size, span)
            }
            ((name, 3), [_, Expr::Atom(record, _), size]) if name == self.is_record => {
                let Some(size) = size.small_integer().filter(|&n| n >= 1) else {
                    return false;
                };
                let record = *record;
                let term = self.take_term(args);
                self.record_test(term, record, size as usize, span)
            }
            _ => return false,
        };
        if let ((_, _), [_, Expr::Atom(record, _), ..]) = (key, args.as_slice()) {
            self.used.insert(*record);
        }
        *expr = rewritten;
        true
    }
}

impl RecordForms {
    fn take_term(&mut self, args: &mut [Expr]) -> Expr {
        let mut term = std::mem::replace(&mut args[0], Expr::Nil(Span::new(0, 0)));
        walk(self, &mut term);
        term
    }

    /// In a guard: `is_tuple(T) andalso tuple_size(T) =:= N andalso element(1, T) =:= R`.
    /// In a body: `case T of {R, _, ...} -> true; _ -> false end`, which
    /// evaluates `T` once.
    fn record_test(&self, term: Expr, record: AtomId, size: usize, span: Span) -> Expr {
        let op = OperationSpan {
            expression: span,
            anchor: span,
        };
        if self.guard_depth == 0 {
            let mut pattern = vec![Pattern::Atom(record, span)];
            pattern.extend((1..size).map(|_| Pattern::Wildcard(span)));
            return Expr::Case(
                Box::new(term),
                vec![
                    CaseClause {
                        pattern: Pattern::Tuple(pattern, span),
                        guard: None,
                        body: vec![Expr::Atom(self.true_atom, span)],
                        span,
                    },
                    CaseClause {
                        pattern: Pattern::Wildcard(span),
                        guard: None,
                        body: vec![Expr::Atom(self.false_atom, span)],
                        span,
                    },
                ],
                span,
            );
        }
        let call = |function: AtomId, args: Vec<Expr>| {
            Expr::Call(
                CallTarget::Remote(
                    Box::new(Expr::Atom(self.erlang, span)),
                    Box::new(Expr::Atom(function, span)),
                ),
                args,
                span,
            )
        };
        let is_tuple = call(self.is_tuple, vec![term.clone()]);
        let tuple_size = Expr::BinOp(
            BinOp::ExactEq,
            call(self.tuple_size, vec![term.clone()]).into(),
            Expr::Integer(size as i64, span).into(),
            op,
        );
        let tag = Expr::BinOp(
            BinOp::ExactEq,
            call(self.element, vec![Expr::Integer(1, span), term]).into(),
            Expr::Atom(record, span).into(),
            op,
        );
        let rest = Expr::BinOp(BinOp::Andalso, tuple_size.into(), tag.into(), op);
        Expr::BinOp(BinOp::Andalso, is_tuple.into(), rest.into(), op)
    }
}

/// EEP 58 map comprehensions, by their definition in the OTP 29 reference
/// manual: `#{K => V || Qs}` is `maps:from_list([{K, V} || Qs])`, and the
/// generator `KP := VP <- Src` is `{KP, VP} <- maps:to_list(Src)` where a
/// source that is not a map raises `{bad_generator, Src}` as on BEAM.
/// `<:-` stays strict: a map entry matching neither pattern raises `badmatch`.
fn expand_map_comprehensions(module: &mut Module, interner: &mut DefaultStringInterner) {
    let [maps, from_list, to_list, erlang, error, bad_generator, is_map] = [
        "maps",
        "from_list",
        "to_list",
        "erlang",
        "error",
        "bad_generator",
        "is_map",
    ]
    .map(|name| intern(interner, name));
    let mut rewrite = MapComprehensions {
        maps,
        from_list,
        to_list,
        erlang,
        error,
        bad_generator,
        is_map,
        interner,
        count: 0,
    };
    walk_module(&mut rewrite, module);
}

struct MapComprehensions<'a> {
    maps: AtomId,
    from_list: AtomId,
    to_list: AtomId,
    erlang: AtomId,
    error: AtomId,
    bad_generator: AtomId,
    is_map: AtomId,
    interner: &'a mut DefaultStringInterner,
    count: usize,
}

impl Rewrite for MapComprehensions<'_> {
    fn rewrite(&mut self, expr: &mut Expr) -> bool {
        match expr {
            Expr::MapComp(field, qualifiers, span) => {
                let span = *span;
                let pair = Expr::tuple(vec![field.key.clone(), field.value.clone()], span);
                let list = Expr::ListComp(Box::new(pair), std::mem::take(qualifiers), span);
                *expr = self.call(self.maps, self.from_list, vec![list], span);
            }
            Expr::ListComp(_, qualifiers, _) | Expr::BinComp(_, qualifiers, _) => {
                for qualifier in qualifiers {
                    self.expand_generator(qualifier);
                }
            }
            _ => {}
        }
        false
    }
}

impl MapComprehensions<'_> {
    fn call(&self, module: AtomId, function: AtomId, args: Vec<Expr>, span: Span) -> Expr {
        Expr::Call(
            CallTarget::Remote(
                Box::new(Expr::Atom(module, span)),
                Box::new(Expr::Atom(function, span)),
            ),
            args,
            span,
        )
    }

    fn expand_generator(&mut self, qualifier: &mut LcQualifier) {
        let LcQualifier::MapGenerator {
            key,
            value,
            source,
            generator,
        } = qualifier
        else {
            return;
        };
        let span = generator.span;
        // Case clauses export what they bind in every clause, so each
        // generator needs its own name or a second one would compare, not bind.
        self.count += 1;
        let source_var = intern(self.interner, &format!("MapGenerator$Source{}", self.count));
        let var = || Expr::Variable(source_var, span);
        let guard = Guard::Test(Box::new(self.call(
            self.erlang,
            self.is_map,
            vec![var()],
            span,
        )));
        let source = std::mem::replace(source.as_mut(), Expr::Nil(span));
        let checked = Expr::Case(
            Box::new(source),
            vec![
                CaseClause {
                    pattern: Pattern::Variable(source_var, span),
                    guard: Some(guard),
                    body: vec![self.call(self.maps, self.to_list, vec![var()], span)],
                    span,
                },
                CaseClause {
                    pattern: Pattern::Variable(source_var, span),
                    guard: None,
                    body: vec![self.call(
                        self.erlang,
                        self.error,
                        vec![Expr::tuple(
                            vec![Expr::Atom(self.bad_generator, span), var()],
                            span,
                        )],
                        span,
                    )],
                    span,
                },
            ],
            span,
        );
        let pair = Pattern::Tuple(
            vec![
                std::mem::replace(key, Pattern::Wildcard(span)),
                std::mem::replace(value, Pattern::Wildcard(span)),
            ],
            span,
        );
        *qualifier = LcQualifier::Generator(pair, Box::new(checked), *generator);
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use crate::ast::{CallTarget, Expr};
    use crate::lexer::Lexer;
    use crate::parser::Parser;
    use crate::preproc::Preprocessor;

    /// Cowlib's `prop_split_test` failed to build because its `iolist()`
    /// type read as an undefined function. PropEr's proper_transformer makes
    /// such a call a native type, and keeps calls to imported and local
    /// generators, as in Cowlib's `token/0`.
    #[test]
    fn proper_transformer_makes_native_types_of_unknown_calls() {
        let source = concat!(
            "-module(cow_iolists).\n",
            "-define(FORALL(X,RawType,Prop), proper:forall(RawType, fun(X) -> Prop end)).\n",
            "-define(LET(X,RawType,Gen), proper_types:bind(RawType,fun(X) -> Gen end,false)).\n",
            "-import(proper_types, [non_neg_integer/0, non_empty/1, list/1, elements/1]).\n",
            "-compile({parse_transform, proper_transformer}).\n",
            "prop_split_test() ->\n",
            "    ?FORALL({N, Input}, {non_neg_integer(), iolist()}, is_tuple(split(N, Input))).\n",
            "split(N, Input) -> {N, Input}.\n",
            "token() -> ?LET(T, non_empty(list(tchar())), list_to_binary(T)).\n",
            "tchar() -> elements(\"abc\").\n",
        );
        let mut preprocessor = Preprocessor::new(source, Path::new("cow_iolists.erl"));
        let tokens = preprocessor
            .process(Lexer::lex_all(source).unwrap())
            .unwrap();
        let combined = preprocessor.take_combined_source();
        let mut parser = Parser::with_preprocessed(&combined, tokens, Default::default());
        let parsed = parser.parse_module();
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let mut module = parsed.module;
        parser.apply_parse_transforms(&mut module, &|_, _| false);

        let remote = |expr| remote_call(&parser, expr);
        let local = |expr| local_call(&parser, expr);

        let (forall, [Expr::Tuple(types, _), _]) =
            remote(&module.functions[0].clauses[0].body[0]).unwrap()
        else {
            panic!("expected proper:forall/2 with a tuple type");
        };
        assert_eq!(forall, "proper:forall");
        assert_eq!(local(&types[0]), Some(("non_neg_integer".to_owned(), 0)));
        let (native_type, [Expr::Atom(owner, _), Expr::String(text, _)]) =
            remote(&types[1]).unwrap()
        else {
            panic!(
                "expected iolist() to become a native type, found {:?}",
                types[1]
            );
        };
        assert_eq!(native_type, "proper_types:native_type");
        assert_eq!(parser.resolve(*owner), Some("cow_iolists"));
        assert_eq!(text, "iolist()");

        let (bind, [generator, ..]) = remote(&module.functions[2].clauses[0].body[0]).unwrap()
        else {
            panic!("expected proper_types:bind/3");
        };
        assert_eq!(bind, "proper_types:bind");
        let Some(Expr::Call(_, list, _)) =
            Some(generator).filter(|g| local(g) == Some(("non_empty".to_owned(), 1)))
        else {
            panic!("expected non_empty/1 to stay a call, found {generator:?}");
        };
        let Expr::Call(_, element, _) = &list[0] else {
            panic!("expected list/1, found {:?}", list[0])
        };
        assert_eq!(local(&list[0]), Some(("list".to_owned(), 1)));
        assert_eq!(local(&element[0]), Some(("tchar".to_owned(), 0)));
    }

    /// `"module:function"` and the arguments of a remote call to atoms.
    fn remote_call<'e>(parser: &Parser, expr: &'e Expr) -> Option<(String, &'e [Expr])> {
        let Expr::Call(CallTarget::Remote(module, function), args, _) = expr else {
            return None;
        };
        let (Expr::Atom(module, _), Expr::Atom(function, _)) = (module.as_ref(), function.as_ref())
        else {
            return None;
        };
        Some((
            format!(
                "{}:{}",
                parser.resolve(*module)?,
                parser.resolve(*function)?
            ),
            args,
        ))
    }

    /// The name and arity of a local call.
    fn local_call(parser: &Parser, expr: &Expr) -> Option<(String, usize)> {
        let Expr::Call(CallTarget::Local(name, _), args, _) = expr else {
            return None;
        };
        Some((parser.resolve(*name)?.to_owned(), args.len()))
    }

    fn transformed(source: &str) -> (Parser<'_>, crate::ast::Module) {
        let mut parser = Parser::new(source);
        let result = parser.parse_module();
        assert!(!result.has_errors(), "{:?}", result.errors);
        let mut module = result.module;
        parser.apply_parse_transforms(&mut module, &|_, _| true);
        (parser, module)
    }

    /// erl_expand_records turns record_info into the record's field list and
    /// size; a record that is not defined stays a call for lowering to reject.
    #[test]
    fn record_info_expands_from_the_record_definition() {
        let (parser, module) = transformed(
            "-module(p). -record(r, {a, b}). f() -> record_info(fields, r). g() -> record_info(size, r). h() -> record_info(fields, nope).",
        );
        let body = |n: usize| &module.functions[n].clauses[0].body[0];
        let Expr::Cons(head, tail, _) = body(0) else {
            panic!("expected a field list, found {:?}", body(0))
        };
        let (Expr::Atom(a, _), Expr::Cons(second, rest, _)) = (head.as_ref(), tail.as_ref()) else {
            panic!("expected [a, b], found {:?}", body(0))
        };
        assert_eq!(parser.resolve(*a), Some("a"));
        assert!(matches!(second.as_ref(), Expr::Atom(b, _) if parser.resolve(*b) == Some("b")));
        assert!(matches!(rest.as_ref(), Expr::Nil(_)));
        assert!(matches!(body(1), Expr::Integer(3, _)));
        assert_eq!(
            local_call(&parser, body(2)),
            Some(("record_info".to_owned(), 2))
        );
    }

    /// A local function named like the form wins, and `-compile(no_auto_import)`
    /// removes the BIF, so neither is a record test.
    #[test]
    fn record_forms_stay_calls_when_the_name_is_not_the_bif() {
        let (parser, module) = transformed(
            "-module(p). -record(r, {a}). f(X) -> is_record(X, r). is_record(_, _) -> local.",
        );
        assert_eq!(
            local_call(&parser, &module.functions[0].clauses[0].body[0]),
            Some(("is_record".to_owned(), 2))
        );
        let (parser, module) = transformed(
            "-module(p). -compile(no_auto_import). -record(r, {a}). f(X) -> is_record(X, r).",
        );
        assert_eq!(
            local_call(&parser, &module.functions[0].clauses[0].body[0]),
            Some(("is_record".to_owned(), 2))
        );
    }

    /// In a body the tested term is the scrutinee of a case, so it is
    /// evaluated once; in a guard it becomes the BIF tests erlc uses.
    #[test]
    fn is_record_expands_to_a_case_in_bodies_and_bif_tests_in_guards() {
        let (_, module) = transformed(
            "-module(p). -record(r, {a}). f(X) -> is_record(X, r). g(X) when is_record(X, r) -> ok.",
        );
        assert!(
            matches!(&module.functions[0].clauses[0].body[0], Expr::Case(_, clauses, _) if clauses.len() == 2)
        );
        let Some(crate::ast::Guard::Test(test)) = &module.functions[1].clauses[0].guard else {
            panic!("expected a guard test");
        };
        assert!(
            matches!(test.as_ref(), Expr::BinOp(crate::ast::BinOp::Andalso, ..)),
            "{test:?}"
        );
        assert!(module.expanded_record_forms.len() == 1);
    }

    /// EEP 58: `#{K => V || Qs}` is `maps:from_list([{K, V} || Qs])`, and a
    /// map generator reads the pairs of `maps:to_list` of a checked source.
    #[test]
    fn map_comprehension_becomes_from_list_over_pairs() {
        let (parser, module) = transformed("-module(p). f(M) -> #{K => V || K := V <- M}.");
        let (name, args) = remote_call(&parser, &module.functions[0].clauses[0].body[0]).unwrap();
        assert_eq!(name, "maps:from_list");
        let [Expr::ListComp(template, qualifiers, _)] = args else {
            panic!("expected one list comprehension: {args:?}")
        };
        assert!(matches!(template.as_ref(), Expr::Tuple(pair, _) if pair.len() == 2));
        let [crate::ast::LcQualifier::Generator(crate::ast::Pattern::Tuple(pair, _), source, _)] =
            qualifiers.as_slice()
        else {
            panic!("expected one pair generator: {qualifiers:?}");
        };
        assert_eq!(pair.len(), 2);
        assert!(matches!(source.as_ref(), Expr::Case(_, clauses, _) if clauses.len() == 2));
    }

    /// A module that does not declare vararg keeps its own 'MAKE_FUN'/3 calls.
    #[test]
    fn make_fun_stays_a_call_without_vararg() {
        let mut parser = Parser::new(
            "-module(probe). go(H, E) -> 'MAKE_FUN'(1, H, E). 'MAKE_FUN'(A, H, E) -> {A, H, E}.",
        );
        let mut module = parser.parse_module().module;
        parser.apply_parse_transforms(&mut module, &|_, _| false);
        let Expr::Call(CallTarget::Local(name, _), args, _) =
            &module.functions[0].clauses[0].body[0]
        else {
            panic!(
                "expected the written call, found {:?}",
                module.functions[0].clauses[0].body[0]
            );
        };
        assert_eq!(parser.resolve(*name), Some("MAKE_FUN"));
        assert_eq!(args.len(), 3);
    }
}
