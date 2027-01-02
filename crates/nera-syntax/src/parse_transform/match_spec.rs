use std::collections::HashMap;

use string_interner::DefaultStringInterner;

use super::{intern, operator_name, resolve, walk, walk_module, Rewrite};
use crate::ast::{
    AtomId, BinOp, CallTarget, Expr, FunctionClause, Guard, MapField, MapFieldOp, Module, Pattern,
    RecordDef, TupleStep, UnaryOp,
};
use crate::span::Span;

pub(super) fn apply(module: &mut Module, interner: &mut DefaultStringInterner) {
    let records = module
        .records
        .iter()
        .map(|record| (record.name, record.clone()))
        .collect();
    let mut transform = MatchSpec { interner, records };
    walk_module(&mut transform, module);
}

struct MatchSpec<'a> {
    interner: &'a mut DefaultStringInterner,
    records: HashMap<AtomId, RecordDef>,
}

struct BoundVariable<'a> {
    vars: &'a HashMap<AtomId, AtomId>,
    found: bool,
}

impl Rewrite for BoundVariable<'_> {
    fn rewrite(&mut self, expr: &mut Expr) -> bool {
        if let Expr::Variable(name, _) = expr {
            self.found |= self.vars.contains_key(name);
        }
        false
    }
}

impl Rewrite for MatchSpec<'_> {
    fn rewrite(&mut self, expr: &mut Expr) -> bool {
        let Expr::Call(CallTarget::Remote(module, function), args, span) = expr else {
            return false;
        };
        let (Expr::Atom(module, _), Expr::Atom(function, _)) = (module.as_ref(), function.as_ref())
        else {
            return false;
        };
        if resolve(self.interner, *module) != Some("ets")
            || resolve(self.interner, *function) != Some("fun2ms")
        {
            return false;
        }
        let [Expr::Fun(None, clauses, _)] = args.as_slice() else {
            return false;
        };
        let Some(result) = self.transform_fun(clauses, *span) else {
            return false;
        };
        *expr = result;
        true
    }
}

impl MatchSpec<'_> {
    fn atom(&mut self, name: &str, span: Span) -> Expr {
        Expr::Atom(intern(self.interner, name), span)
    }

    fn list(items: Vec<Expr>, span: Span) -> Expr {
        items.into_iter().rev().fold(Expr::Nil(span), |tail, item| {
            Expr::Cons(item.into(), tail.into(), span)
        })
    }

    /// Quote a list's heads in order, then its tail, without a stack frame
    /// per element.
    fn cells<T>(
        list: &T,
        split: impl Fn(&T) -> Option<(&T, &T, Span)>,
        mut quote: impl FnMut(&T) -> Option<Expr>,
    ) -> Option<Expr> {
        let mut heads = Vec::new();
        let mut rest = list;
        while let Some((head, tail, span)) = split(rest) {
            heads.push((quote(head)?, span));
            rest = tail;
        }
        let tail = quote(rest)?;
        Some(heads.into_iter().rev().fold(tail, |tail, (head, span)| {
            Expr::Cons(head.into(), tail.into(), span)
        }))
    }

    fn expr_cell(expr: &Expr) -> Option<(&Expr, &Expr, Span)> {
        match expr {
            Expr::Cons(head, tail, span) => Some((head.as_ref(), tail.as_ref(), *span)),
            _ => None,
        }
    }

    fn constant(&mut self, value: Expr, span: Span) -> Expr {
        let tag = self.atom("const", span);
        Expr::tuple(vec![tag, value], span)
    }

    fn transform_fun(&mut self, clauses: &[FunctionClause], span: Span) -> Option<Expr> {
        let mut result = Vec::new();
        for clause in clauses {
            let [head] = clause.patterns.as_slice() else {
                return None;
            };
            if !matches!(
                head,
                Pattern::Tuple(..)
                    | Pattern::Record { .. }
                    | Pattern::Variable(..)
                    | Pattern::Wildcard(..)
                    | Pattern::Match(..)
            ) {
                return None;
            }
            let mut vars = HashMap::new();
            let head = self.pattern(head, &mut vars, true)?;
            let guards = match &clause.guard {
                None => vec![vec![]],
                Some(guard) => self.guards(guard, &vars)?,
            };
            let body = clause
                .body
                .iter()
                .map(|expr| self.expression(expr, &vars))
                .collect::<Option<Vec<_>>>()?;
            for tests in guards {
                result.push(Expr::tuple(
                    vec![
                        head.clone(),
                        Self::list(tests, span),
                        Self::list(body.clone(), span),
                    ],
                    span,
                ));
            }
        }
        Some(Self::list(result, span))
    }

    fn pattern(
        &mut self,
        pattern: &Pattern,
        vars: &mut HashMap<AtomId, AtomId>,
        whole: bool,
    ) -> Option<Expr> {
        Some(match pattern {
            Pattern::Arithmetic(..) => self.pattern(pattern.folded(), vars, whole)?,
            Pattern::Wildcard(span) => self.atom("_", *span),
            Pattern::Variable(name, span) => self.head_variable(*name, *span, vars),
            Pattern::Integer(n, span) => Expr::Integer(*n, *span),
            Pattern::Char(literal, span) => Expr::Char(literal.clone(), *span),
            Pattern::BigInteger(n, span) => Expr::BigInteger(n.clone(), *span),
            Pattern::Float(n, span) => Expr::Float(*n, *span),
            Pattern::Atom(atom, span) => {
                let name = resolve(self.interner, *atom)?;
                if name
                    .strip_prefix('$')
                    .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                {
                    return None;
                }
                Expr::Atom(*atom, *span)
            }
            Pattern::String(text, span) => Expr::String(text.clone(), *span),
            Pattern::Nil(span) => Expr::Nil(*span),
            Pattern::Tuple(items, span) => Expr::tuple(
                items
                    .iter()
                    .map(|p| self.pattern(p, vars, false))
                    .collect::<Option<Vec<_>>>()?,
                *span,
            ),
            Pattern::Cons(..) => Self::cells(
                pattern,
                |pattern| match pattern {
                    Pattern::Cons(head, tail, span) => Some((head.as_ref(), tail.as_ref(), *span)),
                    _ => None,
                },
                |item| self.pattern(item, vars, false),
            )?,
            Pattern::Match(left, right, _) if whole => {
                let (name, inner) = match (left.as_ref(), right.as_ref()) {
                    (Pattern::Variable(name, _), inner) | (inner, Pattern::Variable(name, _)) => {
                        (*name, inner)
                    }
                    _ => return None,
                };
                let whole_atom = intern(self.interner, "$_");
                vars.insert(name, whole_atom);
                self.pattern(inner, vars, false)?
            }
            Pattern::Map(fields, span) => {
                let mut out = Vec::new();
                for field in fields {
                    out.push(MapField {
                        key: self.head_key(&field.key, vars)?,
                        value: self.pattern(&field.value, vars, false)?,
                        op: MapFieldOp::Assoc,
                        op_span: field.span,
                        span: field.span,
                    });
                }
                Expr::Map(out, *span)
            }
            Pattern::Record {
                record_name,
                fields,
                span,
            } => {
                let record = self.records.get(record_name)?.clone();
                let mut values = vec![Expr::Atom(*record_name, *span)];
                for field in &record.fields {
                    let pattern = fields
                        .iter()
                        .find(|f| f.field_name == Some(field.name))
                        .or_else(|| fields.iter().find(|f| f.field_name.is_none()));
                    values.push(match pattern {
                        Some(pattern) => self.pattern(&pattern.pattern, vars, false)?,
                        None => self.atom("_", *span),
                    });
                }
                Expr::tuple(values, *span)
            }
            _ => return None,
        })
    }

    fn head_variable(
        &mut self,
        name: AtomId,
        span: Span,
        vars: &mut HashMap<AtomId, AtomId>,
    ) -> Expr {
        let var = match vars.get(&name) {
            Some(var) => *var,
            None => {
                let next = vars
                    .values()
                    .filter(|v| resolve(self.interner, **v) != Some("$_"))
                    .count()
                    + 1;
                let var = intern(self.interner, &format!("${next}"));
                vars.insert(name, var);
                var
            }
        };
        Expr::Atom(var, span)
    }

    fn head_key(&mut self, key: &Expr, vars: &mut HashMap<AtomId, AtomId>) -> Option<Expr> {
        Some(match key {
            Expr::Variable(name, span) => self.head_variable(*name, *span, vars),
            Expr::Tuple(fields, span) => fields
                .try_fold(*span, |step| match step {
                    TupleStep::Leaf(field) => self.head_key(field, vars).ok_or(()),
                    TupleStep::Build(fields, span) => Ok(Expr::tuple(fields, span)),
                })
                .ok()?,
            Expr::Cons(..) => Self::cells(key, Self::expr_cell, |item| self.head_key(item, vars))?,
            Expr::Integer(..)
            | Expr::Char(..)
            | Expr::BigInteger(..)
            | Expr::Float(..)
            | Expr::Atom(..)
            | Expr::String(..)
            | Expr::Nil(..) => key.clone(),
            _ => return None,
        })
    }

    fn guards(&mut self, guard: &Guard, vars: &HashMap<AtomId, AtomId>) -> Option<Vec<Vec<Expr>>> {
        match guard {
            Guard::Test(expr) => Some(vec![vec![self.expression(expr, vars)?]]),
            Guard::Conjunction(exprs) => Some(vec![exprs
                .iter()
                .map(|e| self.expression(e, vars))
                .collect::<Option<Vec<_>>>()?]),
            Guard::Disjunction(guards) => {
                let mut clauses = Vec::new();
                for guard in guards {
                    clauses.extend(self.guards(guard, vars)?);
                }
                Some(clauses)
            }
        }
    }

    fn expression(&mut self, expr: &Expr, vars: &HashMap<AtomId, AtomId>) -> Option<Expr> {
        Some(match expr {
            Expr::Variable(name, span) => match vars.get(name) {
                Some(var) => Expr::Atom(*var, *span),
                None => self.constant(expr.clone(), *span),
            },
            Expr::Atom(atom, span) => {
                let name = resolve(self.interner, *atom)?;
                let special = name == "$_"
                    || name == "$$"
                    || name
                        .strip_prefix('$')
                        .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()));
                if special {
                    self.constant(expr.clone(), *span)
                } else {
                    expr.clone()
                }
            }
            Expr::Integer(..)
            | Expr::Char(..)
            | Expr::BigInteger(..)
            | Expr::Float(..)
            | Expr::String(..)
            | Expr::Nil(..) => expr.clone(),
            Expr::Binary(..) => {
                let mut value = expr.clone();
                let mut detector = BoundVariable { vars, found: false };
                walk(&mut detector, &mut value);
                if detector.found {
                    return None;
                }
                value
            }
            Expr::Tuple(..) | Expr::BinOp(..) => self.expression_tree(expr, vars)?,
            Expr::Cons(..) => {
                Self::cells(expr, Self::expr_cell, |item| self.expression(item, vars))?
            }
            Expr::Map(fields, span) => {
                let mut out = Vec::new();
                for field in fields {
                    out.push(MapField {
                        key: self.expression(&field.key, vars)?,
                        value: self.expression(&field.value, vars)?,
                        ..field.clone()
                    });
                }
                Expr::Map(out, *span)
            }
            Expr::UnaryOp(op, inner, span) => {
                let name = match op {
                    UnaryOp::Pos => "+",
                    UnaryOp::Neg => "-",
                    UnaryOp::Not => "not",
                    UnaryOp::Bnot => "bnot",
                };
                let tag = self.atom(name, span.expression);
                Expr::tuple(vec![tag, self.expression(inner, vars)?], span.expression)
            }
            Expr::Call(target, args, span) => {
                let name = match target {
                    CallTarget::Local(name, _) => *name,
                    CallTarget::Remote(module, function) => {
                        match (module.as_ref(), function.as_ref()) {
                            (Expr::Atom(module, _), Expr::Atom(function, _))
                                if resolve(self.interner, *module) == Some("erlang") =>
                            {
                                *function
                            }
                            _ => return None,
                        }
                    }
                    _ => return None,
                };
                let allowed = matches!(
                    (resolve(self.interner, name)?, args.len()),
                    (
                        "is_atom"
                            | "is_float"
                            | "is_integer"
                            | "is_list"
                            | "is_number"
                            | "is_pid"
                            | "is_port"
                            | "is_reference"
                            | "is_tuple"
                            | "is_map"
                            | "is_binary"
                            | "is_function"
                            | "abs"
                            | "hd"
                            | "tl"
                            | "length"
                            | "size"
                            | "bit_size"
                            | "byte_size"
                            | "map_size"
                            | "float"
                            | "trunc"
                            | "round"
                            | "node",
                        1
                    ) | (
                        "is_map_key" | "element" | "map_get" | "max" | "min" | "binary_part",
                        2
                    ) | ("binary_part", 3)
                        | ("self" | "node" | "is_seq_trace" | "get_tcw", 0)
                );
                if !allowed {
                    return None;
                }
                let mut fields = vec![Expr::Atom(name, *span)];
                for arg in args {
                    fields.push(self.expression(arg, vars)?);
                }
                Expr::tuple(fields, *span)
            }
            _ => return None,
        })
    }

    fn expression_tree(&mut self, expr: &Expr, vars: &HashMap<AtomId, AtomId>) -> Option<Expr> {
        enum Step<'a> {
            Visit(&'a Expr),
            Operator(Expr, Span),
            Tuple(usize, Span),
        }
        let mut pending = vec![Step::Visit(expr)];
        let mut quoted = Vec::new();
        while let Some(step) = pending.pop() {
            match step {
                Step::Visit(Expr::BinOp(op, left, right, span)) => {
                    if matches!(op, BinOp::ListAppend | BinOp::ListSubtract) {
                        return None;
                    }
                    let span = span.expression;
                    let tag = self.atom(operator_name(*op), span);
                    pending.extend([
                        Step::Operator(tag, span),
                        Step::Visit(right),
                        Step::Visit(left),
                    ]);
                }
                Step::Visit(Expr::Tuple(items, span)) => {
                    pending.push(Step::Tuple(items.len(), *span));
                    pending.extend(items.iter().rev().map(Step::Visit));
                }
                Step::Visit(expr) => quoted.push(self.expression(expr, vars)?),
                Step::Operator(tag, span) => {
                    let right = quoted.pop()?;
                    let left = quoted.pop()?;
                    quoted.push(Expr::tuple(vec![tag, left, right], span));
                }
                Step::Tuple(len, span) => {
                    let items = quoted.split_off(quoted.len() - len);
                    quoted.push(Expr::tuple(vec![Expr::tuple(items, span)], span));
                }
            }
        }
        quoted.pop()
    }
}
