//! Undefined record field detection.
//!
//! Checks that every field name used in record expressions and patterns
//! actually exists in the corresponding record definition.  Reports an
//! error when a field name is not found, with a hint listing the available
//! fields.  Skips records that are themselves undefined (that error is
//! reported separately during IR lowering).

use std::collections::{HashMap, HashSet};

use nera_syntax::ast::{self, AtomId};
use nera_syntax::error::Diagnostic;
use nera_syntax::span::Span;

use crate::lower::LowerError;

struct RecordDefs<'a> {
    by_name: HashMap<AtomId, &'a ast::RecordDef>,
    rejected_updates: &'a HashSet<Span>,
}

impl RecordDefs<'_> {
    fn get(&self, name: &AtomId) -> Option<&ast::RecordDef> {
        self.by_name.get(name).copied()
    }
}

/// Check for uses of undefined fields in record expressions and patterns.
pub(super) fn check_undefined_record_fields(
    module: &ast::Module,
    atom_names: &HashMap<AtomId, String>,
    rejected_updates: &HashSet<Span>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    // Build a lookup from record name → definition.
    let record_defs = RecordDefs {
        by_name: module.records.iter().map(|r| (r.name, r)).collect(),
        rejected_updates,
    };

    if record_defs.by_name.is_empty() {
        return;
    }

    for rec in &module.records {
        for field in &rec.fields {
            if let Some(default) = &field.default {
                check_expr(default, &record_defs, atom_names, diagnostics);
            }
        }
    }
    for func in &module.functions {
        for clause in &func.clauses {
            for pat in &clause.patterns {
                check_pattern(pat, &record_defs, atom_names, diagnostics);
            }
            if let Some(ref guard) = clause.guard {
                check_guard(guard, &record_defs, atom_names, diagnostics);
            }
            for expr in &clause.body {
                check_expr(expr, &record_defs, atom_names, diagnostics);
            }
        }
    }
}

/// Check whether `field_name` exists in `rec_def`.  If not, push an error.
fn check_field(
    rec_def: &ast::RecordDef,
    field_name: AtomId,
    field_span: nera_syntax::span::Span,
    atom_names: &HashMap<AtomId, String>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    if rec_def.fields.iter().any(|f| f.name == field_name) {
        return;
    }

    let fname = atom_names
        .get(&field_name)
        .map(|s| s.as_str())
        .unwrap_or("?");
    let rname = atom_names
        .get(&rec_def.name)
        .map(|s| s.as_str())
        .unwrap_or("?");

    let available: Vec<&str> = rec_def
        .fields
        .iter()
        .filter_map(|f| atom_names.get(&f.name).map(|s| s.as_str()))
        .collect();

    let message = if fname == "_" {
        format!("field '_' undefined in record {rname}")
    } else {
        format!("field '{fname}' is undefined in record '{rname}'")
    };
    let mut diag = Diagnostic::error_at(message, field_span).with_code("undefined_record_field");

    if !available.is_empty() {
        diag = diag.with_hint(format!("available fields: {}", available.join(", ")));
    }

    diagnostics.push(diag);
}

#[derive(Clone, Copy, PartialEq)]
enum FieldList {
    Construction,
    Pattern,
    Update,
}

fn check_fields(
    rec_def: &ast::RecordDef,
    fields: impl Iterator<Item = (Option<AtomId>, Span)> + Clone,
    list: FieldList,
    atom_names: &HashMap<AtomId, String>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let mut underscore_seen = false;
    let mut first_wildcard = None;
    let record = atom_names.get(&rec_def.name).map_or("?", String::as_str);
    for (name, span) in fields.clone() {
        match name {
            Some(name) => {
                // OTP tracks the quoted field and the wildcard under the same name,
                // but reports the duplicate at the later entry, according to its syntax.
                if atom_names.get(&name).is_some_and(|s| s == "_") {
                    if underscore_seen && fields.clone().any(|(name, _)| name.is_none()) {
                        diagnostics.push(
                            Diagnostic::error_at(
                                format!("field '_' already defined in record {record}"),
                                span,
                            )
                            .with_code("duplicate_record_field"),
                        );
                        continue;
                    }
                    underscore_seen = true;
                }
                check_field(rec_def, name, span, atom_names, diagnostics);
            }
            None => {
                // Only a pattern rejects a first wildcard for lack of omitted fields.
                if underscore_seen
                    || (list == FieldList::Pattern
                        && rec_def
                            .fields
                            .iter()
                            .all(|def| fields.clone().any(|(name, _)| name == Some(def.name))))
                {
                    diagnostics.push(
                        Diagnostic::error_at("'_' initializes no omitted fields", span)
                            .with_code("unused_record_wildcard"),
                    );
                }
                first_wildcard.get_or_insert(span);
                underscore_seen = true;
            }
        }
    }
    if let (FieldList::Update, Some(span)) = (list, first_wildcard) {
        diagnostics.push(
            Diagnostic::error_at(
                LowerError::record_update_wildcard(record, span).to_string(),
                span,
            )
            .with_code("wildcard_in_record_update"),
        );
    }
}

/// Check record field references in an expression.
fn check_expr(
    expr: &ast::Expr,
    record_defs: &RecordDefs<'_>,
    atom_names: &HashMap<AtomId, String>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    match expr {
        ast::Expr::RecordCreate {
            record_name,
            fields,
            ..
        } => {
            if let Some(rec_def) = record_defs.get(record_name) {
                check_fields(
                    rec_def,
                    fields.iter().map(|f| (f.field_name, f.field_name_span)),
                    FieldList::Construction,
                    atom_names,
                    diagnostics,
                );
            }
            // Recurse into field value expressions.
            for f in fields {
                check_expr(&f.value, record_defs, atom_names, diagnostics);
            }
        }
        ast::Expr::RecordUpdate {
            base,
            record_name,
            fields,
            span,
            ..
        } => {
            // OTP rejects the whole update in a guard without checking its fields.
            if fields.iter().any(|field| field.field_name.is_none())
                && record_defs.rejected_updates.contains(span)
            {
                return;
            }
            if let Some(rec_def) = record_defs.get(record_name) {
                check_fields(
                    rec_def,
                    fields.iter().map(|f| (f.field_name, f.field_name_span)),
                    FieldList::Update,
                    atom_names,
                    diagnostics,
                );
            }
            check_expr(base, record_defs, atom_names, diagnostics);
            for f in fields {
                check_expr(&f.value, record_defs, atom_names, diagnostics);
            }
        }
        ast::Expr::RecordAccess {
            base,
            record_name,
            field_name,
            field_name_span,
            ..
        } => {
            if let Some(rec_def) = record_defs.get(record_name) {
                check_field(
                    rec_def,
                    *field_name,
                    *field_name_span,
                    atom_names,
                    diagnostics,
                );
            }
            check_expr(base, record_defs, atom_names, diagnostics);
        }
        ast::Expr::RecordIndex {
            record_name,
            field_name,
            field_name_span,
            ..
        } => {
            if let Some(rec_def) = record_defs.get(record_name) {
                check_field(
                    rec_def,
                    *field_name,
                    *field_name_span,
                    atom_names,
                    diagnostics,
                );
            }
        }
        // Recurse into sub-expressions.
        ast::Expr::Call(target, args, _) => {
            match target {
                ast::CallTarget::Remote(module_expr, fun_expr) => {
                    check_expr(module_expr, record_defs, atom_names, diagnostics);
                    check_expr(fun_expr, record_defs, atom_names, diagnostics);
                }
                ast::CallTarget::Expr(expr) => {
                    check_expr(expr, record_defs, atom_names, diagnostics);
                }
                ast::CallTarget::Local(..) | ast::CallTarget::Variable(..) => {}
            }
            for arg in args {
                check_expr(arg, record_defs, atom_names, diagnostics);
            }
        }
        ast::Expr::Tuple(exprs, _) => {
            for e in exprs.leaves() {
                check_expr(e, record_defs, atom_names, diagnostics);
            }
        }
        ast::Expr::Block(exprs, _) => {
            for e in exprs {
                check_expr(e, record_defs, atom_names, diagnostics);
            }
        }
        ast::Expr::Cons(..) => {
            for part in expr.list_parts() {
                check_expr(part, record_defs, atom_names, diagnostics);
            }
        }
        ast::Expr::BinOp(..) => {
            for part in expr.binop_operands() {
                check_expr(part, record_defs, atom_names, diagnostics);
            }
        }
        ast::Expr::Remote(h, t, _) | ast::Expr::Send(h, t, _) => {
            check_expr(h, record_defs, atom_names, diagnostics);
            check_expr(t, record_defs, atom_names, diagnostics);
        }
        ast::Expr::Match(pattern, value, _) => {
            check_pattern(pattern, record_defs, atom_names, diagnostics);
            check_expr(value, record_defs, atom_names, diagnostics);
        }
        ast::Expr::UnaryOp(_, e, _) | ast::Expr::Throw(e, _) | ast::Expr::Catch(e, _) => {
            check_expr(e, record_defs, atom_names, diagnostics);
        }
        ast::Expr::Case(scrutinee, clauses, _) => {
            check_expr(scrutinee, record_defs, atom_names, diagnostics);
            for clause in clauses {
                check_pattern(&clause.pattern, record_defs, atom_names, diagnostics);
                if let Some(ref guard) = clause.guard {
                    check_guard(guard, record_defs, atom_names, diagnostics);
                }
                for e in &clause.body {
                    check_expr(e, record_defs, atom_names, diagnostics);
                }
            }
        }
        ast::Expr::If(clauses, _) => {
            for clause in clauses {
                check_guard(&clause.guard, record_defs, atom_names, diagnostics);
                for e in &clause.body {
                    check_expr(e, record_defs, atom_names, diagnostics);
                }
            }
        }
        ast::Expr::Receive(clauses, after, _) => {
            for clause in clauses {
                check_pattern(&clause.pattern, record_defs, atom_names, diagnostics);
                if let Some(ref guard) = clause.guard {
                    check_guard(guard, record_defs, atom_names, diagnostics);
                }
                for e in &clause.body {
                    check_expr(e, record_defs, atom_names, diagnostics);
                }
            }
            if let Some(after) = after {
                check_expr(&after.timeout, record_defs, atom_names, diagnostics);
                for e in &after.body {
                    check_expr(e, record_defs, atom_names, diagnostics);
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
                check_expr(e, record_defs, atom_names, diagnostics);
            }
            for clause in of_clauses {
                check_pattern(&clause.pattern, record_defs, atom_names, diagnostics);
                if let Some(ref guard) = clause.guard {
                    check_guard(guard, record_defs, atom_names, diagnostics);
                }
                for e in &clause.body {
                    check_expr(e, record_defs, atom_names, diagnostics);
                }
            }
            for clause in catch_clauses {
                check_pattern(&clause.pattern, record_defs, atom_names, diagnostics);
                if let Some(ref guard) = clause.guard {
                    check_guard(guard, record_defs, atom_names, diagnostics);
                }
                for e in &clause.body {
                    check_expr(e, record_defs, atom_names, diagnostics);
                }
            }
            if let Some(after) = after_body {
                for e in after {
                    check_expr(e, record_defs, atom_names, diagnostics);
                }
            }
        }
        ast::Expr::Fun(_name, clauses, _) => {
            for clause in clauses {
                for pat in &clause.patterns {
                    check_pattern(pat, record_defs, atom_names, diagnostics);
                }
                if let Some(ref guard) = clause.guard {
                    check_guard(guard, record_defs, atom_names, diagnostics);
                }
                for e in &clause.body {
                    check_expr(e, record_defs, atom_names, diagnostics);
                }
            }
        }
        ast::Expr::MapComp(field, qualifiers, _) => {
            check_expr(&field.key, record_defs, atom_names, diagnostics);
            check_expr(&field.value, record_defs, atom_names, diagnostics);
            check_qualifiers(qualifiers, record_defs, atom_names, diagnostics);
        }
        ast::Expr::ListComp(body, qualifiers, _) | ast::Expr::BinComp(body, qualifiers, _) => {
            check_expr(body, record_defs, atom_names, diagnostics);
            check_qualifiers(qualifiers, record_defs, atom_names, diagnostics);
        }
        ast::Expr::Binary(segments, _) => {
            for seg in segments {
                check_expr(&seg.value, record_defs, atom_names, diagnostics);
                if let Some(ref size) = seg.size {
                    check_expr(size, record_defs, atom_names, diagnostics);
                }
            }
        }
        ast::Expr::Map(fields, _) => {
            for f in fields {
                check_expr(&f.key, record_defs, atom_names, diagnostics);
                check_expr(&f.value, record_defs, atom_names, diagnostics);
            }
        }
        ast::Expr::MapUpdate(base, fields, _) => {
            check_expr(base, record_defs, atom_names, diagnostics);
            for f in fields {
                check_expr(&f.key, record_defs, atom_names, diagnostics);
                check_expr(&f.value, record_defs, atom_names, diagnostics);
            }
        }
        ast::Expr::Maybe {
            body, else_clauses, ..
        } => {
            for item in body {
                match item {
                    ast::MaybeExpr::Expr(e) => check_expr(e, record_defs, atom_names, diagnostics),
                    ast::MaybeExpr::CondMatch(pat, e, _) => {
                        check_pattern(pat, record_defs, atom_names, diagnostics);
                        check_expr(e, record_defs, atom_names, diagnostics);
                    }
                }
            }
            for clause in else_clauses {
                check_pattern(&clause.pattern, record_defs, atom_names, diagnostics);
                if let Some(ref guard) = clause.guard {
                    check_guard(guard, record_defs, atom_names, diagnostics);
                }
                for e in &clause.body {
                    check_expr(e, record_defs, atom_names, diagnostics);
                }
            }
        }
        ast::Expr::FunRef(ast::FunRefTarget::DynamicRemote(module, function, arity), _) => {
            for part in [module, function, arity] {
                check_expr(part, record_defs, atom_names, diagnostics);
            }
        }
        // Leaf nodes — no sub-expressions to check.
        ast::Expr::Variable(_, _)
        | ast::Expr::Integer(_, _)
        | ast::Expr::Char(_, _)
        | ast::Expr::BigInteger(_, _)
        | ast::Expr::Float(_, _)
        | ast::Expr::Atom(_, _)
        | ast::Expr::String(_, _)
        | ast::Expr::Nil(_)
        | ast::Expr::FunRef(_, _) => {}
        ast::Expr::MacroCall { args, .. } => {
            if let Some(args) = args {
                for arg in args {
                    check_expr(arg, record_defs, atom_names, diagnostics);
                }
            }
        }
    }
}

fn check_qualifiers(
    qualifiers: &[ast::LcQualifier],
    record_defs: &RecordDefs<'_>,
    atom_names: &HashMap<AtomId, String>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    for qualifier in qualifiers {
        match qualifier {
            ast::LcQualifier::MapGenerator {
                key, value, source, ..
            } => {
                check_pattern(key, record_defs, atom_names, diagnostics);
                check_pattern(value, record_defs, atom_names, diagnostics);
                check_expr(source, record_defs, atom_names, diagnostics);
            }
            ast::LcQualifier::Generator(pattern, source, _)
            | ast::LcQualifier::BinGenerator(pattern, source, _) => {
                check_pattern(pattern, record_defs, atom_names, diagnostics);
                check_expr(source, record_defs, atom_names, diagnostics);
            }
            ast::LcQualifier::Filter(expr, _) => {
                check_expr(expr, record_defs, atom_names, diagnostics);
            }
        }
    }
}

/// Check record field references in a pattern.
fn check_pattern(
    pat: &ast::Pattern,
    record_defs: &RecordDefs<'_>,
    atom_names: &HashMap<AtomId, String>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    match pat {
        ast::Pattern::Record {
            record_name,
            fields,
            ..
        } => {
            if let Some(rec_def) = record_defs.get(record_name) {
                check_fields(
                    rec_def,
                    fields.iter().map(|f| (f.field_name, f.field_name_span)),
                    FieldList::Pattern,
                    atom_names,
                    diagnostics,
                );
            }
            for f in fields {
                check_pattern(&f.pattern, record_defs, atom_names, diagnostics);
            }
        }
        ast::Pattern::Tuple(pats, _) => {
            for p in pats {
                check_pattern(p, record_defs, atom_names, diagnostics);
            }
        }
        ast::Pattern::Cons(..) => {
            for part in pat.list_parts() {
                check_pattern(part, record_defs, atom_names, diagnostics);
            }
        }
        ast::Pattern::Match(p1, p2, _) => {
            check_pattern(p1, record_defs, atom_names, diagnostics);
            check_pattern(p2, record_defs, atom_names, diagnostics);
        }
        ast::Pattern::Binary(segments, _) => {
            for seg in segments {
                check_pattern(&seg.value, record_defs, atom_names, diagnostics);
                if let Some(size) = &seg.size {
                    check_expr(size, record_defs, atom_names, diagnostics);
                }
            }
        }
        ast::Pattern::Map(fields, _) => {
            for field in fields {
                check_expr(&field.key, record_defs, atom_names, diagnostics);
                check_pattern(&field.value, record_defs, atom_names, diagnostics);
            }
        }
        ast::Pattern::Concat(..) => {
            for part in pat.concat_parts() {
                check_pattern(part, record_defs, atom_names, diagnostics);
            }
        }
        // Leaf patterns
        ast::Pattern::Variable(_, _)
        | ast::Pattern::Wildcard(_)
        | ast::Pattern::Integer(_, _)
        | ast::Pattern::Char(_, _)
        | ast::Pattern::BigInteger(_, _)
        | ast::Pattern::Float(_, _)
        | ast::Pattern::Arithmetic(..)
        | ast::Pattern::Atom(_, _)
        | ast::Pattern::String(_, _)
        | ast::Pattern::Nil(_) => {}
        ast::Pattern::MacroCall { args, .. } => {
            if let Some(args) = args {
                for arg in args {
                    check_pattern(arg, record_defs, atom_names, diagnostics);
                }
            }
        }
    }
}

/// Check record field references in guard expressions.
fn check_guard(
    guard: &ast::Guard,
    record_defs: &RecordDefs<'_>,
    atom_names: &HashMap<AtomId, String>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    match guard {
        ast::Guard::Test(e) => check_expr(e, record_defs, atom_names, diagnostics),
        ast::Guard::Conjunction(exprs) => {
            for e in exprs {
                check_expr(e, record_defs, atom_names, diagnostics);
            }
        }
        ast::Guard::Disjunction(guards) => {
            for g in guards {
                check_guard(g, record_defs, atom_names, diagnostics);
            }
        }
    }
}
