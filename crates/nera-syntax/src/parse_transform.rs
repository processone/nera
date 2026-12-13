//! Parse transforms that rewrite function bodies, implemented by Nera itself.
//!
//! Nera never runs a transform module. It reproduces the effect of the ones it
//! knows on the parsed module, after `Parser::parse_module` and before
//! lowering. Transforms that only add exports act inside the parser instead.

use std::collections::HashSet;

use string_interner::{DefaultStringInterner, DefaultSymbol, Symbol};

use crate::ast::{
    AfterClause, AtomId, CallTarget, CaseClause, Expr, FunRefTarget, FunctionClause, Guard,
    LcQualifier, MaybeExpr, Module, Pattern,
};
use crate::span::Span;

/// PropEr's `?MAX_ARITY` (`proper_internal.hrl`): the largest arity its
/// `vararg` transform gives a generated fun.
const VARARG_MAX_ARITY: usize = 20;

/// Apply each known transform the module declares, in declaration order.
/// `written` gives the text of the call whose function name has that span;
/// `is_auto_import` is OTP's `erl_internal:bif/2`.
pub(crate) fn apply(
    module: &mut Module,
    interner: &mut DefaultStringInterner,
    written: &dyn Fn(Span) -> Option<String>,
    is_auto_import: &dyn Fn(&str, u32) -> bool,
    native_types: bool,
) {
    for transform in module.parse_transforms.clone() {
        match resolve(interner, transform) {
            Some("vararg") => {
                let mut rewrite = Vararg {
                    make_fun: intern(interner, "MAKE_FUN"),
                    // X1 is the last argument, as in PropEr's transform.
                    params: (1..=VARARG_MAX_ARITY).map(|n| intern(interner, &format!("X{n}"))).collect(),
                };
                walk_module(&mut rewrite, module);
            }
            Some("proper_transformer") => {
                let [proper, forall, proper_types, bind, native_type] =
                    ["proper", "forall", "proper_types", "bind", "native_type"].map(|name| intern(interner, name));
                let mut calls: HashSet<_> = module.functions.iter().map(|f| (f.name, f.arity)).collect();
                calls.extend(module.imports.iter().flat_map(|i| i.functions.iter().map(|f| (f.name, f.arity))));
                let mut rewrite = ProperTransformer {
                    proper,
                    forall,
                    proper_types,
                    bind,
                    native_type,
                    module: module.name,
                    calls,
                    // The transform reads only the listed form of no_auto_import.
                    no_auto_import: module.no_auto_import.functions.iter().map(|f| (f.name, f.arity)).collect(),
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
}

fn intern(interner: &mut DefaultStringInterner, name: &str) -> AtomId {
    AtomId(interner.get_or_intern(name).to_usize() as u32)
}

fn resolve(interner: &DefaultStringInterner, id: AtomId) -> Option<&str> {
    interner.resolve(DefaultSymbol::try_from_usize(id.0 as usize)?)
}

/// A body rewrite: change `expr` in place and return true, or return false
/// to have its parts visited.
trait Rewrite {
    fn rewrite(&mut self, expr: &mut Expr) -> bool;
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
    match guard {
        Guard::Test(expr) => walk(rewrite, expr),
        Guard::Conjunction(exprs) => walk_body(rewrite, exprs),
        Guard::Disjunction(guards) => guards.iter_mut().for_each(|g| walk_guard(rewrite, g)),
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

/// Visit every expression the module can evaluate. Patterns are skipped:
/// neither transform has anything to rewrite in them.
fn walk(rewrite: &mut impl Rewrite, expr: &mut Expr) {
    if rewrite.rewrite(expr) {
        return;
    }
    match expr {
        Expr::Integer(..)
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
        Expr::Tuple(exprs, _) | Expr::Block(exprs, _) => walk_body(rewrite, exprs),
        Expr::Cons(left, right, _) | Expr::BinOp(_, left, right, _) | Expr::Send(left, right, _) => {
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
            for qualifier in qualifiers {
                match qualifier {
                    LcQualifier::Generator(_, source, _)
                    | LcQualifier::BinGenerator(_, source, _)
                    | LcQualifier::Filter(source, _) => walk(rewrite, source),
                }
            }
        }
        Expr::Try { body, of_clauses, catch_clauses, after_body, .. } => {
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
        Expr::Maybe { body, else_clauses, .. } => {
            for item in body {
                match item {
                    MaybeExpr::Expr(inner) | MaybeExpr::CondMatch(_, inner, _) => walk(rewrite, inner),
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
        let (arity, handler, err) = (args.next().unwrap(), args.next().unwrap(), args.next().unwrap());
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
                    Expr::Cons(Box::new(Expr::Variable(param, span)), Box::new(tail), span)
                });
                let call = Expr::Call(call_target(handler.clone()), vec![args], span);
                let fun = Expr::Fun(None, vec![FunctionClause {
                    name_span: span,
                    params_span: span,
                    patterns: params.iter().rev().map(|&param| Pattern::Variable(param, span)).collect(),
                    guard: None,
                    body: vec![call],
                    span,
                }], span);
                CaseClause { pattern: Pattern::Integer(n as i64, span), guard: None, body: vec![fun], span }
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
        let (Expr::Atom(module, _), Expr::Atom(function, _)) = (module.as_ref(), function.as_ref()) else {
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
    fn native_type_form(&mut self, text: &str, span: Span) -> Expr {
        let spelling = |span: Span| &text[span.start..span.end];
        let form = crate::lexer::Lexer::lex_all(text).ok().and_then(|tokens| {
            crate::type_forms::Forms::new(&tokens, &spelling, self.interner, span).parse()
        });
        let (tag, form) = match form {
            Some(form) => ("$nera_type_form", form),
            None => ("$nera_unparsed_type", Expr::String(text.to_owned(), span)),
        };
        let tag = Expr::Atom(intern(self.interner, tag), span);
        Expr::Tuple(vec![tag, form], span)
    }

    fn rewrite_type(&mut self, expr: &mut Expr) {
        match expr {
            Expr::Tuple(elements, _) => elements.iter_mut().for_each(|e| self.rewrite_type(e)),
            Expr::Cons(head, tail, _) | Expr::BinOp(crate::ast::BinOp::ListAppend, head, tail, _) => {
                self.rewrite_type(head);
                self.rewrite_type(tail);
            }
            Expr::Call(CallTarget::Remote(module, function), args, _)
                if matches!((module.as_ref(), function.as_ref()), (Expr::Atom(..), Expr::Atom(..))) =>
            {
                args.iter_mut().for_each(|a| self.rewrite_type(a));
            }
            Expr::Call(CallTarget::Local(name, name_span), args, span) => {
                let call = (*name, args.len() as u32);
                let auto_imported = || {
                    resolve(self.interner, call.0).is_some_and(|name| (self.is_auto_import)(name, call.1))
                        && !self.no_auto_import.contains(&call)
                };
                if self.calls.contains(&call) || auto_imported() {
                    args.iter_mut().for_each(|a| self.rewrite_type(a));
                } else if let Some(text) = (self.written)(*name_span) {
                    // The original prints the call with erl_pp; the written
                    // text reads back as the same type.
                    let span = *span;
                    let ty = if self.native_types {
                        self.native_type_form(&text, span)
                    } else {
                        Expr::String(text, span)
                    };
                    *expr = Expr::Call(
                        CallTarget::Remote(
                            Box::new(Expr::Atom(self.proper_types, span)),
                            Box::new(Expr::Atom(self.native_type, span)),
                        ),
                        vec![Expr::Atom(self.module, span), ty],
                        span,
                    );
                }
            }
            _ => {}
        }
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
        let tokens = preprocessor.process(Lexer::lex_all(source).unwrap()).unwrap();
        let combined = preprocessor.take_combined_source();
        let mut parser = Parser::with_preprocessed(&combined, tokens, Default::default());
        let parsed = parser.parse_module();
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let mut module = parsed.module;
        parser.apply_parse_transforms(&mut module, &|_, _| false);

        let remote = |expr| remote_call(&parser, expr);
        let local = |expr| local_call(&parser, expr);

        let (forall, [Expr::Tuple(types, _), _]) = remote(&module.functions[0].clauses[0].body[0]).unwrap() else {
            panic!("expected proper:forall/2 with a tuple type");
        };
        assert_eq!(forall, "proper:forall");
        assert_eq!(local(&types[0]), Some(("non_neg_integer".to_owned(), 0)));
        let (native_type, [Expr::Atom(owner, _), Expr::String(text, _)]) = remote(&types[1]).unwrap() else {
            panic!("expected iolist() to become a native type, found {:?}", types[1]);
        };
        assert_eq!(native_type, "proper_types:native_type");
        assert_eq!(parser.resolve(*owner), Some("cow_iolists"));
        assert_eq!(text, "iolist()");

        let (bind, [generator, ..]) = remote(&module.functions[2].clauses[0].body[0]).unwrap() else {
            panic!("expected proper_types:bind/3");
        };
        assert_eq!(bind, "proper_types:bind");
        let Some(Expr::Call(_, list, _)) = Some(generator).filter(|g| local(g) == Some(("non_empty".to_owned(), 1))) else {
            panic!("expected non_empty/1 to stay a call, found {generator:?}");
        };
        let Expr::Call(_, element, _) = &list[0] else { panic!("expected list/1, found {:?}", list[0]) };
        assert_eq!(local(&list[0]), Some(("list".to_owned(), 1)));
        assert_eq!(local(&element[0]), Some(("tchar".to_owned(), 0)));
    }

    /// `"module:function"` and the arguments of a remote call to atoms.
    fn remote_call<'e>(parser: &Parser, expr: &'e Expr) -> Option<(String, &'e [Expr])> {
        let Expr::Call(CallTarget::Remote(module, function), args, _) = expr else { return None };
        let (Expr::Atom(module, _), Expr::Atom(function, _)) = (module.as_ref(), function.as_ref()) else {
            return None;
        };
        Some((format!("{}:{}", parser.resolve(*module)?, parser.resolve(*function)?), args))
    }

    /// The name and arity of a local call.
    fn local_call(parser: &Parser, expr: &Expr) -> Option<(String, usize)> {
        let Expr::Call(CallTarget::Local(name, _), args, _) = expr else { return None };
        Some((parser.resolve(*name)?.to_owned(), args.len()))
    }

    /// A module that does not declare vararg keeps its own 'MAKE_FUN'/3 calls.
    #[test]
    fn make_fun_stays_a_call_without_vararg() {
        let mut parser = Parser::new("-module(probe). go(H, E) -> 'MAKE_FUN'(1, H, E). 'MAKE_FUN'(A, H, E) -> {A, H, E}.");
        let mut module = parser.parse_module().module;
        parser.apply_parse_transforms(&mut module, &|_, _| false);
        let Expr::Call(CallTarget::Local(name, _), args, _) = &module.functions[0].clauses[0].body[0] else {
            panic!("expected the written call, found {:?}", module.functions[0].clauses[0].body[0]);
        };
        assert_eq!(parser.resolve(*name), Some("MAKE_FUN"));
        assert_eq!(args.len(), 3);
    }
}
