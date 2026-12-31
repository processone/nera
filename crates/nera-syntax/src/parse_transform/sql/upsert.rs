use super::{FieldMode, Part, Query, ResultField, SqlField};
use crate::span::Span;
use std::collections::HashMap;

#[derive(Clone)]
struct Piece {
    query: Query,
    loc: Option<Span>,
}

impl Piece {
    fn empty() -> Self {
        Self {
            query: Query {
                parts: vec![],
                parameters: vec![],
                indices: vec![],
                param_pos: 0,
                results: vec![],
                res_pos: 0,
                need_timestamp_pass: false,
                has_list: false,
                host: None,
                used: vec![],
            },
            loc: None,
        }
    }

    fn text(parts: &[&str]) -> Self {
        let mut piece = Self::empty();
        piece.query.parts = parts
            .iter()
            .map(|text| Part::Text((*text).into()))
            .collect();
        piece
    }

    fn field(field: &SqlField) -> Self {
        Self {
            query: field.query.clone(),
            loc: Some(field.span),
        }
    }

    fn assignment(field: &SqlField, name: &str) -> Self {
        let mut piece = Self::field(field);
        piece
            .query
            .parts
            .splice(0..0, [Part::Text(name.into()), Part::Text("=".into())]);
        piece
    }

    fn concat(pieces: Vec<Self>) -> Self {
        pieces
            .into_iter()
            .rev()
            .fold(Self::empty(), |right, mut left| {
                let mut next = left
                    .query
                    .indices
                    .iter()
                    .chain(&right.query.indices)
                    .copied()
                    .max()
                    .unwrap_or(0)
                    + 1;
                let mut mapping = HashMap::new();
                for index in &left.query.indices {
                    if right.query.indices.contains(index) {
                        mapping.insert(*index, next);
                        next += 1;
                    }
                }
                for index in &mut left.query.indices {
                    if let Some(new) = mapping.get(index) {
                        *index = *new;
                    }
                }
                for part in &mut left.query.parts {
                    if let Part::Parameter { index, .. } = part {
                        if let Some(new) = mapping.get(index) {
                            *index = *new;
                        }
                    }
                }
                left.query.parts.extend(right.query.parts);
                left.query.indices.extend(right.query.indices);
                left.query.parameters.extend(right.query.parameters);
                left.query.results.extend(right.query.results);
                left.loc = left.loc.or(right.loc);
                left
            })
    }

    fn join(pieces: Vec<Self>, separator: &str) -> Self {
        let mut joined = Vec::new();
        for (index, piece) in pieces.into_iter().enumerate() {
            if index != 0 {
                joined.push(Self::text(&[separator]));
            }
            joined.push(piece);
        }
        Self::concat(joined)
    }
}

fn field_name<'a>(field: &'a SqlField, postgres: bool) -> &'a str {
    if postgres && field.name == "family" {
        "\"family\""
    } else {
        &field.name
    }
}

fn insert(table: &str, fields: &[&SqlField]) -> Piece {
    Piece {
        query: Query::insert(table, fields.iter().copied()),
        loc: fields.first().map(|field| field.span),
    }
}

fn update(table: &str, fields: &[&SqlField], postgres: bool) -> Piece {
    let set = fields
        .iter()
        .filter(|field| field.mode == FieldMode::Update)
        .map(|field| Piece::assignment(field, field_name(field, postgres)))
        .collect();
    let conditions = fields
        .iter()
        .filter(|field| field.mode == FieldMode::Key)
        .map(|field| Piece::assignment(field, field_name(field, postgres)))
        .collect();
    Piece::concat(vec![
        Piece::text(&["UPDATE ", table, " SET "]),
        Piece::join(set, ", "),
        Piece::text(&[" WHERE "]),
        Piece::join(conditions, " AND "),
    ])
}

fn pg905(table: &str, fields: &[&SqlField]) -> Piece {
    let names = fields
        .iter()
        .map(|field| Piece::text(&[field_name(field, true)]))
        .collect();
    let values = fields.iter().map(|field| Piece::field(field)).collect();
    let keys = fields
        .iter()
        .filter(|field| field.mode == FieldMode::Key)
        .map(|field| Piece::text(&[field_name(field, true)]))
        .collect();
    let set = fields
        .iter()
        .filter(|field| field.mode == FieldMode::Update)
        .map(|field| Piece::assignment(field, field_name(field, true)))
        .collect();
    Piece::concat(vec![
        Piece::text(&["INSERT INTO ", table, "("]),
        Piece::join(names, ", "),
        Piece::text(&[") VALUES ("]),
        Piece::join(values, ", "),
        Piece::text(&[") ON CONFLICT ("]),
        Piece::join(keys, ", "),
        Piece::text(&[") DO UPDATE SET "]),
        Piece::join(set, ", "),
    ])
}

fn pg901(table: &str, fields: &[&SqlField]) -> Piece {
    let names = fields
        .iter()
        .map(|field| Piece::text(&[field_name(field, true)]))
        .collect();
    let values = fields.iter().map(|field| Piece::field(field)).collect();
    let insert = Piece::concat(vec![
        Piece::text(&["INSERT INTO ", table, "("]),
        Piece::join(names, ", "),
        Piece::text(&[") SELECT "]),
        Piece::join(values, ", "),
        Piece::text(&[" WHERE NOT EXISTS (SELECT * FROM upsert)"]),
    ]);
    Piece::concat(vec![
        Piece::text(&["WITH upsert AS ("]),
        update(table, fields, true),
        Piece::text(&[" RETURNING *) "]),
        insert,
    ])
}

fn mysql(table: &str, fields: &[&SqlField]) -> Piece {
    let names = fields
        .iter()
        .map(|field| Piece::text(&[&field.name]))
        .collect();
    let values = fields.iter().map(|field| Piece::field(field)).collect();
    let set = fields
        .iter()
        .filter(|field| field.mode == FieldMode::Update)
        .map(|field| Piece::text(&[&field.name, "=VALUES(", &field.name, ")"]))
        .collect();
    Piece::concat(vec![
        Piece::text(&["INSERT INTO ", table, "("]),
        Piece::join(names, ", "),
        Piece::text(&[") VALUES ("]),
        Piece::join(values, ", "),
        Piece::text(&[") ON DUPLICATE KEY UPDATE "]),
        Piece::join(set, ", "),
    ])
}

fn select(table: &str, fields: &[&SqlField]) -> Piece {
    let selected = fields
        .iter()
        .rev()
        .filter(|field| field.mode == FieldMode::Update)
        .map(|field| Piece::assignment(field, &field.name))
        .collect();
    let conditions = fields
        .iter()
        .rev()
        .filter(|field| field.mode == FieldMode::Key)
        .map(|field| Piece::assignment(field, &field.name))
        .collect();
    let mut prefix = Piece::text(&["SELECT "]);
    prefix.query.results.push(ResultField {
        name: "__VSel".into(),
        kind: "boolean",
    });
    Piece::concat(vec![
        prefix,
        Piece::join(selected, " AND "),
        Piece::text(&[" FROM ", table, " WHERE "]),
        Piece::join(conditions, " AND "),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::Parser;

    #[test]
    fn roster_upsert_backend_hashes_match_otp_29() {
        let source =
            "[\"!username=%(LUser)s\", \"!server_host=%(LServer)s\", \"version=%(Version)s\"].";
        let mut parser = Parser::new(source);
        let expression = parser.parse_single_expression().unwrap();
        let fields = super::super::parse_fields(&expression, true).unwrap();
        let fields: Vec<_> = fields.iter().collect();
        assert_eq!(
            pg905("roster_version", &fields).query.state().hash(),
            Some(35157715)
        );
        assert_eq!(
            pg901("roster_version", &fields).query.state().hash(),
            Some(84645260)
        );
        assert_eq!(
            select("roster_version", &fields).query.state().hash(),
            Some(91586212)
        );
        assert_eq!(
            insert("roster_version", &fields).query.state().hash(),
            Some(85140566)
        );
        assert_eq!(
            update("roster_version", &fields, false)
                .query
                .state()
                .hash(),
            Some(36798349)
        );
        assert_eq!(
            mysql("roster_version", &fields).query.state().hash(),
            Some(80039865)
        );
    }
}

impl super::Sql<'_> {
    pub(super) fn upsert(&mut self, expr: &mut crate::ast::Expr) -> bool {
        use crate::ast::{CallTarget, CaseClause, Expr, Pattern};
        let Expr::Call(_, args, span) = expr else {
            return false;
        };
        let [Expr::String(table, _), fields] = &args[..] else {
            return false;
        };
        let Some(fields) = super::parse_fields(fields, true) else {
            return false;
        };
        if fields.iter().all(|field| field.mode == FieldMode::Key) {
            return false;
        }
        let current: Vec<_> = fields.iter().collect();
        let legacy: Vec<_> = fields
            .iter()
            .filter(|field| field.name != "server_host" || table == "route")
            .collect();
        if legacy.iter().all(|field| field.mode == FieldMode::Key) {
            return false;
        }
        let Some(current_expr) = self.upsert_function(table, &current, *span) else {
            return false;
        };
        let result = if current.len() == legacy.len() {
            current_expr
        } else {
            let Some(legacy_expr) = self.upsert_function(table, &legacy, *span) else {
                return false;
            };
            let module = self.atom("ejabberd_sql", *span);
            let function = self.atom("use_multihost_schema", *span);
            let schema = Expr::Call(
                CallTarget::Remote(Box::new(module), Box::new(function)),
                vec![],
                *span,
            );
            let yes = Pattern::Atom(super::intern(self.atoms, "true"), *span);
            let no = Pattern::Atom(super::intern(self.atoms, "false"), *span);
            Expr::Case(
                Box::new(schema),
                vec![
                    CaseClause {
                        pattern: yes,
                        guard: None,
                        body: vec![current_expr],
                        span: *span,
                    },
                    CaseClause {
                        pattern: no,
                        guard: None,
                        body: vec![legacy_expr],
                        span: *span,
                    },
                ],
                *span,
            )
        };
        *expr = result;
        true
    }

    fn sql_call(&mut self, piece: Piece, span: Span, postgres: bool) -> Option<crate::ast::Expr> {
        use crate::ast::{CallTarget, Expr};
        let query = self.query(
            &piece.query,
            piece.query.state().hash()?,
            span,
            piece.loc,
            postgres,
        );
        let module = self.atom("ejabberd_sql", span);
        let function = self.atom("sql_query_t", span);
        Some(Expr::Call(
            CallTarget::Remote(Box::new(module), Box::new(function)),
            vec![query],
            span,
        ))
    }

    fn sql_pattern_atom(&mut self, name: &str, span: Span) -> crate::ast::Pattern {
        crate::ast::Pattern::Atom(super::intern(self.atoms, name), span)
    }

    fn sql_updated_pattern(&mut self, span: Span) -> crate::ast::Pattern {
        use crate::ast::Pattern;
        Pattern::Tuple(
            vec![
                self.sql_pattern_atom("updated", span),
                Pattern::Integer(1, span),
            ],
            span,
        )
    }

    fn generic_upsert(
        &mut self,
        table: &str,
        fields: &[&SqlField],
        span: Span,
    ) -> Option<crate::ast::Expr> {
        use crate::ast::{CaseClause, Expr, Pattern};
        let update_call = self.sql_call(update(table, fields, false), span, false)?;
        let insert_call = self.sql_call(insert(table, fields), span, false)?;
        let result = self.pattern("__UpdateRes", span);
        let result_value = self.var("__UpdateRes", span);
        let updated = self.sql_updated_pattern(span);
        let ok = self.atom("ok", span);
        let insert_case = Expr::Case(
            Box::new(insert_call),
            vec![
                CaseClause {
                    pattern: updated,
                    guard: None,
                    body: vec![ok],
                    span,
                },
                CaseClause {
                    pattern: result,
                    guard: None,
                    body: vec![result_value],
                    span,
                },
            ],
            span,
        );
        let updated = self.sql_updated_pattern(span);
        let ok = self.atom("ok", span);
        Some(Expr::Case(
            Box::new(update_call),
            vec![
                CaseClause {
                    pattern: updated,
                    guard: None,
                    body: vec![ok],
                    span,
                },
                CaseClause {
                    pattern: Pattern::Wildcard(span),
                    guard: None,
                    body: vec![insert_case],
                    span,
                },
            ],
            span,
        ))
    }

    fn mysql_select_upsert(
        &mut self,
        table: &str,
        fields: &[&SqlField],
        span: Span,
    ) -> Option<crate::ast::Expr> {
        use crate::ast::{CaseClause, Expr, Pattern};
        let select_call = self.sql_call(select(table, fields), span, false)?;
        let insert_call = self.sql_call(insert(table, fields), span, false)?;
        let update_call = self.sql_call(update(table, fields, false), span, false)?;
        let selected = self.sql_pattern_atom("selected", span);
        let empty = Pattern::Tuple(vec![selected, Pattern::Nil(span)], span);
        let yes = self.sql_pattern_atom("true", span);
        let singleton = Pattern::Tuple(vec![yes], span);
        let list = Pattern::Cons(Box::new(singleton), Box::new(Pattern::Nil(span)), span);
        let selected = self.sql_pattern_atom("selected", span);
        let true_result = Pattern::Tuple(vec![selected, list], span);
        let selected = self.sql_pattern_atom("selected", span);
        let other_selected = Pattern::Tuple(vec![selected, Pattern::Wildcard(span)], span);
        let result = self.pattern("__SelectRes", span);
        let result_value = self.var("__SelectRes", span);
        let ok = self.atom("ok", span);
        Some(Expr::Case(
            Box::new(select_call),
            vec![
                CaseClause {
                    pattern: empty,
                    guard: None,
                    body: vec![insert_call],
                    span,
                },
                CaseClause {
                    pattern: true_result,
                    guard: None,
                    body: vec![ok],
                    span,
                },
                CaseClause {
                    pattern: other_selected,
                    guard: None,
                    body: vec![update_call],
                    span,
                },
                CaseClause {
                    pattern: result,
                    guard: None,
                    body: vec![result_value],
                    span,
                },
            ],
            span,
        ))
    }

    fn upsert_function(
        &mut self,
        table: &str,
        fields: &[&SqlField],
        span: Span,
    ) -> Option<crate::ast::Expr> {
        use crate::ast::{BinOp, Expr, FunctionClause, Guard, OperationSpan, Pattern};
        let mut clauses = Vec::new();
        for (minimum, piece) in [(90500, pg905(table, fields)), (90100, pg901(table, fields))] {
            let pgsql = self.sql_pattern_atom("pgsql", span);
            let version = self.pattern("__Version", span);
            let version_expr = self.var("__Version", span);
            let guard = Expr::BinOp(
                BinOp::GtEq,
                Box::new(version_expr),
                Box::new(Expr::Integer(minimum, span)),
                OperationSpan {
                    expression: span,
                    anchor: span,
                },
            );
            let call = self.sql_call(piece, span, true)?;
            let ok = self.atom("ok", span);
            clauses.push(FunctionClause {
                name_span: span,
                params_span: span,
                patterns: vec![pgsql, version],
                guard: Some(Guard::Test(Box::new(guard))),
                body: vec![call, ok],
                span,
            });
        }
        let mysql_select_pattern = self.sql_pattern_atom("mysql", span);
        let version = Pattern::Tuple(
            vec![
                Pattern::Wildcard(span),
                Pattern::Wildcard(span),
                Pattern::Integer(1, span),
            ],
            span,
        );
        let select = self.mysql_select_upsert(table, fields, span)?;
        let ok = self.atom("ok", span);
        clauses.push(FunctionClause {
            name_span: span,
            params_span: span,
            patterns: vec![mysql_select_pattern, version],
            guard: None,
            body: vec![select, ok],
            span,
        });
        let mysql_pattern = self.sql_pattern_atom("mysql", span);
        let call = self.sql_call(mysql(table, fields), span, false)?;
        let ok = self.atom("ok", span);
        clauses.push(FunctionClause {
            name_span: span,
            params_span: span,
            patterns: vec![mysql_pattern, Pattern::Wildcard(span)],
            guard: None,
            body: vec![call, ok],
            span,
        });
        let generic = self.generic_upsert(table, fields, span)?;
        clauses.push(FunctionClause {
            name_span: span,
            params_span: span,
            patterns: vec![Pattern::Wildcard(span), Pattern::Wildcard(span)],
            guard: None,
            body: vec![generic],
            span,
        });
        Some(Expr::Fun(None, clauses, span))
    }
}
