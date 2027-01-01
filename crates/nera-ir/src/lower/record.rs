//! Record desugaring: create, access, index, update.

use super::exports::LaterUses;
use super::{IrBuilder, LowerError};
use crate::ir::*;
use nera_syntax::ast::{self, AtomId, BinOp};
use nera_syntax::span::Span;
use std::collections::HashMap;

impl IrBuilder {
    // ---- Record helpers ----

    /// Look up a record definition by name. Returns an error if not found.
    pub(super) fn get_record_def(
        &self,
        record_name: AtomId,
        span: Span,
    ) -> Result<ast::RecordDef, LowerError> {
        self.record_def(record_name, span).cloned()
    }

    /// Borrow a record definition, or report the record as undefined at `span`.
    /// Used by record expressions and record patterns alike.
    pub(super) fn record_def(
        &self,
        record_name: AtomId,
        span: Span,
    ) -> Result<&ast::RecordDef, LowerError> {
        self.record_defs.get(&record_name).ok_or_else(|| {
            let name = self
                .atom_names
                .get(&record_name)
                .cloned()
                .unwrap_or_else(|| format!("{:?}", record_name));
            LowerError::UndefinedRecord(name, Some(span))
        })
    }

    /// Get the 0-based field index within a record definition.
    pub(super) fn get_record_field_index(
        &self,
        rec_def: &ast::RecordDef,
        field_name: AtomId,
        span: Span,
    ) -> Result<usize, LowerError> {
        rec_def
            .fields
            .iter()
            .position(|f| f.name == field_name)
            .ok_or_else(|| {
                let fname = self
                    .atom_names
                    .get(&field_name)
                    .cloned()
                    .unwrap_or_else(|| format!("{:?}", field_name));
                let rname = self
                    .atom_names
                    .get(&rec_def.name)
                    .cloned()
                    .unwrap_or_else(|| format!("{:?}", rec_def.name));
                LowerError::Unsupported(
                    format!("undefined field '{}' in record '{}'", fname, rname),
                    Some(span),
                )
            })
    }

    /// Lower `#record_name{field1 = Val1, ...}` to `MakeTuple([tag, Val1, Val2, ...])`.
    /// Unspecified fields use `_ = Value`, the record default, or `undefined`, in that order.
    pub(super) fn lower_record_create(
        &mut self,
        record_name: AtomId,
        fields: &[ast::RecordFieldAssign],
        span: Span,
    ) -> Result<VarId, LowerError> {
        let rec_def = self.get_record_def(record_name, span)?;

        let field_map: HashMap<AtomId, &ast::Expr> = fields
            .iter()
            .filter_map(|f| f.field_name.map(|name| (name, &f.value)))
            .collect();
        let wildcard = fields
            .iter()
            .find(|f| f.field_name.is_none())
            .map(|f| &f.value);

        // Element 0: record tag atom
        let tag = self.emit_const(Literal::Atom(record_name));
        let mut elem_vars = vec![tag];

        // For each field in definition order
        for field_def in &rec_def.fields {
            // OTP evaluates the wildcard expression separately for every omitted field.
            let val = if let Some(expr) = field_map.get(&field_def.name).copied().or(wildcard) {
                self.lower_expr(expr, false)?
            } else if let Some(ref default_expr) = field_def.default {
                // The default belongs to the record definition: names it
                // binds must not reach the function that creates the record,
                // and what its own code reads decides what its branches export.
                let uses =
                    std::mem::replace(&mut self.later_uses, LaterUses::of_expr(default_expr));
                let value = self.in_local_scope(|builder| builder.lower_expr(default_expr, false));
                self.later_uses = uses;
                value?
            } else {
                // No value and no default → atom 'undefined'
                let undef_id = self.atom_id_for("undefined");
                self.emit_const(Literal::Atom(undef_id))
            };
            elem_vars.push(val);
        }

        let result = self.fresh_var();
        self.emit(Instruction::MakeTuple(result, elem_vars));
        Ok(result)
    }

    /// Lower `Expr#record_name.field_name` to `TupleElement(base, field_index + 1)`.
    /// (+1 because index 0 is the record tag atom.)
    pub(super) fn lower_record_access(
        &mut self,
        base: &ast::Expr,
        record_name: AtomId,
        field_name: AtomId,
        span: Span,
    ) -> Result<VarId, LowerError> {
        let rec_def = self.get_record_def(record_name, span)?;
        let idx = self.get_record_field_index(&rec_def, field_name, span)?;
        let base_var = self.lower_expr(base, false)?;
        self.check_record(base_var, record_name, rec_def.fields.len(), span);
        let result = self.fresh_var();
        // tuple index = field_index + 1 (element 0 is the tag)
        self.emit(Instruction::TupleElement(
            result,
            base_var,
            (idx + 1) as u32,
        ));
        Ok(result)
    }

    /// Lower `#record_name.field_name` to the integer field index (Erlang 1-based:
    /// element 1 is the tag, so the first field is index 2).
    pub(super) fn lower_record_index(
        &mut self,
        record_name: AtomId,
        field_name: AtomId,
        span: Span,
    ) -> Result<VarId, LowerError> {
        let rec_def = self.get_record_def(record_name, span)?;
        let idx = self.get_record_field_index(&rec_def, field_name, span)?;
        // Erlang convention: 1-based, element 1 is tag → first field is index 2
        Ok(self.emit_const(Literal::Integer((idx + 2) as i64)))
    }

    /// Lower `Expr#record_name{field1 = Val1, ...}` — extract-and-rebuild strategy.
    /// Extract all fields from the original, substitute the updated ones, and
    /// build a new tuple.
    pub(super) fn lower_record_update(
        &mut self,
        base: &ast::Expr,
        record_name: AtomId,
        fields: &[ast::RecordFieldAssign],
        span: Span,
    ) -> Result<VarId, LowerError> {
        let rec_def = self.get_record_def(record_name, span)?;
        // OTP evaluates values in written order before evaluating the base;
        // the definition order only determines where they go in the tuple.
        let mut new_values = HashMap::with_capacity(fields.len());
        for field in fields {
            let name = field.field_name.ok_or_else(|| {
                let record = self
                    .atom_names
                    .get(&record_name)
                    .map_or("?", String::as_str);
                LowerError::record_update_wildcard(record, field.field_name_span)
            })?;
            let value = self.lower_expr(&field.value, false)?;
            new_values.insert(name, value);
        }
        let base_var = self.lower_expr(base, false)?;

        self.check_record(base_var, record_name, rec_def.fields.len(), span);

        let tag = self.emit_const(Literal::Atom(record_name));
        let mut elem_vars = vec![tag];
        for (i, field_def) in rec_def.fields.iter().enumerate() {
            let val = if let Some(&value) = new_values.get(&field_def.name) {
                value
            } else {
                let extracted = self.fresh_var();
                self.emit(Instruction::TupleElement(
                    extracted,
                    base_var,
                    (i + 1) as u32,
                ));
                extracted
            };
            elem_vars.push(val);
        }

        let result = self.fresh_var();
        self.emit(Instruction::MakeTuple(result, elem_vars));
        Ok(result)
    }

    /// Raise error `{badrecord, Value}` unless `value` is a tuple of the
    /// record's size whose first element is `record_name`, as BEAM checks
    /// before it reads or updates a field. In a guard the raise fails the
    /// test, as BEAM's added record test does. Code continues in a new block
    /// where `value` is known to be that record.
    fn check_record(&mut self, value: VarId, record_name: AtomId, field_count: usize, span: Span) {
        let size_block = self.fresh_block_with_id();
        let tag_block = self.fresh_block_with_id();
        let bad_block = self.fresh_block_with_id();
        let record_block = self.fresh_block_with_id();

        let is_tuple = self.fresh_var();
        self.emit(Instruction::TypeTest(
            is_tuple,
            TypeTestKind::IsTuple,
            value,
        ));
        self.set_terminator(Terminator::Branch(is_tuple, size_block, bad_block));
        self.close_current_block();

        self.start_block(size_block);
        let size = self.fresh_var();
        self.emit(Instruction::TupleSize(size, value));
        let record_size = self.emit_const(Literal::Integer(field_count as i64 + 1));
        let size_matches = self.fresh_var();
        self.emit(Instruction::BinOp(
            size_matches,
            BinOp::ExactEq,
            size,
            record_size,
        ));
        self.set_terminator(Terminator::Branch(size_matches, tag_block, bad_block));
        self.close_current_block();

        self.start_block(tag_block);
        let tag = self.fresh_var();
        self.emit(Instruction::TupleElement(tag, value, 0));
        let name = self.emit_const(Literal::Atom(record_name));
        let tag_matches = self.fresh_var();
        self.emit(Instruction::BinOp(tag_matches, BinOp::ExactEq, tag, name));
        self.set_terminator(Terminator::Branch(tag_matches, record_block, bad_block));
        self.close_current_block();

        self.start_block(bad_block);
        self.emit_set_line(span);
        let badrecord = self.atom_id_for("badrecord");
        let badrecord = self.emit_const(Literal::Atom(badrecord));
        let reason = self.fresh_var();
        self.emit(Instruction::MakeTuple(reason, vec![badrecord, value]));
        let raised = self.fresh_var();
        self.emit(Instruction::RaiseException(
            raised,
            ExceptionClass::Error,
            reason,
        ));
        self.set_raise_terminator(raised);
        self.close_current_block();

        self.start_block(record_block);
    }
}
