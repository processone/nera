mod upsert;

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

fn result_term(name: &str, kind: &str) -> Term {
    let value = variable(name);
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

fn escape_call(kind: &str, name: Option<&str>) -> Term {
    let list_kind = kind.strip_prefix("list_").map(|inner| ("to_list", inner));
    let array_kind = kind.strip_prefix("array_").map(|inner| ("to_array", inner));
    let conversion = list_kind.or(array_kind);
    let field = match conversion {
        Some(("to_array", "string")) => "in_array_string",
        Some((_, inner)) => inner,
        None => kind,
    };
    let access = tree(
        "record_access",
        tuple(vec![
            atom("record_access"),
            variable("__SQLEscape"),
            syntax_atom("sql_escape"),
            syntax_atom(field),
        ]),
    );
    match conversion {
        Some((function, _)) => remote_call(
            "ejabberd_sql",
            function,
            vec![access, variable(name.expect("list parameters have names"))],
        ),
        None => application(access, name.map(variable).into_iter().collect()),
    }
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
struct ResultField {
    name: String,
    kind: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Query {
    parts: Vec<Part>,
    parameters: Vec<(Option<String>, &'static str)>,
    indices: Vec<usize>,
    param_pos: usize,
    results: Vec<ResultField>,
    res_pos: usize,
    need_timestamp_pass: bool,
    has_list: bool,
    host: Option<String>,
    used: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FieldMode {
    Key,
    Update,
    NoUpdate,
}

struct SqlField {
    name: String,
    mode: FieldMode,
    query: Query,
    span: Span,
}

impl Query {
    fn insert<'a>(table: &str, fields: impl Iterator<Item = &'a SqlField>) -> Self {
        let fields: Vec<_> = fields.collect();
        let mut parts = vec![
            Part::Text("INSERT INTO ".into()),
            Part::Text(table.into()),
            Part::Text("(".into()),
        ];
        for (index, field) in fields.iter().enumerate() {
            if index != 0 {
                parts.push(Part::Text(", ".into()));
            }
            parts.push(Part::Text(field.name.clone()));
        }
        parts.push(Part::Text(") VALUES (".into()));
        let mut parameters = Vec::new();
        let mut indices = Vec::new();
        for (index, field) in fields.iter().enumerate() {
            if index != 0 {
                parts.push(Part::Text(", ".into()));
            }
            parts.extend(field.query.parts.iter().cloned());
            parameters.extend(field.query.parameters.iter().cloned());
            indices.extend(field.query.indices.iter().copied());
        }
        parts.push(Part::Text(");".into()));
        Self {
            parts,
            parameters,
            indices,
            param_pos: 0,
            results: vec![],
            res_pos: 0,
            need_timestamp_pass: false,
            has_list: false,
            host: None,
            used: vec![],
        }
    }

    fn parse(source: &str, multihost: bool) -> Option<Self> {
        Self::parse_from(source, multihost, 0)
    }

    fn parse_from(source: &str, multihost: bool, param_pos: usize) -> Option<Self> {
        let mut query = Query {
            parts: vec![],
            parameters: vec![],
            indices: vec![],
            param_pos,
            results: vec![],
            res_pos: 0,
            need_timestamp_pass: false,
            has_list: false,
            host: None,
            used: vec![],
        };
        let chars: Vec<char> = source.chars().collect();
        let mut i = 0;
        let mut text = String::new();
        while i < chars.len() {
            if chars[i..].starts_with(&['%', 'E', 'S', 'C', 'A', 'P', 'E']) {
                if !text.is_empty() {
                    query.parts.push(Part::Text(std::mem::take(&mut text)));
                }
                let index = query.param_pos;
                query.parts.push(Part::Parameter {
                    index,
                    kind: "string",
                });
                query.parameters.push((None, "like_escape"));
                query.indices.push(index);
                query.param_pos += 1;
                i += 7;
                continue;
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
                    't' => "timestamp",
                    'H' if input => "host",
                    'l' if input => {
                        i += 1;
                        match chars.get(i)? {
                            's' => "list_string",
                            'd' => "list_integer",
                            'b' => "list_boolean",
                            _ => return None,
                        }
                    }
                    _ => return None,
                };
                i += 1;
                if input {
                    query.need_timestamp_pass |= kind == "timestamp";
                    query.has_list |= kind.starts_with("list_");
                    query.used.insert(0, name.clone());
                    if kind == "host" {
                        query.host = Some(name.clone());
                        if !multihost {
                            query.parts.push(Part::Text("0=0".into()));
                            continue;
                        }
                        query.parts.push(Part::Text("server_host=".into()));
                    }
                    let index = query.param_pos;
                    query.parts.push(Part::Parameter { index, kind });
                    query.parameters.push((Some(name), kind));
                    query.indices.push(index);
                    query.param_pos += 1;
                } else {
                    query.parts.push(Part::Text(name));
                    query.results.push(ResultField {
                        name: format!("__V{}", query.res_pos),
                        kind,
                    });
                    query.res_pos += 1;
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

    fn array_variant(&self) -> Option<Self> {
        let mut result = self.clone();
        let mut parts = Vec::new();
        for part in &self.parts {
            if matches!(part, Part::Parameter { kind, .. } if kind.starts_with("list_")) {
                let Some(Part::Text(previous)) = parts.last_mut() else {
                    return None;
                };
                let trimmed = previous.trim_end_matches(' ');
                if let Some(prefix) = trimmed.strip_suffix("in") {
                    if prefix.is_empty() || prefix.ends_with(' ') {
                        *previous = format!("{} = any(", prefix.trim_end_matches(' '));
                    }
                }
                parts.push(part.clone());
                parts.push(Part::Text(")".into()));
            } else {
                parts.push(part.clone());
            }
        }
        result.parts = parts;
        for (_, kind) in &mut result.parameters {
            *kind = match *kind {
                "list_string" => "array_string",
                "list_integer" => "array_integer",
                "list_boolean" => "array_boolean",
                other => other,
            };
        }
        Some(result)
    }

    fn state(&self) -> Term {
        let parts = self
            .parts
            .iter()
            .map(|part| match part {
                Part::Text(value) => tuple(vec![atom("str"), string(value)]),
                Part::Parameter { index, kind } => tuple(vec![
                    atom("var"),
                    integer(*index),
                    match kind.strip_prefix("list_") {
                        Some(inner) => tuple(vec![atom("list"), atom(inner)]),
                        None => atom(kind),
                    },
                ]),
            })
            .collect();
        let params = self.indices.iter().copied().map(integer).collect();
        let args = self
            .parameters
            .iter()
            .map(|(name, kind)| {
                escape_call(
                    if *kind == "host" { "string" } else { kind },
                    name.as_deref(),
                )
            })
            .collect();
        let vars: Vec<_> = self
            .results
            .iter()
            .map(|field| variable(&field.name))
            .collect();
        let results = self
            .results
            .iter()
            .map(|field| result_term(&field.name, field.kind))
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
            integer(self.param_pos),
            list(args),
            list(results),
            list(vars),
            integer(self.res_pos),
            host,
            list(self.used.iter().map(|name| string(name)).collect()),
            atom("true"),
            atom(if self.need_timestamp_pass {
                "true"
            } else {
                "false"
            }),
            atom("false"),
            atom(if self.has_list { "true" } else { "false" }),
        ])
    }
}

fn parse_fields(fields: &Expr, upsert: bool) -> Option<Vec<SqlField>> {
    let mut items = Vec::new();
    let mut tail = fields;
    while let Expr::Cons(head, next, _) = tail {
        let Expr::String(value, position) = &**head else {
            return None;
        };
        items.push((value.as_str(), *position));
        tail = next;
    }
    if !matches!(tail, Expr::Nil(_)) {
        return None;
    }
    let mut parsed = Vec::new();
    let mut position = 0;
    for (value, span) in items.into_iter().rev() {
        let (mode, value) = match value.chars().next() {
            Some('!') if upsert => (FieldMode::Key, &value[1..]),
            Some('-') if upsert => (FieldMode::NoUpdate, &value[1..]),
            Some('!' | '-') => return None,
            _ => (FieldMode::Update, value),
        };
        let (name, value) = value.split_once('=')?;
        let query = Query::parse_from(value, true, position)?;
        if !query.results.is_empty() || query.has_list {
            return None;
        }
        position = query.param_pos;
        parsed.push(SqlField {
            name: name.into(),
            mode,
            query,
            span,
        });
    }
    parsed.reverse();
    Some(parsed)
}

pub(super) struct Sql<'a> {
    pub atoms: &'a mut DefaultStringInterner,
    pub location: &'a dyn Fn(Span) -> (usize, usize),
    pub marker: AtomId,
    pub insert_marker: AtomId,
    pub upsert_marker: AtomId,
    pub module: AtomId,
}

impl Rewrite for Sql<'_> {
    fn rewrite(&mut self, expr: &mut Expr) -> bool {
        let Expr::Call(CallTarget::Local(name, _), args, _) = expr else {
            return false;
        };
        if *name == self.insert_marker {
            return self.insert(expr);
        }
        if *name == self.upsert_marker {
            return self.upsert(expr);
        }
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
        let span = *span;
        let timestamp = current.need_timestamp_pass
            || legacy.need_timestamp_pass
            || current.has_list
            || legacy.has_list;
        let Some(rewritten) =
            self.schema_check(&current, Some(span), &legacy, Some(span), span, timestamp)
        else {
            return false;
        };
        *expr = rewritten;
        true
    }
}

impl Sql<'_> {
    fn schema_check(
        &mut self,
        current: &Query,
        current_loc: Option<Span>,
        legacy: &Query,
        legacy_loc: Option<Span>,
        span: Span,
        timestamp: bool,
    ) -> Option<Expr> {
        let current_expr = self.backend_query(current, span, current_loc, timestamp)?;
        if current == legacy && current_loc == legacy_loc {
            return Some(current_expr);
        }
        let legacy_expr = self.backend_query(legacy, span, legacy_loc, timestamp)?;
        let module = self.atom("ejabberd_sql", span);
        let function = self.atom("use_multihost_schema", span);
        let schema = Expr::Call(
            CallTarget::Remote(Box::new(module), Box::new(function)),
            vec![],
            span,
        );
        let yes = Pattern::Atom(intern(self.atoms, "true"), span);
        let no = Pattern::Atom(intern(self.atoms, "false"), span);
        Some(Expr::Case(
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
        ))
    }

    fn insert(&mut self, expr: &mut Expr) -> bool {
        let Expr::Call(_, args, span) = expr else {
            return false;
        };
        let [Expr::String(table, _), fields] = &args[..] else {
            return false;
        };
        let Some(parsed) = parse_fields(fields, false) else {
            return false;
        };
        let timestamp = parsed.iter().any(|field| field.query.need_timestamp_pass);
        let current = Query::insert(table, parsed.iter());
        let legacy = Query::insert(
            table,
            parsed
                .iter()
                .filter(|field| field.name != "server_host" || table == "route"),
        );
        let current_loc = parsed.first().map(|field| field.span);
        let legacy_loc = parsed
            .iter()
            .find(|field| field.name != "server_host" || table == "route")
            .map(|field| field.span);
        let Some(rewritten) =
            self.schema_check(&current, current_loc, &legacy, legacy_loc, *span, timestamp)
        else {
            return false;
        };
        *expr = rewritten;
        true
    }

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

    fn result(&mut self, name: &str, kind: &str, span: Span) -> Expr {
        let value = self.var(name, span);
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

    fn backend_query(
        &mut self,
        query: &Query,
        span: Span,
        location: Option<Span>,
        timestamp: bool,
    ) -> Option<Expr> {
        if !timestamp {
            return Some(self.query(query, query.state().hash()?, span, location, false));
        }
        let pg_query = if query.has_list {
            query.array_variant()?
        } else {
            query.clone()
        };
        let pgsql = self.query(&pg_query, pg_query.state().hash()?, span, location, true);
        let any = self.query(query, query.state().hash()?, span, location, false);
        let pgsql_tag = self.atom("pgsql", span);
        let any_tag = self.atom("any", span);
        Some(self.list(
            vec![
                Expr::Tuple(vec![pgsql_tag, pgsql], span),
                Expr::Tuple(vec![any_tag, any], span),
            ],
            span,
        ))
    }

    fn query(
        &mut self,
        query: &Query,
        hash: u32,
        span: Span,
        location: Option<Span>,
        postgres: bool,
    ) -> Expr {
        let mut args = Vec::new();
        for (name, kind) in &query.parameters {
            let base = self.var("__SQLEscape", span);
            let record_name = intern(self.atoms, "sql_escape");
            let conversion = kind
                .strip_prefix("list_")
                .map(|inner| ("to_list", inner))
                .or_else(|| kind.strip_prefix("array_").map(|inner| ("to_array", inner)));
            let field = match conversion {
                Some(("to_array", "string")) => "in_array_string",
                Some((_, inner)) => inner,
                None if *kind == "host" => "string",
                None => kind,
            };
            let field_name = intern(self.atoms, field);
            let access = Expr::RecordAccess {
                base: Box::new(base),
                record_name,
                field_name,
                field_name_span: span,
                span,
            };
            let arguments = name
                .as_ref()
                .map(|name| self.var(name, span))
                .into_iter()
                .collect();
            if let Some((function, _)) = conversion {
                let module = self.atom("ejabberd_sql", span);
                let function = self.atom(function, span);
                let mut values = vec![access];
                values.extend(arguments);
                args.push(Expr::Call(
                    CallTarget::Remote(Box::new(module), Box::new(function)),
                    values,
                    span,
                ));
            } else {
                args.push(Expr::Call(
                    CallTarget::Expr(Box::new(access)),
                    arguments,
                    span,
                ));
            }
        }
        let args_body = self.list(args, span);
        let escape_pattern = self.pattern("__SQLEscape", span);
        let args_fn = self.function(vec![escape_pattern], args_body, span);

        let mut chunks = Vec::new();
        let mut text = String::new();
        for part in &query.parts {
            match part {
                Part::Text(value) => text.push_str(value),
                Part::Parameter { index, kind } => {
                    if !text.is_empty() {
                        chunks.push(self.binary(&text, span));
                        text.clear();
                    }
                    if postgres && *kind == "timestamp" {
                        chunks.push(self.binary("to_timestamp(", span));
                    }
                    chunks.push(self.var(&format!("__V{index}"), span));
                    if postgres && *kind == "timestamp" {
                        chunks.push(self.binary(", 'YYYY-MM-DD HH24:MI:SS')", span));
                    }
                }
            }
        }
        if !text.is_empty() {
            chunks.push(self.binary(&text, span));
        }
        let query_body = self.list(chunks, span);
        let params = query
            .indices
            .iter()
            .map(|i| self.pattern(&format!("__V{i}"), span))
            .collect();
        let params = self.pattern_list(params, span);
        let query_fn = self.function(vec![params], query_body, span);

        let result_vars: Vec<_> = query
            .results
            .iter()
            .map(|field| self.result(&field.name, field.kind, span))
            .collect();
        let result = Expr::Tuple(result_vars, span);
        let result_patterns = query
            .results
            .iter()
            .map(|field| self.pattern(&field.name, span))
            .collect();
        let result_patterns = self.pattern_list(result_patterns, span);
        let db_type = self.pattern("__DbType", span);
        let result_fn = self.function(vec![result_patterns, db_type], result, span);

        let position = match location {
            Some(location) => {
                let (line, column) = (self.location)(location);
                Expr::Tuple(
                    vec![
                        Expr::Integer(line as i64, span),
                        Expr::Integer(column as i64, span),
                    ],
                    span,
                )
            }
            None => self.atom("undefined", span),
        };
        let loc = Expr::Tuple(vec![Expr::Atom(self.module, span), position], span);
        let hash = self.binary(&format!("Q{hash}"), span);
        let fields = vec![
            self.field("hash", hash, span),
            self.field("args", args_fn, span),
            self.field("format_query", query_fn, span),
            self.field("format_res", result_fn, span),
            self.field(
                "flags",
                Expr::Integer(i64::from(query.has_list), span),
                span,
            ),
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
