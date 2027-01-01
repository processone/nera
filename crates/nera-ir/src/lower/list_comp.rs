//! Shared list and binary comprehension lowering.

use super::{IrBuilder, LowerError};
use crate::ir::*;
use crate::passes::insert_backedge_yield_checks;
use crate::pattern::{self, MatchClause};
use nera_syntax::ast::{self, AtomId, BinOp};
use std::collections::{HashMap, HashSet};

/// A generator's pattern, its source and its filters. Sources and filters
/// are the comprehension's own expressions: branch exports find them by
/// address.
type GeneratorGroup<'a> = (ast::Pattern, &'a ast::Expr, Vec<&'a ast::Expr>);
type QualifierGroups<'a> = (Vec<GeneratorGroup<'a>>, Vec<GeneratorKind>);

#[derive(Clone, Copy, PartialEq, Eq)]
enum GeneratorKind {
    List(ast::ListGeneratorMode),
    Binary,
}

impl IrBuilder {
    /// Lower either comprehension form with tail-recursive auxiliary helpers.
    /// Binary comprehensions use the same iteration, capture and accumulation
    /// path, raise badarg at an iteration whose body is not a bitstring, then
    /// finalize with `list_to_bitstring(lists:reverse(Acc))`, which packs
    /// bodies that are not whole bytes (`<<X:4>>`) without padding.
    ///
    /// Uses the **accumulator + reverse** approach (like BEAM): each helper
    /// prepends elements to an accumulator list and tail-calls itself. When
    /// the iterator is exhausted, the outermost helper reverses the
    /// accumulator to restore correct order. This avoids O(N) OS stack
    /// frames that the old head-recursive approach required.
    ///
    /// For `[Body || P0 <- E0, F0…, P1 <- E1, F1…, …]`:
    ///
    ///   helper_0(Iter0, Acc, Captured…)
    ///     [H|T] → bind P0, check F0…, tail-call helper_1(eval(E1), Acc, T, H, Captured…)
    ///     []    → return lists:reverse(Acc)
    ///
    ///   helper_K(IterK, Acc, Tail0…TailK-1, Head0…HeadK-1, Captured…)
    ///     [H|T] → rebind outer patterns, bind PK, check FK…,
    ///             if innermost: tail-call self(T, [Body|Acc], …)
    ///             else:         tail-call helper_{K+1}(eval(E_{K+1}), Acc, …)
    ///     []    → tail-call helper_{K-1}(TailK-1, Acc, …)
    ///
    /// Any other IterK of a list generator (a source that is not a list, or
    /// an improper tail) raises `error({bad_generator, IterK})`, as on BEAM;
    /// so does a binary generator's source that is not a bitstring. A filter
    /// that is not a guard test and returns neither `true` nor `false` raises
    /// `error({bad_filter, Value})`. A strict list generator raises
    /// `error({badmatch, Element})` instead of skipping a nonmatching element.
    pub(super) fn lower_comprehension(
        &mut self,
        body_expr: &ast::Expr,
        qualifiers: &[ast::LcQualifier],
        finalize_as_binary: bool,
    ) -> Result<VarId, LowerError> {
        let leading_filters = qualifiers
            .iter()
            .take_while(|q| matches!(q, ast::LcQualifier::Filter(..)))
            .count();
        if leading_filters > 0 {
            return self.in_local_scope(|builder| {
                builder.lower_leading_comprehension_filters(
                    body_expr,
                    qualifiers,
                    leading_filters,
                    finalize_as_binary,
                )
            });
        }

        // ── 1. Split qualifiers into generator groups ──
        let (groups, kinds) = Self::split_lc_qualifiers(qualifiers)?;
        let n = groups.len();

        // ── 2. Evaluate outermost source expression in enclosing scope ──
        // Names it binds stay local to it, as on BEAM: neither the other
        // qualifiers nor the code after the comprehension see them.
        let source_0 = self.in_local_scope(|builder| builder.lower_expr(groups[0].1, false))?;

        // ── 3. Analyse free variables ──
        let captured_vars = self.collect_lc_captures(&groups, body_expr);

        // ── 4. Pre-generate helper function names for all generators ──
        let mut helpers: Vec<(AtomId, String)> = Vec::new(); // (name_id, mangled)
        let prefix = if finalize_as_binary { "bc" } else { "lc" };
        for _ in 0..n {
            let id = self.lc_counter;
            self.lc_counter += 1;
            let name_str = format!("__{prefix}_{id}");
            let mangled = format!("{}__{prefix}_{id}", self.module_name.0);
            let name_id = self.fresh_atom_id();
            self.atom_names.insert(name_id, name_str);
            helpers.push((name_id, mangled));
        }

        // ── 5. Build all helper functions ──
        let saved = self.save_state();
        // Each completed helper records the names its filters introduced.
        // Later helpers carry their values, not expressions to evaluate again.
        let mut filter_bindings = Vec::new();

        for k in 0..n {
            if k > 0 {
                // Reset builder state for the next helper function.
                self.current_blocks = Vec::new();
                self.current_block_id = None;
                self.current_instructions = Vec::new();
                self.current_terminator = None;
                self.next_var = 0;
                self.next_block = 0;
                self.scopes = vec![HashMap::new()];
            }
            self.build_lc_helper(
                k,
                n,
                &groups,
                &helpers,
                &captured_vars,
                body_expr,
                finalize_as_binary,
                &kinds,
                &mut filter_bindings,
            )?;
        }

        self.restore_state(saved);

        // ── 6. Call outermost helper from the enclosing function ──
        let call_result = self.fresh_var();
        let nil_acc = self.emit_const(Literal::Nil);
        let mut args = vec![source_0, nil_acc];
        // helper_0 has no tails/heads (k=0), only captured vars
        for (_, vid) in &captured_vars {
            args.push(*vid);
        }
        self.emit(Instruction::Call(
            call_result,
            CallTarget::Local(helpers[0].0),
            args,
        ));
        // An error in the comprehension skips the rest of a try body.
        self.branch_on_pending_exception();

        Ok(call_result)
    }

    /// Leading filters run once, before the first source, in the comprehension's
    /// local scope. Keep their bindings available to later filters, sources and
    /// captures, but not to code after the comprehension.
    fn lower_leading_comprehension_filters(
        &mut self,
        body_expr: &ast::Expr,
        qualifiers: &[ast::LcQualifier],
        leading_filters: usize,
        finalize_as_binary: bool,
    ) -> Result<VarId, LowerError> {
        let skip_block = self.fresh_block_with_id();
        let join_block = self.fresh_block_with_id();
        let result = self.fresh_var();
        for qualifier in &qualifiers[..leading_filters] {
            let ast::LcQualifier::Filter(filter, _) = qualifier else {
                unreachable!("leading qualifiers are filters");
            };
            let next_block = self.fresh_block_with_id();
            self.lower_comprehension_filter(filter, next_block, skip_block)?;
            self.start_block(next_block);
        }

        let value = if leading_filters < qualifiers.len() {
            self.lower_comprehension(
                body_expr,
                &qualifiers[leading_filters..],
                finalize_as_binary,
            )?
        } else {
            let element = self.lower_comprehension_body(body_expr, finalize_as_binary)?;
            if finalize_as_binary {
                element
            } else {
                let nil = self.emit_const(Literal::Nil);
                let list = self.fresh_var();
                self.emit(Instruction::MakeCons(list, element, nil));
                list
            }
        };
        self.emit(Instruction::Move(result, value));
        self.set_terminator(Terminator::Jump(join_block, vec![]));
        self.close_current_block();

        self.start_block(skip_block);
        let empty = self.emit_const(Literal::Nil);
        let empty = if finalize_as_binary {
            let bits = self.fresh_var();
            self.emit(Instruction::Call(
                bits,
                CallTarget::Bif("list_to_bitstring".to_string()),
                vec![empty],
            ));
            bits
        } else {
            empty
        };
        self.emit(Instruction::Move(result, empty));
        self.set_terminator(Terminator::Jump(join_block, vec![]));
        self.close_current_block();
        self.start_block(join_block);
        Ok(result)
    }

    /// Evaluate one filter, then continue at `next` when it is `true` and at
    /// `skip` when it is not. Guard-expression filters fail rather than raise,
    /// just like `when` tests: any value but `true` skips. Classify the whole
    /// expression before lowering: an ordinary call anywhere inside it must
    /// keep its exceptions, even if it calls a BIF. Any other filter must
    /// return a boolean; another value raises `error({bad_filter, Value})`,
    /// as on BEAM.
    fn lower_comprehension_filter(
        &mut self,
        filter: &ast::Expr,
        next: BlockId,
        skip: BlockId,
    ) -> Result<(), LowerError> {
        if crate::warnings::is_guard_expr(
            filter,
            &self.atom_names,
            &self.resolution,
            &self.record_defs,
        ) {
            let condition = self.lower_guard_expr(filter);
            self.set_terminator(Terminator::Branch(condition, next, skip));
            self.close_current_block();
            return Ok(());
        }
        // A branch takes its first target only when its condition is the
        // atom `true`, so `true` costs no more than before. A filter that
        // can only return a boolean, such as `id(X) > 0`, needs no check.
        let value = self.lower_expr(filter, false)?;
        if Self::expr_is_boolean(filter) {
            self.set_terminator(Terminator::Branch(value, next, skip));
            self.close_current_block();
            return Ok(());
        }
        let not_true_block = self.fresh_block_with_id();
        self.set_terminator(Terminator::Branch(value, next, not_true_block));
        self.close_current_block();

        self.start_block(not_true_block);
        let false_atom = self.emit_const(Literal::Atom(self.false_atom_id));
        let is_false = self.fresh_var();
        self.emit(Instruction::BinOp(
            is_false,
            BinOp::ExactEq,
            value,
            false_atom,
        ));
        let bad_block = self.fresh_block_with_id();
        self.set_terminator(Terminator::Branch(is_false, skip, bad_block));
        self.close_current_block();

        self.start_block(bad_block);
        let tag = self.atom_id_for("bad_filter");
        let tag = self.emit_const(Literal::Atom(tag));
        let reason = self.fresh_var();
        self.emit(Instruction::MakeTuple(reason, vec![tag, value]));
        let raised = self.fresh_var();
        self.emit(Instruction::RaiseException(
            raised,
            ExceptionClass::Error,
            reason,
        ));
        self.set_raise_terminator(raised);
        self.close_current_block();
        Ok(())
    }

    /// Split LC qualifiers into generator groups. Leading filters have already
    /// been lowered, so the first qualifier here is a generator.
    /// Each group: (pattern, source_expr, [filter_exprs]).
    /// Keep binary patterns intact: their sizes and segment boundaries define
    /// how much source each iteration consumes.
    /// Returns the groups and their corresponding generator kinds.
    fn split_lc_qualifiers(
        qualifiers: &[ast::LcQualifier],
    ) -> Result<QualifierGroups<'_>, LowerError> {
        let mut groups: Vec<GeneratorGroup<'_>> = Vec::new();
        let mut kinds = Vec::new();

        for q in qualifiers {
            match q {
                ast::LcQualifier::MapGenerator { .. } => {}
                ast::LcQualifier::Generator(pat, expr, generator) => {
                    groups.push((pat.clone(), expr.as_ref(), Vec::new()));
                    kinds.push(GeneratorKind::List(generator.mode));
                }
                ast::LcQualifier::BinGenerator(pat, expr, _) => {
                    // Every field is sized: lower_module rejected unsized
                    // `<=` fields before lowering any function, so this
                    // generator always advances its cursor.
                    groups.push((pat.clone(), expr.as_ref(), Vec::new()));
                    kinds.push(GeneratorKind::Binary);
                }
                ast::LcQualifier::Filter(expr, _) => {
                    if let Some(last) = groups.last_mut() {
                        last.2.push(expr.as_ref());
                    }
                }
            }
        }

        if groups.is_empty() {
            return Err(LowerError::Unsupported(
                "list comprehension requires at least one generator".into(),
                None,
            ));
        }
        Ok((groups, kinds))
    }

    /// Capture expression reads before the generator that shadows their name.
    /// Earlier generator and filter values travel through helper parameters,
    /// not captures.
    fn collect_lc_captures(
        &mut self,
        groups: &[GeneratorGroup<'_>],
        body: &ast::Expr,
    ) -> Vec<(AtomId, VarId)> {
        let mut bound = HashSet::new();
        let mut referenced = HashSet::new();
        for (index, (pat, source, filters)) in groups.iter().enumerate() {
            let mut reads = HashSet::new();
            if index > 0 {
                self.collect_expr_refs(source, &mut reads);
            }
            crate::warnings::collect_pattern_refs(pat, &mut reads);
            referenced.extend(reads.difference(&bound).copied());
            self.collect_pattern_bindings(pat, &mut bound);
            for filter in filters {
                let mut reads = HashSet::new();
                self.collect_expr_refs(filter, &mut reads);
                referenced.extend(reads.difference(&bound).copied());
            }
        }
        let mut reads = HashSet::new();
        self.collect_expr_refs(body, &mut reads);
        referenced.extend(reads.difference(&bound).copied());
        let mut names: Vec<_> = referenced
            .into_iter()
            .filter(|name| self.lookup_var(*name).is_some())
            .collect();
        names.sort_by_key(|name| name.0);
        names
            .into_iter()
            .map(|name| {
                let var = self.lookup_var(name).expect("capture exists");
                (name, self.materialize_bound_variable(name, var))
            })
            .collect()
    }

    /// Generator value bindings are fresh; keys and sizes still read the
    /// inputs before this generator. Repeated value names remain comparisons.
    fn bind_generator_pattern(
        &mut self,
        pattern: &ast::Pattern,
        element: VarId,
        binary_bind_only: bool,
    ) {
        self.with_pattern_inputs(self.collect_all_bindings(), |builder| {
            builder.pre_bind_pattern_vars(pattern, element, binary_bind_only);
        });
    }

    /// Evaluate one iteration's body. A binary comprehension appends it as
    /// `<<Acc/bitstring, Body/bitstring>>` on BEAM, so a body that is not a
    /// bitstring raises badarg at this iteration, after its own side effects
    /// and before later iterations run. Binary bodies need no check.
    fn lower_comprehension_body(
        &mut self,
        body_expr: &ast::Expr,
        finalize_as_binary: bool,
    ) -> Result<VarId, LowerError> {
        let elem = self.lower_expr(body_expr, false)?;
        if !finalize_as_binary
            || matches!(body_expr, ast::Expr::Binary(..) | ast::Expr::BinComp(..))
        {
            return Ok(elem);
        }
        let is_bits = self.fresh_var();
        self.emit(Instruction::TypeTest(
            is_bits,
            TypeTestKind::IsBitstring,
            elem,
        ));
        let append_block = self.fresh_block_with_id();
        let invalid_block = self.fresh_block_with_id();
        self.set_terminator(Terminator::Branch(is_bits, append_block, invalid_block));
        self.close_current_block();
        // An exception raised by the body has already left this helper, so
        // badarg never replaces it.
        self.start_block(invalid_block);
        let badarg = self.atom_id_for("badarg");
        let badarg = self.emit_const(Literal::Atom(badarg));
        let raised = self.fresh_var();
        self.emit(Instruction::RaiseException(
            raised,
            ExceptionClass::Error,
            badarg,
        ));
        self.set_raise_terminator(raised);
        self.close_current_block();
        self.start_block(append_block);
        Ok(elem)
    }

    /// Build one LC helper function (helper_k of n total).
    ///
    /// Parameters for helper_k:
    ///   iter_k, acc, tail_0…tail_{k-1}, head_0…head_{k-1}, captured…, filter_values…
    ///
    /// The accumulator collects elements in reverse order. When the outermost
    /// helper (k==0) reaches the nil case, it reverses the accumulator via
    /// `lists:reverse/1`.
    #[expect(
        clippy::too_many_arguments,
        reason = "Explicit compiler state and continuation operands are kept aligned with the existing lowering interface"
    )]
    fn build_lc_helper(
        &mut self,
        k: usize,
        n: usize,
        groups: &[GeneratorGroup<'_>],
        helpers: &[(AtomId, String)], // (name_id, mangled)
        captured_vars: &[(AtomId, VarId)],
        body_expr: &ast::Expr,
        finalize_as_binary: bool,
        generator_kinds: &[GeneratorKind],
        filter_bindings: &mut Vec<Vec<AtomId>>,
    ) -> Result<(), LowerError> {
        let (helper_name_id, ref helper_mangled) = helpers[k];
        let kind = generator_kinds[k];
        let binary = kind == GeneratorKind::Binary;
        // Each helper is its own function. Deferred tails recorded while
        // building the previous helper name that helper's variables.
        self.match_contexts.clear();

        // ── Create parameters ──
        let entry_block = self.fresh_block_with_id();
        let iter_param = self.fresh_var();
        let acc_param = self.fresh_var();

        let mut tail_params: Vec<VarId> = Vec::new();
        for _ in 0..k {
            tail_params.push(self.fresh_var());
        }
        let mut head_params: Vec<VarId> = Vec::new();
        for _ in 0..k {
            head_params.push(self.fresh_var());
        }
        let mut env_params: Vec<VarId> = Vec::new();
        for (name, _) in captured_vars {
            let param = self.fresh_var();
            env_params.push(param);
            self.bind_var(*name, param);
        }

        // Preserve one slot per binding layer, even if a later generator
        // shadows the same name. Resuming an outer helper needs its old value.
        let filter_params: Vec<Vec<(AtomId, VarId)>> = filter_bindings
            .iter()
            .map(|names| names.iter().map(|name| (*name, self.fresh_var())).collect())
            .collect();
        let carried_filters: Vec<VarId> = filter_params
            .iter()
            .flatten()
            .map(|(_, var)| *var)
            .collect();
        let helper_arity =
            2 + 2 * k as u32 + env_params.len() as u32 + carried_filters.len() as u32;
        self.module_functions
            .insert((helper_name_id, helper_arity), helper_mangled.clone());
        let mut new_filter_names = Vec::new();

        // ── Nil block ──
        let nil_block = self.fresh_block_with_id();
        self.start_block(nil_block);
        if k == 0 {
            // Outermost helper: reverse the accumulator and return.
            let reversed = self.fresh_var();
            self.emit(Instruction::Call(
                reversed,
                CallTarget::Bif("lists_reverse".to_string()),
                vec![acc_param],
            ));
            if finalize_as_binary {
                // Binary comprehension: concatenate the reversed list's
                // bitstrings bit by bit.
                let binary_result = self.fresh_var();
                self.emit(Instruction::Call(
                    binary_result,
                    CallTarget::Bif("list_to_bitstring".to_string()),
                    vec![reversed],
                ));
                self.set_terminator(Terminator::Return(binary_result));
            } else {
                self.set_terminator(Terminator::Return(reversed));
            }
        } else {
            // Chain back to helper_{k-1}: resume iterating the outer list,
            // passing the accumulator through.
            let mut chain_args = vec![tail_params[k - 1], acc_param];
            for item in tail_params[..k - 1].iter() {
                chain_args.push(*item);
            }
            for item in head_params[..k - 1].iter() {
                chain_args.push(*item);
            }
            chain_args.extend_from_slice(&env_params);
            chain_args.extend(filter_params[..k - 1].iter().flatten().map(|(_, var)| *var));
            self.set_terminator(Terminator::TailCall(
                CallTarget::Local(helpers[k - 1].0),
                chain_args,
            ));
        }
        self.close_current_block();

        // ── Cons block ──
        let cons_block = self.fresh_block_with_id();
        self.start_block(cons_block);
        self.push_scope();

        let head_var = self.fresh_var();
        let tail_var = self.fresh_var();
        if !binary {
            self.emit(Instruction::ListHead(head_var, iter_param));
            self.emit(Instruction::ListTail(tail_var, iter_param));
        }

        // Re-bind outer generator patterns from their head params. They have
        // already matched, and this generator's match may read them (a
        // segment size), so they are extracted before it runs.
        for j in 0..k {
            self.bind_generator_pattern(&groups[j].0, head_params[j], false);
            for (name, var) in &filter_params[j] {
                self.bind_var(*name, *var);
            }
        }

        let generator_inputs = self.collect_all_bindings();
        let generator_scopes = self.scopes.clone();
        let generator_match_contexts = self.match_contexts.clone();

        // Validate this generator before destructuring, filtering or evaluating
        // its body.
        let dispatch_block = self.current_block_id.expect("cons block is open");
        let matched_block = self.fresh_block_with_id();
        let mismatch_block = self.fresh_block_with_id();
        self.close_current_block();
        self.start_block(matched_block);

        // Bind current generator pattern.
        let generator_pattern = self.desugar_record_pattern(&groups[k].0)?;
        // Binary-prefix matching defines these placeholders directly. Do not
        // materialize and extract the same prefix again in the innermost body.
        self.bind_generator_pattern(&generator_pattern, head_var, binary);
        // Direct binary matching writes only these destination placeholders.
        // Keep them, but not later filter/body bindings, when compiling the
        // match. Key and size reads still use generator_inputs above.
        let (generator_scopes, generator_match_contexts) = if binary {
            (self.scopes.clone(), self.match_contexts.clone())
        } else {
            (generator_scopes, generator_match_contexts)
        };

        let before_filters = self.collect_all_bindings();
        let filters = &groups[k].2;
        let is_innermost = k == n - 1;

        // Helper: build args for a self tail-call.
        // self(tail_var, acc_var, tail_0…tail_{k-1}, head_0…head_{k-1}, captured…, filter_values…)
        let build_self_args = |tail_params: &[VarId],
                               head_params: &[VarId],
                               env_params: &[VarId],
                               tail_var: VarId,
                               acc_var: VarId|
         -> Vec<VarId> {
            let mut a = vec![tail_var, acc_var];
            a.extend_from_slice(tail_params);
            a.extend_from_slice(head_params);
            a.extend_from_slice(env_params);
            a.extend_from_slice(&carried_filters);
            a
        };

        if filters.is_empty() {
            // ── No filters ──
            if is_innermost {
                let elem = self.lower_comprehension_body(body_expr, finalize_as_binary)?;

                // Prepend element to accumulator: new_acc = [elem | acc]
                let new_acc = self.fresh_var();
                self.emit(Instruction::MakeCons(new_acc, elem, acc_param));
                // Tail-call self with updated accumulator
                let self_args =
                    build_self_args(&tail_params, &head_params, &env_params, tail_var, new_acc);
                self.set_terminator(Terminator::TailCall(
                    CallTarget::Local(helper_name_id),
                    self_args,
                ));
            } else {
                // Delegate to helper_{k+1}, passing accumulator through.
                let next_iter = self.lower_expr(groups[k + 1].1, false)?;

                let mut inner_args = vec![next_iter, acc_param];
                // tails for k+1: tail_0…tail_{k-1}, tail_var
                inner_args.extend_from_slice(&tail_params);
                inner_args.push(tail_var);
                // heads for k+1: head_0…head_{k-1}, head_var
                inner_args.extend_from_slice(&head_params);
                inner_args.push(head_var);
                inner_args.extend_from_slice(&env_params);
                inner_args.extend_from_slice(&carried_filters);
                self.set_terminator(Terminator::TailCall(
                    CallTarget::Local(helpers[k + 1].0),
                    inner_args,
                ));
            }
        } else {
            // ── With filters ──
            let produce_block = self.fresh_block_with_id();
            let skip_block = self.fresh_block_with_id();

            // Filters run in order and stop at the first that is not true,
            // as on BEAM: `X /= 0.0, 1 / X > 0` never divides by zero.
            for (index, filter_expr) in filters.iter().enumerate() {
                let next_block = if index + 1 == filters.len() {
                    produce_block
                } else {
                    self.fresh_block_with_id()
                };
                self.lower_comprehension_filter(filter_expr, next_block, skip_block)?;
                if next_block != produce_block {
                    self.start_block(next_block);
                }
            }

            // ── Produce block ──
            self.start_block(produce_block);
            if is_innermost {
                let elem = self.lower_comprehension_body(body_expr, finalize_as_binary)?;

                // Prepend element to accumulator: new_acc = [elem | acc]
                let new_acc = self.fresh_var();
                self.emit(Instruction::MakeCons(new_acc, elem, acc_param));
                // Tail-call self with updated accumulator
                let self_args =
                    build_self_args(&tail_params, &head_params, &env_params, tail_var, new_acc);
                self.set_terminator(Terminator::TailCall(
                    CallTarget::Local(helper_name_id),
                    self_args,
                ));
            } else {
                // Lowering may retain names from skipped short-circuit
                // operands. Only definite exports can cross helper boundaries.
                let mut definite = HashSet::new();
                for filter in filters {
                    crate::warnings::collect_exported_bindings(filter, &mut definite);
                }
                new_filter_names = definite
                    .into_iter()
                    .filter(|name| {
                        !before_filters.contains_key(name) && self.lookup_var(*name).is_some()
                    })
                    .collect();
                new_filter_names.sort_by_key(|name| name.0);
                // Materialize deferred tails before passing them to a helper.
                let new_filter_values: Vec<VarId> = new_filter_names
                    .iter()
                    .map(|name| {
                        let var = self.lookup_var(*name).expect("filter binding exists");
                        self.materialize_bound_variable(*name, var)
                    })
                    .collect();
                let next_iter = self.lower_expr(groups[k + 1].1, false)?;

                let mut inner_args = vec![next_iter, acc_param];
                inner_args.extend_from_slice(&tail_params);
                inner_args.push(tail_var);
                inner_args.extend_from_slice(&head_params);
                inner_args.push(head_var);
                inner_args.extend_from_slice(&env_params);
                inner_args.extend_from_slice(&carried_filters);
                inner_args.extend_from_slice(&new_filter_values);
                self.set_terminator(Terminator::TailCall(
                    CallTarget::Local(helpers[k + 1].0),
                    inner_args,
                ));
            }
            self.close_current_block();

            // ── Skip block ──
            self.start_block(skip_block);
            let skip_args =
                build_self_args(&tail_params, &head_params, &env_params, tail_var, acc_param);
            self.set_terminator(Terminator::TailCall(
                CallTarget::Local(helper_name_id),
                skip_args,
            ));
            self.close_current_block();
        }

        if self.current_block_id.is_some() {
            self.close_current_block();
        }

        self.start_block(mismatch_block);
        if kind == GeneratorKind::List(ast::ListGeneratorMode::Strict) {
            self.finish_generator_error("badmatch", head_var);
        } else {
            let skip_args =
                build_self_args(&tail_params, &head_params, &env_params, tail_var, acc_param);
            self.set_terminator(Terminator::TailCall(
                CallTarget::Local(helper_name_id),
                skip_args,
            ));
        }
        self.close_current_block();

        // Generator variables introduce a fresh scope: unlike ordinary match
        // expressions, they do not pin names already bound outside the generator.
        // The body was lowered first; none of its bindings may supply inputs
        // to the match that runs before it.
        self.scopes = generator_scopes;
        self.match_contexts = generator_match_contexts;
        let match_entry = self.with_pattern_inputs(generator_inputs, |builder| {
            if binary {
                pattern::compile_binary_generator(
                    builder,
                    iter_param,
                    &generator_pattern,
                    ((k + 1 < n).then_some(head_var), tail_var),
                    matched_block,
                    mismatch_block,
                    nil_block,
                )
            } else {
                let clause = MatchClause {
                    patterns: vec![generator_pattern],
                    guard: None,
                    body_block: matched_block,
                };
                pattern::compile_match(builder, &[head_var], &[clause], mismatch_block)
            }
        });
        self.patch_block_terminator(dispatch_block, Terminator::Jump(match_entry, vec![]));
        self.pop_scope();

        // Binary iterators match prefixes directly, including partial-byte
        // sources. List iterators continue on a cons and end on []. Any other
        // source, or an improper tail such as the `a` in [1 | a], is a
        // bad_generator carrying that term, not exhaustion, as on BEAM.
        self.start_block(entry_block);
        let invalid_block = self.fresh_block_with_id();
        if binary {
            let is_bits = self.fresh_var();
            self.emit(Instruction::TypeTest(
                is_bits,
                TypeTestKind::IsBitstring,
                iter_param,
            ));
            self.set_terminator(Terminator::Branch(is_bits, cons_block, invalid_block));
        } else {
            let not_nil_block = self.fresh_block_with_id();
            let nil_const = self.emit_const(Literal::Nil);
            let not_nil = self.fresh_var();
            self.emit(Instruction::BinOp(
                not_nil,
                BinOp::ExactNotEq,
                iter_param,
                nil_const,
            ));
            self.set_terminator(Terminator::Branch(not_nil, not_nil_block, nil_block));
            self.close_current_block();
            // Past [], a list is a cons cell.
            self.start_block(not_nil_block);
            let is_cons = self.fresh_var();
            self.emit(Instruction::TypeTest(
                is_cons,
                TypeTestKind::IsList,
                iter_param,
            ));
            self.set_terminator(Terminator::Branch(is_cons, cons_block, invalid_block));
        }
        self.close_current_block();
        self.start_block(invalid_block);
        self.finish_generator_error("bad_generator", iter_param);
        self.close_current_block();

        // ── Package the helper function ──
        let mut all_params = vec![iter_param, acc_param];
        all_params.extend_from_slice(&tail_params);
        all_params.extend_from_slice(&head_params);
        all_params.extend_from_slice(&env_params);
        all_params.extend_from_slice(&carried_filters);
        let mut helper_func = IrFunction {
            name: helper_name_id,
            arity: helper_arity,
            mangled_name: helper_mangled.clone(),
            blocks: std::mem::take(&mut self.current_blocks),
            protected_values: std::mem::take(&mut self.protected_values),
            entry_block,
            params: all_params,
            line: 0,
        };
        #[cfg(test)]
        crate::passes::assert_valid(&helper_func, "before helper yield insertion");
        insert_backedge_yield_checks(&mut helper_func);
        #[cfg(test)]
        crate::passes::assert_valid(&helper_func, "after helper yield insertion");
        self.functions.push(helper_func);
        filter_bindings.push(new_filter_names);

        Ok(())
    }
    fn finish_generator_error(&mut self, tag: &str, value: VarId) {
        let tag = self.atom_id_for(tag);
        let tag = self.emit_const(Literal::Atom(tag));
        let reason = self.fresh_var();
        self.emit(Instruction::MakeTuple(reason, vec![tag, value]));
        let result = self.fresh_var();
        self.emit(Instruction::RaiseException(
            result,
            ExceptionClass::Error,
            reason,
        ));
        self.set_terminator(Terminator::Return(result));
    }
}
