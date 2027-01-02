//! Pattern lowering: variable pre-binding, destructuring, record desugaring.

use super::{IrBuilder, LowerError, MatchContextInfo};
use crate::ir::*;
use crate::pattern::{
    checked_pattern_segment_bits, string_to_cons_pattern_with_tail, BINARY_PATTERN_SIZE_LIMIT,
};
use nera_syntax::ast::{self, AtomId, Endianness, Signedness};
use std::collections::{HashMap, HashSet};

/// Bindings and deferred tails from before a branch; see `enter_branch`.
pub(super) struct BranchState {
    bindings: HashMap<AtomId, VarId>,
    match_contexts: HashMap<VarId, MatchContextInfo>,
}

impl IrBuilder {
    /// Separate a shadowing pattern's inputs from the values it binds.
    pub(super) fn with_pattern_inputs<T>(
        &mut self,
        inputs: HashMap<AtomId, VarId>,
        lower: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let saved = self.pattern_inputs.replace(inputs);
        let result = lower(self);
        self.pattern_inputs = saved;
        result
    }

    /// A captured input is not a pre-bound destination for a fresh segment.
    pub(crate) fn lookup_pattern_var(&self, name: AtomId) -> Option<VarId> {
        self.lookup_var(name).filter(|var| {
            self.pattern_inputs
                .as_ref()
                .and_then(|inputs| inputs.get(&name))
                != Some(var)
        })
    }

    /// Keys read the inputs before the pattern. A size also reads earlier
    /// segments of its binary, but not other values in the surrounding pattern.
    pub(crate) fn lower_pattern_expr(
        &mut self,
        expr: &ast::Expr,
        earlier_segments: &HashSet<AtomId>,
    ) -> Result<VarId, LowerError> {
        self.with_pattern_expr_inputs(earlier_segments, |builder| builder.lower_expr(expr, false))
    }

    /// A map pattern key has guard semantics: an exception while evaluating
    /// it, such as a non-boolean `andalso` left side, rejects the pattern
    /// through `fail_block`. Unlike a size, every key value is valid, so the
    /// guard lowerer's `false` result cannot stand for the failure.
    pub(crate) fn lower_pattern_key_expr(
        &mut self,
        expr: &ast::Expr,
        fail_block: BlockId,
    ) -> VarId {
        let landing_pad = self.fresh_block_with_id();
        self.try_exception_targets.push(landing_pad);
        let previous_context = self.evaluation_context;
        self.evaluation_context = EvaluationContext::Guard;
        let key = self
            .lower_pattern_expr(expr, &HashSet::new())
            .unwrap_or_else(|_| self.emit_const(Literal::Nil));
        self.evaluation_context = previous_context;
        self.try_exception_targets.pop();

        // A call records its exception instead of branching.
        let raised = self.fresh_var();
        self.emit(Instruction::CheckException(raised));
        let next = self.fresh_block_with_id();
        self.set_terminator(Terminator::Branch(raised, landing_pad, next));
        self.close_current_block();

        self.start_block(landing_pad);
        self.emit(Instruction::ClearException);
        self.set_terminator(Terminator::Jump(fail_block, vec![]));
        self.close_current_block();

        self.start_block(next);
        key
    }

    /// Size evaluation has guard semantics: an exception rejects the pattern.
    /// The guard lowerer's `false` result is an invalid size, so the matcher's
    /// checked size conversion takes its ordinary failure path. Pre-binding
    /// uses the same policy when it repeats extraction in a successful body.
    pub(crate) fn lower_pattern_size_expr(
        &mut self,
        expr: &ast::Expr,
        earlier_segments: &HashSet<AtomId>,
    ) -> VarId {
        self.with_pattern_expr_inputs(earlier_segments, |builder| builder.lower_guard_expr(expr))
    }

    fn with_pattern_expr_inputs<T>(
        &mut self,
        earlier_segments: &HashSet<AtomId>,
        lower: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let Some(mut inputs) = self.pattern_inputs.clone() else {
            return lower(self);
        };
        for name in earlier_segments {
            if let Some(var) = self.lookup_var(*name) {
                inputs.insert(*name, var);
            }
        }
        let scopes = std::mem::replace(&mut self.scopes, vec![inputs]);
        let result = lower(self);
        self.scopes = scopes;
        result
    }

    /// Pre-bind pattern variables to VarIds before lowering the body.
    /// This walks the pattern tree and binds each variable name to the
    /// appropriate VarId (either the parameter directly, or a destructured element).
    /// Emits destructuring instructions for nested patterns.
    /// Pre-bind variables from a pattern.
    ///
    /// When `binary_bind_only` is true, binary patterns only create VarId bindings
    /// without emitting extraction instructions. This is used for match expressions
    /// where the body runs in a continuation block AFTER compile_match, so the
    /// pattern compiler's Move instructions define the variables via SSA.
    pub(super) fn pre_bind_pattern_vars(
        &mut self,
        pattern: &ast::Pattern,
        val: VarId,
        binary_bind_only: bool,
    ) {
        // Keys and sizes read deferred tails without consuming them, as in
        // the pattern compiler (see `matching`).
        let outer_matching = std::mem::replace(&mut self.matching, true);
        match pattern {
            ast::Pattern::Variable(name, _) => {
                self.bind_var(*name, val);
            }
            ast::Pattern::Tuple(elems, _) => {
                for (i, elem) in elems.iter().enumerate() {
                    let elem_var = self.fresh_var();
                    self.emit(Instruction::TupleElement(elem_var, val, i as u32));
                    self.pre_bind_pattern_vars(elem, elem_var, binary_bind_only);
                }
            }
            ast::Pattern::Cons(..) => {
                let mut value = val;
                let mut rest = pattern;
                while let ast::Pattern::Cons(head, tail, _) = rest {
                    let head_var = self.fresh_var();
                    self.emit(Instruction::ListHead(head_var, value));
                    self.pre_bind_pattern_vars(head, head_var, binary_bind_only);
                    let tail_var = self.fresh_var();
                    self.emit(Instruction::ListTail(tail_var, value));
                    (rest, value) = (tail, tail_var);
                }
                self.pre_bind_pattern_vars(rest, value, binary_bind_only);
            }
            ast::Pattern::Match(p1, p2, _) => {
                self.pre_bind_pattern_vars(p1, val, binary_bind_only);
                self.pre_bind_pattern_vars(p2, val, binary_bind_only);
            }
            ast::Pattern::Binary(segments, _) => {
                // The pattern compiler binds into a scope it discards, so the
                // body needs its own definitions of the segment variables.
                // A variable that is already bound (outside the pattern, or
                // earlier in it) keeps its binding: the pattern compiler checks
                // it for equality. Only the remaining, fresh variables are bound.

                let expanded = crate::pattern::expand_binary_pattern_strings(segments);

                // The name of a segment that binds a fresh variable.
                let fresh_name =
                    |builder: &Self, seg: &ast::BinSegment<ast::Pattern>| match &seg.value {
                        ast::Pattern::Variable(name, _)
                            if builder.lookup_pattern_var(*name).is_none() =>
                        {
                            Some(*name)
                        }
                        _ => None,
                    };

                if binary_bind_only {
                    // Match expressions: body runs in cont_block AFTER compile_match.
                    // Just create VarIds and bind names — the pattern compiler's
                    // Move/match_context instructions define them via SSA CFG.
                    for seg in &expanded {
                        if let Some(name) = fresh_name(self, seg) {
                            let var = self.fresh_var();
                            self.bind_var(name, var);
                        }
                    }
                } else {
                    // Case/receive/try: body lowered immediately, needs defined VarIds.
                    // Emit full extraction instructions. All offsets/sizes in BITS.
                    let mc_var = self.fresh_var();
                    let mc_base_ptr = self.fresh_var();
                    let bin_total_bits = self.fresh_var();
                    self.emit(Instruction::BsMatchStart2(
                        mc_var,
                        mc_base_ptr,
                        bin_total_bits,
                        val,
                    ));
                    let initial_bit_offset = self.fresh_var();
                    self.emit(Instruction::BsMatchBitOffset(initial_bit_offset, val));

                    let mut bit_offset_var = self.emit_const(Literal::Integer(0));

                    let mut earlier_segments = HashSet::new();
                    for seg in &expanded {
                        let unit = Self::effective_unit(&seg.type_spec);
                        match seg.type_spec.typ {
                            ast::BinSegmentKind::Binary | ast::BinSegmentKind::Bitstring
                                if seg.size.is_none() =>
                            {
                                // Rest segment: compute remaining bits, register match context
                                if let Some(name) = fresh_name(self, seg) {
                                    let remaining_bits = self.fresh_var();
                                    self.emit_binop(
                                        remaining_bits,
                                        nera_syntax::ast::BinOp::Sub,
                                        bin_total_bits,
                                        bit_offset_var,
                                    );
                                    let rest_var = self.fresh_var();
                                    self.bind_var(name, rest_var);
                                    self.match_contexts.insert(
                                        rest_var,
                                        MatchContextInfo {
                                            _base_ptr: mc_base_ptr,
                                            bit_offset: bit_offset_var,
                                            remaining_bits,
                                            match_ctx: mc_var,
                                        },
                                    );
                                }
                            }
                            ast::BinSegmentKind::Utf8
                            | ast::BinSegmentKind::Utf16
                            | ast::BinSegmentKind::Utf32 => {
                                // UTF segment: use BsGetUtf* instruction
                                let flags = BinFlags {
                                    signedness: 0,
                                    endianness: match seg.type_spec.endianness {
                                        ast::Endianness::Big => 0,
                                        ast::Endianness::Little => 1,
                                        ast::Endianness::Native => 2,
                                    },
                                };
                                let codepoint = self.fresh_var();
                                let bits_consumed = self.fresh_var();
                                // UTF raw readers share integer extraction's
                                // containing-byte base for reused cursors.
                                let extraction_offset = self.fresh_var();
                                self.emit_binop(
                                    extraction_offset,
                                    ast::BinOp::Add,
                                    bit_offset_var,
                                    initial_bit_offset,
                                );
                                let extraction_end = self.fresh_var();
                                self.emit_binop(
                                    extraction_end,
                                    ast::BinOp::Add,
                                    bin_total_bits,
                                    initial_bit_offset,
                                );
                                match seg.type_spec.typ {
                                    ast::BinSegmentKind::Utf8 => {
                                        self.emit(Instruction::BsGetUtf8(
                                            codepoint,
                                            bits_consumed,
                                            mc_base_ptr,
                                            extraction_offset,
                                            extraction_end,
                                        ));
                                    }
                                    ast::BinSegmentKind::Utf16 => {
                                        self.emit(Instruction::BsGetUtf16(
                                            codepoint,
                                            bits_consumed,
                                            mc_base_ptr,
                                            extraction_offset,
                                            extraction_end,
                                            flags,
                                        ));
                                    }
                                    ast::BinSegmentKind::Utf32 => {
                                        self.emit(Instruction::BsGetUtf32(
                                            codepoint,
                                            bits_consumed,
                                            mc_base_ptr,
                                            extraction_offset,
                                            extraction_end,
                                            flags,
                                        ));
                                    }
                                    _ => unreachable!(),
                                }
                                // Bind variable to codepoint
                                if let Some(name) = fresh_name(self, seg) {
                                    self.bind_var(name, codepoint);
                                }
                                // Advance bit offset by actual bits consumed
                                let new_offset = self.fresh_var();
                                self.emit_binop(
                                    new_offset,
                                    nera_syntax::ast::BinOp::Add,
                                    bit_offset_var,
                                    bits_consumed,
                                );
                                bit_offset_var = new_offset;
                            }
                            _ => {
                                // Integer/float/binary segment: compute total_bits = size * unit
                                let seg_total_bits = match &seg.size {
                                    Some(size_expr) => {
                                        if let Some(n) = size_expr.small_integer() {
                                            // Match the pattern compiler's checked size range.
                                            // An impossible size never reaches this body; use
                                            // the same 2^60 cap as the matcher's fixed tails.
                                            let bits = checked_pattern_segment_bits(n, unit)
                                                .unwrap_or(BINARY_PATTERN_SIZE_LIMIT);
                                            self.emit_const(Literal::Integer(bits))
                                        } else {
                                            // dynamic size — evaluate the expression
                                            let size_var = self.lower_pattern_size_expr(
                                                size_expr,
                                                &earlier_segments,
                                            );
                                            if unit == 1 {
                                                size_var
                                            } else {
                                                let unit_var =
                                                    self.emit_const(Literal::Integer(unit));
                                                let product = self.fresh_var();
                                                self.emit_binop(
                                                    product,
                                                    nera_syntax::ast::BinOp::Mul,
                                                    size_var,
                                                    unit_var,
                                                );
                                                product
                                            }
                                        }
                                    }
                                    None => self.emit_const(Literal::Integer(
                                        match seg.type_spec.typ {
                                            ast::BinSegmentKind::Integer => 8,
                                            ast::BinSegmentKind::Float => 64,
                                            _ => 8,
                                        } * unit,
                                    )),
                                };

                                let flags = BinFlags {
                                    signedness: match seg.type_spec.signedness {
                                        ast::Signedness::Unsigned => 0,
                                        ast::Signedness::Signed => 1,
                                    },
                                    endianness: match seg.type_spec.endianness {
                                        ast::Endianness::Big => 0,
                                        ast::Endianness::Little => 1,
                                        ast::Endianness::Native => 2,
                                    },
                                };

                                let extracted = self.fresh_var();
                                let is_float_seg = seg.type_spec.typ == ast::BinSegmentKind::Float;
                                let is_binary_seg = matches!(
                                    seg.type_spec.typ,
                                    ast::BinSegmentKind::Binary | ast::BinSegmentKind::Bitstring
                                );
                                if is_float_seg {
                                    self.emit(Instruction::BinaryGetFloat(
                                        extracted,
                                        val,
                                        bit_offset_var,
                                        seg_total_bits,
                                        flags,
                                    ));
                                } else if is_binary_seg {
                                    // Accept both a binary and a reused match
                                    // context, including its current offset.
                                    self.emit(Instruction::BsMaterialize(
                                        extracted,
                                        val,
                                        bit_offset_var,
                                        seg_total_bits,
                                    ));
                                } else {
                                    // BsGetIntegerInline now takes bit_offset and bit_count
                                    let extraction_offset = self.fresh_var();
                                    self.emit_binop(
                                        extraction_offset,
                                        nera_syntax::ast::BinOp::Add,
                                        bit_offset_var,
                                        initial_bit_offset,
                                    );
                                    self.emit(Instruction::BsGetIntegerInline(
                                        extracted,
                                        mc_base_ptr,
                                        extraction_offset,
                                        seg_total_bits,
                                        flags,
                                    ));
                                }

                                // Bind variable and register match context for binary segments
                                if let Some(name) = fresh_name(self, seg) {
                                    self.bind_var(name, extracted);
                                    if is_binary_seg {
                                        self.match_contexts.insert(
                                            extracted,
                                            MatchContextInfo {
                                                _base_ptr: mc_base_ptr,
                                                bit_offset: bit_offset_var,
                                                remaining_bits: seg_total_bits,
                                                match_ctx: mc_var,
                                            },
                                        );
                                    }
                                }

                                // Advance bit offset
                                let new_offset = self.fresh_var();
                                self.emit_binop(
                                    new_offset,
                                    nera_syntax::ast::BinOp::Add,
                                    bit_offset_var,
                                    seg_total_bits,
                                );
                                bit_offset_var = new_offset;
                            }
                        }
                        self.collect_pattern_bindings(&seg.value, &mut earlier_segments);
                    }
                }
            }
            ast::Pattern::Map(fields, _) => {
                // Emit MapGet instructions into the body block so variables
                // are defined. The pattern compiler separately handles type
                // checks and branching on failure.
                for field in fields {
                    let key_var = self
                        .lower_pattern_expr(&field.key, &HashSet::new())
                        .unwrap_or_else(|_| self.emit_const(Literal::Nil));
                    let val_var = self.fresh_var();
                    self.emit(Instruction::MapGet(val_var, val, key_var));

                    match &field.value {
                        ast::Pattern::Variable(name, _) => {
                            self.bind_var(*name, val_var);
                        }
                        other => self.pre_bind_pattern_vars(other, val_var, binary_bind_only),
                    }
                }
            }
            ast::Pattern::Record { .. } | ast::Pattern::Concat(..) => {
                // Outer generator patterns may be bound again from the original
                // AST after their desugared forms have already been checked.
                if let Ok(desugared) = self.desugar_pattern(pattern) {
                    self.pre_bind_pattern_vars(&desugared, val, binary_bind_only);
                }
            }
            // Literal patterns and wildcards don't bind variables
            ast::Pattern::Wildcard(_)
            | ast::Pattern::Integer(_, _)
            | ast::Pattern::Char(_, _)
            | ast::Pattern::BigInteger(_, _)
            | ast::Pattern::Float(_, _)
            | ast::Pattern::Arithmetic(..)
            | ast::Pattern::Atom(_, _)
            | ast::Pattern::String(_, _)
            | ast::Pattern::Nil(_) => {}
            ast::Pattern::MacroCall { .. } => unreachable!("MacroCall only in formatter path"),
        }
        self.matching = outer_matching;
    }

    /// Point names bound earlier back at their outer variables. After a `=`
    /// or `?=` pattern is pre-bound, its names read copies defined only once
    /// the match succeeds, but the pattern compiler, which runs in this scope,
    /// compares them and reads them in key and size expressions before then.
    pub(super) fn keep_outer_bindings(&mut self, outer_bindings: &HashMap<AtomId, VarId>) {
        for (&name, &var) in outer_bindings {
            if self.lookup_var(name) != Some(var) {
                self.bind_var(name, var);
            }
        }
    }

    /// Record what code outside a branch that may not run relies on: the
    /// variable each name bound so far reads, and the deferred binary tails.
    /// Reading a tail inside the branch rebinds its name to a term defined
    /// only there and consumes its record. `None` when no tail is deferred.
    pub(super) fn enter_branch(&self) -> Option<BranchState> {
        if self.match_contexts.is_empty() {
            return None;
        }
        Some(BranchState {
            bindings: self.collect_all_bindings(),
            match_contexts: self.match_contexts.clone(),
        })
    }

    /// Undo, for the code after a branch (a sibling branch or the join), what
    /// reading a deferred tail inside it changed: names bound before it read
    /// their outer variables again, and their tail records are restored.
    pub(super) fn leave_branch(&mut self, state: &Option<BranchState>) {
        if let Some(state) = state {
            self.keep_outer_bindings(&state.bindings);
            for (&var, info) in &state.match_contexts {
                self.match_contexts
                    .entry(var)
                    .or_insert_with(|| info.clone());
            }
        }
    }

    /// Lower code whose bindings stay inside it, such as a comprehension's
    /// first generator source. A deferred tail it reads is rebound only in
    /// its scope, so the code after it reads that tail as after a branch.
    pub(super) fn in_local_scope<T>(&mut self, lower: impl FnOnce(&mut Self) -> T) -> T {
        let branch = self.enter_branch();
        self.push_scope();
        let result = lower(self);
        self.pop_scope();
        self.leave_branch(&branch);
        result
    }

    /// Bind variables from a pattern against a value.
    pub(super) fn bind_pattern(
        &mut self,
        pattern: &ast::Pattern,
        val: VarId,
    ) -> Result<(), LowerError> {
        match pattern {
            ast::Pattern::Wildcard(_) => Ok(()),
            ast::Pattern::Variable(name, _) => {
                self.bind_var(*name, val);
                Ok(())
            }
            ast::Pattern::Tuple(elems, _) => {
                for (i, elem) in elems.iter().enumerate() {
                    let elem_var = self.fresh_var();
                    self.emit(Instruction::TupleElement(elem_var, val, i as u32));
                    self.bind_pattern(elem, elem_var)?;
                }
                Ok(())
            }
            ast::Pattern::Cons(..) => {
                let mut value = val;
                let mut rest = pattern;
                while let ast::Pattern::Cons(head, tail, _) = rest {
                    let head_var = self.fresh_var();
                    self.emit(Instruction::ListHead(head_var, value));
                    self.bind_pattern(head, head_var)?;
                    let tail_var = self.fresh_var();
                    self.emit(Instruction::ListTail(tail_var, value));
                    (rest, value) = (tail, tail_var);
                }
                self.bind_pattern(rest, value)?;
                Ok(())
            }
            ast::Pattern::Match(p1, p2, _) => {
                self.bind_pattern(p1, val)?;
                self.bind_pattern(p2, val)?;
                Ok(())
            }
            ast::Pattern::Binary(segments, _) => {
                for seg in segments {
                    if let ast::Pattern::Variable(name, _) = &seg.value {
                        let extracted = self.fresh_var();
                        self.bind_var(*name, extracted);
                    }
                }
                Ok(())
            }
            ast::Pattern::Map(fields, _) => {
                for field in fields {
                    match &field.value {
                        ast::Pattern::Variable(name, _) => {
                            let extracted = self.fresh_var();
                            self.bind_var(*name, extracted);
                        }
                        other => {
                            let dummy = self.fresh_var();
                            self.bind_pattern(other, dummy)?;
                        }
                    }
                }
                Ok(())
            }
            ast::Pattern::Record { .. } | ast::Pattern::Concat(..) => {
                let desugared = self.desugar_pattern(pattern)?;
                self.bind_pattern(&desugared, val)
            }
            // Literal patterns don't bind variables (matching is done elsewhere)
            ast::Pattern::Integer(_, _)
            | ast::Pattern::Char(_, _)
            | ast::Pattern::BigInteger(_, _)
            | ast::Pattern::Float(_, _)
            | ast::Pattern::Arithmetic(..)
            | ast::Pattern::Atom(_, _)
            | ast::Pattern::String(_, _)
            | ast::Pattern::Nil(_) => Ok(()),
            ast::Pattern::MacroCall { .. } => unreachable!("MacroCall only in formatter path"),
        }
    }

    /// Expand record and `++` patterns before both matching and variable binding.
    /// Unspecified record fields use the `_ = Pattern` field, if any.
    pub(super) fn desugar_pattern(&self, pat: &ast::Pattern) -> Result<ast::Pattern, LowerError> {
        Ok(match pat {
            ast::Pattern::Record {
                record_name,
                fields,
                span,
            } => {
                let rec_def = self.record_def(*record_name, *span)?;
                let field_map: HashMap<AtomId, &ast::Pattern> = fields
                    .iter()
                    .filter_map(|f| f.field_name.map(|name| (name, &f.pattern)))
                    .collect();
                let wildcard = fields
                    .iter()
                    .find(|f| f.field_name.is_none())
                    .map(|f| &f.pattern);

                let mut tuple_elems = Vec::with_capacity(rec_def.fields.len() + 1);
                // Element 0: match the record tag
                tuple_elems.push(ast::Pattern::Atom(*record_name, *span));

                for field_def in &rec_def.fields {
                    if let Some(sub_pat) = field_map.get(&field_def.name).copied().or(wildcard) {
                        tuple_elems.push(self.desugar_pattern(sub_pat)?);
                    } else {
                        tuple_elems.push(ast::Pattern::Wildcard(*span));
                    }
                }

                ast::Pattern::Tuple(tuple_elems, *span)
            }
            ast::Pattern::Tuple(elems, span) => {
                let desugared = elems
                    .iter()
                    .map(|p| self.desugar_pattern(p))
                    .collect::<Result<Vec<_>, _>>()?;
                ast::Pattern::Tuple(desugared, *span)
            }
            ast::Pattern::Cons(..) => {
                let mut cells = Vec::new();
                let mut rest = pat;
                while let ast::Pattern::Cons(head, tail, span) = rest {
                    cells.push((self.desugar_pattern(head)?, *span));
                    rest = tail;
                }
                let tail = self.desugar_pattern(rest)?;
                cells.into_iter().rev().fold(tail, |tail, (head, span)| {
                    ast::Pattern::Cons(head.into(), tail.into(), span)
                })
            }
            ast::Pattern::Match(p1, p2, span) => ast::Pattern::Match(
                Box::new(self.desugar_pattern(p1)?),
                Box::new(self.desugar_pattern(p2)?),
                *span,
            ),
            ast::Pattern::Map(fields, span) => ast::Pattern::Map(
                fields
                    .iter()
                    .map(|field| {
                        Ok(ast::MapPatternField {
                            key: field.key.clone(),
                            value: self.desugar_pattern(&field.value)?,
                            span: field.span,
                        })
                    })
                    .collect::<Result<Vec<_>, LowerError>>()?,
                *span,
            ),
            ast::Pattern::Concat(..) => {
                let mut prefixes = Vec::new();
                let mut rest = pat;
                while let ast::Pattern::Concat(prefix, tail, span) = rest {
                    if let Some(invalid) = span.invalid_prefix {
                        return Err(LowerError::InvalidPattern(
                            "illegal pattern".into(),
                            Some(invalid),
                        ));
                    }
                    prefixes.push(prefix.as_ref());
                    rest = tail;
                }
                let mut result = self.desugar_pattern(rest)?;
                for prefix in prefixes.into_iter().rev() {
                    let mut cells = Vec::new();
                    let mut current = prefix;
                    loop {
                        match current {
                            ast::Pattern::Cons(head, next, span) => {
                                cells.push((head.as_ref(), *span));
                                current = next;
                            }
                            ast::Pattern::Nil(_) => break,
                            ast::Pattern::String(s, span) => {
                                result = string_to_cons_pattern_with_tail(s, *span, result);
                                break;
                            }
                            _ => unreachable!("unexpanded or invalid list prefix"),
                        }
                    }
                    for (head, span) in cells.into_iter().rev() {
                        result = ast::Pattern::Cons(head.clone().into(), result.into(), span);
                    }
                }
                result
            }
            // Binary segment values were checked before lowering, so they cannot
            // contain another pattern that needs desugaring.
            _ => pat.clone(),
        })
    }

    // ---- Binary helpers ----

    /// Convert an AST `BinSegmentType` into IR `BinFlags`.
    pub(super) fn ast_type_spec_to_bin_flags(&self, spec: &ast::BinSegmentType) -> BinFlags {
        BinFlags {
            signedness: match spec.signedness {
                Signedness::Unsigned => 0,
                Signedness::Signed => 1,
            },
            endianness: match spec.endianness {
                Endianness::Big => 0,
                Endianness::Little => 1,
                Endianness::Native => 2,
            },
        }
    }
}
