use super::{intern, Rewrite};
use crate::ast::{
    AtomId, BinSegment, BinSegmentType, CallTarget, CaseClause, Expr, FunctionClause, Guard,
    IfClause, OperationSpan, Pattern, RecordFieldAssign,
};
use crate::span::Span;
use string_interner::DefaultStringInterner;

use nera_runtime::{
    atom_table::global_atom_table, bif::bif_phash2, heap::ProcessHeap, term::ErlTerm,
};

#[derive(Clone, Debug, PartialEq, Eq)]
enum Term {
    Atom(String),
    Integer(i64),
    String(String),
    List(Vec<Term>),
    Tuple(Vec<Term>),
}

fn atom(name: &str) -> Term {
    Term::Atom(name.into())
}
fn integer(value: usize) -> Term {
    Term::Integer(value as i64)
}
fn tuple(values: Vec<Term>) -> Term {
    Term::Tuple(values)
}
fn list(values: Vec<Term>) -> Term {
    Term::List(values)
}
fn string(value: &str) -> Term {
    Term::String(value.into())
}

fn tree(kind: &str, data: Term) -> Term {
    tuple(vec![
        atom("tree"),
        atom(kind),
        tuple(vec![atom("attr"), integer(0), list(vec![]), atom("none")]),
        data,
    ])
}
fn variable(name: &str) -> Term {
    tree("variable", atom(name))
}
fn syntax_atom(name: &str) -> Term {
    tree("atom", atom(name))
}
fn application(callee: Term, args: Vec<Term>) -> Term {
    tree(
        "application",
        tuple(vec![atom("application"), callee, list(args)]),
    )
}
fn remote_call(module: &str, name: &str, args: Vec<Term>) -> Term {
    let target = tree(
        "module_qualifier",
        tuple(vec![
            atom("module_qualifier"),
            syntax_atom(module),
            syntax_atom(name),
        ]),
    );
    application(target, args)
}

fn result_term(index: usize, kind: &str) -> Term {
    let value = variable(&format!("__V{index}"));
    match kind {
        "string" => value,
        "boolean" => remote_call("ejabberd_sql", "to_bool", vec![value]),
        "timestamp" => remote_call(
            "ejabberd_sql",
            "to_timestamp",
            vec![value, variable("__DbType")],
        ),
        "integer" => {
            let is_binary = application(syntax_atom("is_binary"), vec![value.clone()]);
            let converted = application(syntax_atom("binary_to_integer"), vec![value.clone()]);
            let clause = |guard, body| {
                tree(
                    "clause",
                    tuple(vec![
                        atom("clause"),
                        list(vec![]),
                        tree("conjunction", list(vec![guard])),
                        list(vec![body]),
                    ]),
                )
            };
            tree(
                "if_expr",
                list(vec![
                    clause(is_binary, converted),
                    clause(syntax_atom("true"), value),
                ]),
            )
        }
        _ => unreachable!(),
    }
}

fn escape_call(kind: &str, name: &str) -> Term {
    let access = tree(
        "record_access",
        tuple(vec![
            atom("record_access"),
            variable("__SQLEscape"),
            syntax_atom("sql_escape"),
            syntax_atom(kind),
        ]),
    );
    application(access, vec![variable(name)])
}

impl Term {
    fn allocate(&self, heap: &mut ProcessHeap) -> Option<ErlTerm> {
        match self {
            Term::Atom(name) => Some(ErlTerm::atom(global_atom_table().try_intern(name)?)),
            Term::Integer(value) => Some(ErlTerm::small_int(*value)),
            Term::String(value) => {
                let mut tail = ErlTerm::nil();
                for ch in value.chars().rev() {
                    tail = heap.alloc_cons(ErlTerm::small_int(ch as i64), tail);
                }
                Some(tail)
            }
            Term::List(values) => {
                let mut tail = ErlTerm::nil();
                for value in values.iter().rev() {
                    let head = value.allocate(heap)?;
                    tail = heap.alloc_cons(head, tail);
                }
                Some(tail)
            }
            Term::Tuple(values) => {
                let items = values
                    .iter()
                    .map(|value| value.allocate(heap))
                    .collect::<Option<Vec<_>>>()?;
                Some(heap.alloc_tuple(&items))
            }
        }
    }

    fn hash(&self) -> Option<u32> {
        let mut heap = ProcessHeap::new();
        let term = self.allocate(&mut heap)?;
        // The heap remains live and no collection runs while phash2 reads it.
        unsafe {
            bif_phash2(&mut heap, &[term])
                .ok()?
                .as_small_int()
                .map(|value| value as u32)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Part {
    Text(String),
    Parameter { index: usize, kind: &'static str },
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct Query {
    parts: Vec<Part>,
    parameters: Vec<(String, &'static str)>,
    results: Vec<&'static str>,
    host: Option<String>,
    used: Vec<String>,
}

impl Query {
    fn parse(source: &str, multihost: bool) -> Option<Self> {
        let mut query = Query {
            parts: vec![],
            parameters: vec![],
            results: vec![],
            host: None,
            used: vec![],
        };
        let chars: Vec<char> = source.chars().collect();
        let mut i = 0;
        let mut text = String::new();
        while i < chars.len() {
            if chars[i..].starts_with(&['%', 'E', 'S', 'C', 'A', 'P', 'E']) {
                return None;
            }
            if matches!(chars[i], '%' | '@') && chars.get(i + 1) == Some(&'(') {
                if !text.is_empty() {
                    query.parts.push(Part::Text(std::mem::take(&mut text)));
                }
                let input = chars[i] == '%';
                i += 2;
                let mut depth = 0;
                let mut name = String::new();
                while i < chars.len() {
                    match chars[i] {
                        ')' if depth == 0 => break,
                        '(' => depth += 1,
                        ')' => depth -= 1,
                        _ => (),
                    }
                    name.push(chars[i]);
                    i += 1;
                }
                if chars.get(i) != Some(&')') {
                    return None;
                }
                i += 1;
                let kind = match chars.get(i)? {
                    's' => "string",
                    'd' => "integer",
                    'b' => "boolean",
                    't' if !input => "timestamp",
                    'H' if input => "host",
                    _ => return None,
                };
                i += 1;
                if input {
                    query.used.insert(0, name.clone());
                    if kind == "host" {
                        query.host = Some(name.clone());
                        if !multihost {
                            query.parts.push(Part::Text("0=0".into()));
                            continue;
                        }
                        query.parts.push(Part::Text("server_host=".into()));
                    }
                    let index = query.parameters.len();
                    query.parts.push(Part::Parameter { index, kind });
                    query.parameters.push((name, kind));
                } else {
                    query.parts.push(Part::Text(name));
                    query.results.push(kind);
                }
            } else {
                text.push(chars[i]);
                i += 1;
            }
        }
        if !text.is_empty() {
            query.parts.push(Part::Text(text));
        }
        Some(query)
    }

    fn state(&self) -> Term {
        let parts = self
            .parts
            .iter()
            .map(|part| match part {
                Part::Text(value) => tuple(vec![atom("str"), string(value)]),
                Part::Parameter { index, kind } => {
                    tuple(vec![atom("var"), integer(*index), atom(kind)])
                }
            })
            .collect();
        let params = (0..self.parameters.len()).map(integer).collect();
        let args = self
            .parameters
            .iter()
            .map(|(name, kind)| escape_call(if *kind == "host" { "string" } else { kind }, name))
            .collect();
        let vars: Vec<_> = (0..self.results.len())
            .map(|index| variable(&format!("__V{index}")))
            .collect();
        let results = self
            .results
            .iter()
            .enumerate()
            .map(|(index, kind)| result_term(index, kind))
            .collect();
        let host = match &self.host {
            Some(name) => tuple(vec![atom("true"), string(name)]),
            None => atom("false"),
        };
        tuple(vec![
            atom("state"),
            atom("undefined"),
            list(parts),
            list(params),
            integer(self.parameters.len()),
            list(args),
            list(results),
            list(vars),
            integer(self.results.len()),
            host,
            list(self.used.iter().map(|name| string(name)).collect()),
            atom("true"),
            atom("false"),
            atom("false"),
            atom("false"),
        ])
    }
}

pub(super) struct Sql<'a> {
    pub atoms: &'a mut DefaultStringInterner,
    pub location: &'a dyn Fn(Span) -> (usize, usize),
    pub marker: AtomId,
    pub module: AtomId,
}

impl Rewrite for Sql<'_> {
    fn rewrite(&mut self, expr: &mut Expr) -> bool {
        let Expr::Call(CallTarget::Local(name, _), args, _) = expr else {
            return false;
        };
        if *name != self.marker || args.len() != 1 {
            return false;
        }
        let Expr::String(text, span) = &args[0] else {
            return false;
        };
        let Some(current) = Query::parse(text, true) else {
            return false;
        };
        let Some(legacy) = Query::parse(text, false) else {
            return false;
        };
        let Some(current_hash) = current.state().hash() else {
            return false;
        };
        let Some(legacy_hash) = legacy.state().hash() else {
            return false;
        };
        let span = *span;
        let current_expr = self.query(&current, current_hash, span);
        *expr = if current == legacy {
            current_expr
        } else {
            let legacy_expr = self.query(&legacy, legacy_hash, span);
            let module = self.atom("ejabberd_sql", span);
            let function = self.atom("use_multihost_schema", span);
            let schema = Expr::Call(
                CallTarget::Remote(Box::new(module), Box::new(function)),
                vec![],
                span,
            );
            let yes = Pattern::Atom(intern(self.atoms, "true"), span);
            let no = Pattern::Atom(intern(self.atoms, "false"), span);
            Expr::Case(
                Box::new(schema),
                vec![
                    CaseClause {
                        pattern: yes,
                        guard: None,
                        body: vec![current_expr],
                        span,
                    },
                    CaseClause {
                        pattern: no,
                        guard: None,
                        body: vec![legacy_expr],
                        span,
                    },
                ],
                span,
            )
        };
        true
    }
}

impl Sql<'_> {
    fn atom(&mut self, name: &str, span: Span) -> Expr {
        Expr::Atom(intern(self.atoms, name), span)
    }

    fn var(&mut self, name: &str, span: Span) -> Expr {
        Expr::Variable(intern(self.atoms, name), span)
    }

    fn pattern(&mut self, name: &str, span: Span) -> Pattern {
        Pattern::Variable(intern(self.atoms, name), span)
    }

    fn list(&self, values: Vec<Expr>, span: Span) -> Expr {
        values
            .into_iter()
            .rev()
            .fold(Expr::Nil(span), |tail, item| {
                Expr::Cons(Box::new(item), Box::new(tail), span)
            })
    }

    fn pattern_list(&self, values: Vec<Pattern>, span: Span) -> Pattern {
        values
            .into_iter()
            .rev()
            .fold(Pattern::Nil(span), |tail, item| {
                Pattern::Cons(Box::new(item), Box::new(tail), span)
            })
    }

    fn binary(&self, value: &str, span: Span) -> Expr {
        Expr::Binary(
            vec![BinSegment {
                value: Expr::String(value.into(), span),
                size: None,
                type_spec: BinSegmentType::default(),
                span,
            }],
            OperationSpan {
                expression: span,
                anchor: span,
            },
        )
    }

    fn function(&self, patterns: Vec<Pattern>, body: Expr, span: Span) -> Expr {
        Expr::Fun(
            None,
            vec![FunctionClause {
                name_span: span,
                params_span: span,
                patterns,
                guard: None,
                body: vec![body],
                span,
            }],
            span,
        )
    }

    fn field(&mut self, name: &str, value: Expr, span: Span) -> RecordFieldAssign {
        RecordFieldAssign {
            field_name: Some(intern(self.atoms, name)),
            field_name_span: span,
            value,
            span,
        }
    }

    fn result(&mut self, index: usize, kind: &str, span: Span) -> Expr {
        let value = self.var(&format!("__V{index}"), span);
        match kind {
            "string" => value,
            "boolean" | "timestamp" => {
                let module = self.atom("ejabberd_sql", span);
                let function = self.atom(
                    if kind == "boolean" {
                        "to_bool"
                    } else {
                        "to_timestamp"
                    },
                    span,
                );
                let mut args = vec![value];
                if kind == "timestamp" {
                    args.push(self.var("__DbType", span));
                }
                Expr::Call(
                    CallTarget::Remote(Box::new(module), Box::new(function)),
                    args,
                    span,
                )
            }
            "integer" => {
                let predicate = intern(self.atoms, "is_binary");
                let convert = intern(self.atoms, "binary_to_integer");
                let is_binary = Expr::Call(
                    CallTarget::Local(predicate, span),
                    vec![value.clone()],
                    span,
                );
                let converted =
                    Expr::Call(CallTarget::Local(convert, span), vec![value.clone()], span);
                let yes = self.atom("true", span);
                Expr::If(
                    vec![
                        IfClause {
                            guard: Guard::Test(Box::new(is_binary)),
                            body: vec![converted],
                            span,
                        },
                        IfClause {
                            guard: Guard::Test(Box::new(yes)),
                            body: vec![value],
                            span,
                        },
                    ],
                    span,
                )
            }
            _ => unreachable!(),
        }
    }

    fn query(&mut self, query: &Query, hash: u32, span: Span) -> Expr {
        let mut args = Vec::new();
        for (name, kind) in &query.parameters {
            let base = self.var("__SQLEscape", span);
            let record_name = intern(self.atoms, "sql_escape");
            let field_name = intern(self.atoms, if *kind == "host" { "string" } else { kind });
            let access = Expr::RecordAccess {
                base: Box::new(base),
                record_name,
                field_name,
                field_name_span: span,
                span,
            };
            let argument = self.var(name, span);
            args.push(Expr::Call(
                CallTarget::Expr(Box::new(access)),
                vec![argument],
                span,
            ));
        }
        let args_body = self.list(args, span);
        let escape_pattern = self.pattern("__SQLEscape", span);
        let args_fn = self.function(vec![escape_pattern], args_body, span);

        let mut chunks = Vec::new();
        let mut text = String::new();
        for part in &query.parts {
            match part {
                Part::Text(value) => text.push_str(value),
                Part::Parameter { index, .. } => {
                    if !text.is_empty() {
                        chunks.push(self.binary(&text, span));
                        text.clear();
                    }
                    chunks.push(self.var(&format!("__V{index}"), span));
                }
            }
        }
        if !text.is_empty() {
            chunks.push(self.binary(&text, span));
        }
        let query_body = self.list(chunks, span);
        let params = (0..query.parameters.len())
            .map(|i| self.pattern(&format!("__V{i}"), span))
            .collect();
        let params = self.pattern_list(params, span);
        let query_fn = self.function(vec![params], query_body, span);

        let result_vars: Vec<_> = query
            .results
            .iter()
            .enumerate()
            .map(|(i, kind)| self.result(i, kind, span))
            .collect();
        let result = Expr::Tuple(result_vars, span);
        let result_patterns = (0..query.results.len())
            .map(|i| self.pattern(&format!("__V{i}"), span))
            .collect();
        let result_patterns = self.pattern_list(result_patterns, span);
        let db_type = self.pattern("__DbType", span);
        let result_fn = self.function(vec![result_patterns, db_type], result, span);

        let (line, column) = (self.location)(span);
        let loc = Expr::Tuple(
            vec![
                Expr::Atom(self.module, span),
                Expr::Tuple(
                    vec![
                        Expr::Integer(line as i64, span),
                        Expr::Integer(column as i64, span),
                    ],
                    span,
                ),
            ],
            span,
        );
        let hash = self.binary(&format!("Q{hash}"), span);
        let fields = vec![
            self.field("hash", hash, span),
            self.field("args", args_fn, span),
            self.field("format_query", query_fn, span),
            self.field("format_res", result_fn, span),
            self.field("flags", Expr::Integer(0, span), span),
            self.field("loc", loc, span),
        ];
        Expr::RecordCreate {
            record_name: intern(self.atoms, "sql_query"),
            fields,
            span,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roster_query_state_hash_matches_otp_29() {
        let text =
            "select @(version)s from roster_version where username = %(LUser)s and %(LServer)H";
        let current = Query::parse(text, true).unwrap();
        let legacy = Query::parse(text, false).unwrap();
        assert_eq!(current.state().hash(), Some(117795104));
        assert_eq!(legacy.state().hash(), Some(101054048));
    }
}
