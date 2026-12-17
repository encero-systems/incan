//! Lowering for `await` and `race` suspension points.

use super::control_flow::intersect_local_states;
use super::{AbiV0RuntimeRequirement, BodyBuilder, IncanType, ast, bir, hir_span, semantic_type_from_resolved};

impl<'type_info, 'source> BodyBuilder<'type_info, 'source> {
    /// Lower `await expr` into a [`bir::StatementKind::Await`] suspension point.
    ///
    /// The awaited operand is read through the ordinary ownership path, so the suspension carries the same
    /// [`bir::OwnershipFact`]/last-use discipline as any other read. The resumed value lands in a fresh temporary,
    /// which is what makes the suspension's destination explicit rather than implied by the surrounding statement.
    /// The checker's selected output crosses unchanged, including native error and provider identities.
    ///
    /// Records [`AbiV0RuntimeRequirement::AsyncRuntime`] on the enclosing body so a consumer reads the requirement
    /// off the body it applies to instead of re-deriving it from the program's imports and declaration modifiers.
    pub(super) fn lower_await(
        &mut self,
        awaited: &ast::Spanned<ast::Expr>,
        span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        if let ast::Expr::Try(inner) = &awaited.node
            && self.checked_async_call(inner)
        {
            let result_type = match self.resolve_ty(inner.span) {
                IncanType::Generic { base, mut args }
                    if base == incan_lang::lang::callables::ASYNC_OUTPUT && args.len() == 1 =>
                {
                    args.remove(0)
                }
                output => output,
            };
            let operand = self.emit_await(inner, result_type.clone(), inner.span, scope, out);
            return self.emit_try(operand, result_type, span, scope, out);
        }
        if let Some((call_span, access)) = self.awaited_direct_view(awaited) {
            let output = super::returned_views::reference_value(self.resolve_ty(call_span), access);
            let _physical_reference = self.emit_await(awaited, output, span, scope, out);
            return match self.awaited_view_places.remove(&call_span) {
                Some((place, retained_access)) if retained_access == access => {
                    bir::Operand::place(place, super::returned_views::view_fact(access), false)
                }
                _ => self.unsupported_operand(
                    "awaited returned view has no substituted source place".into(),
                    scope,
                    hir_span(span),
                    out,
                ),
            };
        }
        self.emit_await(awaited, self.resolve_ty(span), span, scope, out)
    }

    /// Find the direct view selected for an awaited call through redundant grouping. The source-level call result is
    /// value typed; only this suspension boundary asks for its physical reference carrier.
    fn awaited_direct_view(
        &self,
        expression: &ast::Spanned<ast::Expr>,
    ) -> Option<(ast::Span, incan_semantics_core::IncanInputAccess)> {
        if let ast::Expr::Paren(inner) = &expression.node {
            return self.awaited_direct_view(inner);
        }
        let (access, ..) = self.type_info.selected_call_view(expression.span)?;
        Some((expression.span, access))
    }

    /// Read the checker's async-call selection through grouping, without resolving a callable or guessing from its
    /// result type. A synchronous Result containing a future must still propagate before suspension.
    fn checked_async_call(&self, expression: &ast::Spanned<ast::Expr>) -> bool {
        if let ast::Expr::Paren(inner) = &expression.node {
            return self.checked_async_call(inner);
        }
        let key = expression.span;
        self.type_info.calls.body_ir_async_call_targets.contains_key(&key)
            || self.type_info.rust.async_call_realizations.contains(&key)
            || self
                .type_info
                .calls
                .body_ir_call_result_types
                .get(&key)
                .and_then(crate::symbols::ResolvedType::async_callable_output)
                .is_some()
    }

    /// Suspend an already checked await operand into its logical output carrier. The caller chooses whether a
    /// following propagation consumes that output; this boundary evaluates the operand exactly once.
    fn emit_await(
        &mut self,
        awaited: &ast::Spanned<ast::Expr>,
        ty: IncanType,
        span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let hir_span_value = hir_span(span);
        let operand = self.lower_await_operand(awaited, scope, out);
        self.record_runtime_requirement(AbiV0RuntimeRequirement::AsyncRuntime);
        self.settled_types.insert(span, ty.clone());
        let destination = self.new_temp(ty.clone(), scope, hir_span_value);
        out.push(bir::Statement {
            kind: bir::StatementKind::Await {
                destination: Some(bir::Place::from_local(destination)),
                awaited: operand,
            },
            span: hir_span_value,
        });
        self.temp_operand(destination, &ty)
    }

    /// Evaluate an await operand once, then apply only its checker-selected IntoFuture conversion. Await and race
    /// share this boundary so both preserve the same native carrier and ownership decision before suspension.
    fn lower_await_operand(
        &mut self,
        awaited: &ast::Spanned<ast::Expr>,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let operand = self.lower_expr_to_operand(awaited, scope, out);
        let Some(conversion) = self.type_info.rust.await_conversions.get(&awaited.span).cloned() else {
            return operand;
        };
        self.emit_checked_rust_call(
            &conversion,
            vec![bir::ArgumentElement::One(operand)],
            bir::ArgumentBinding::resolved_positional(1),
            awaited.span,
            scope,
            out,
        )
        .unwrap_or_else(|| {
            self.unsupported_operand(
                "await conversion without a native identity".to_owned(),
                scope,
                hir_span(awaited.span),
                out,
            )
        })
    }

    /// Lower `race for value:` into a [`bir::StatementKind::Race`].
    ///
    /// Each arm's awaitable is lowered into the enclosing block *before* any arm body, which is what makes "every
    /// awaitable is evaluated before selection" observable in the statement sequence rather than a claim in prose.
    /// Each arm then gets its own scope and type-refined local. Those locals retain the one canonical identity and
    /// exact token span of the shared header binding, so different arm types do not invent different source objects.
    /// Reads in a winning arm retain enclosing owners for the other selectable paths and their scope-exit drops.
    ///
    /// An arm body containing an unsupported construct keeps its own `Unsupported` node *inside* the represented
    /// race rather than collapsing the whole expression, so a consumer loses only the construct it cannot handle.
    pub(super) fn lower_race_for(
        &mut self,
        race: &ast::RaceForExpr,
        span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let hir_span_value = hir_span(span);

        // Selection observes every awaitable, so all of them are evaluated first, in source order, into the
        // enclosing block. Only the winning arm's body runs, so arm bodies are lowered into their own blocks below.
        let mut awaitables = Vec::with_capacity(race.arms.len());
        for arm in &race.arms {
            awaitables.push(self.lower_await_operand(&arm.awaitable, scope, out));
        }
        self.record_runtime_requirement(AbiV0RuntimeRequirement::AsyncRuntime);

        let range_layouts_before_arms = self.materialized_range_locals.clone();
        let mut range_layouts_after_arms = Vec::with_capacity(race.arms.len());
        let mut arms = Vec::with_capacity(race.arms.len());
        for (arm, awaitable) in race.arms.iter().zip(awaitables) {
            // A race resumes exactly one arm. Each arm therefore begins from the same predecessor provenance;
            // otherwise a source-local range constructed in a prior textual arm could authorize a projection in
            // a later arm that can execute instead.
            self.materialized_range_locals = range_layouts_before_arms.clone();
            let arm_scope = self.new_scope(Some(scope), hir_span_value);
            // The arm binds the *awaited output* type, which only the typechecker computes: `Awaitable[T]` binds
            // `T`, `JoinHandle[T]` binds `Result[T, TaskJoinError]`. The awaitable's own type would be wrong.
            let binding_ty = self
                .type_info
                .race_arm_binding_type(arm.awaitable.span)
                .map(semantic_type_from_resolved)
                .unwrap_or(IncanType::Unknown);
            // Snapshot the whole binding environment before the arm, not just the shared race binding. A block arm
            // lowers ordinary statements, and every `x = ...` in it declares a local that
            // `declare_new_local` installs into `self.bindings`. Restoring only `race.binding`
            // would leave those arm-locals visible to later arms and to code after the race, so a trailing
            // read of a name an arm happened to shadow would silently resolve to the arm's local.
            // `insert_scope_drops` handles the *drop* obligation; it does not touch name resolution, which
            // is what this restores.
            let enclosing_bindings = self.bindings.clone();
            let enclosing_identity_bindings = self.identity_bindings.clone();
            let binding = self.declare_new_local(
                race.binding.node.clone(),
                binding_ty,
                arm_scope,
                hir_span(race.binding.span),
            );

            let mut arm_stmts = Vec::new();
            self.conditional_scopes.push(arm_scope);
            let result = match &arm.body {
                ast::RaceForBody::Expr(expr) => self.lower_expr_to_operand(expr, arm_scope, &mut arm_stmts),
                ast::RaceForBody::Block(stmts) => {
                    self.lower_race_arm_block(stmts, arm.awaitable.span, arm_scope, &mut arm_stmts)
                }
            };
            self.conditional_scopes.pop();
            self.insert_scope_drops(&mut arm_stmts, arm_scope);

            // Every name an arm bound -- its winner binding and any local its block body declared -- is scoped to
            // that arm, exactly like a closure body's. Code after the race, and each later arm, must keep resolving
            // every name to whatever it meant outside.
            self.bindings = enclosing_bindings;
            self.identity_bindings = enclosing_identity_bindings;
            range_layouts_after_arms.push(self.materialized_range_locals.clone());

            arms.push(bir::RaceArm {
                awaitable,
                binding,
                body: bir::Block {
                    scope: arm_scope,
                    stmts: arm_stmts,
                },
                result,
            });
        }
        // Code after the race follows exactly one selected arm. A range layout is usable only if it survives
        // every possible winner; an empty arm set conservatively carries no constructed-layout fact.
        self.materialized_range_locals = intersect_local_states(range_layouts_after_arms);

        let ty = self.resolve_ty(span);
        let destination = self.new_temp(ty.clone(), scope, hir_span_value);
        out.push(bir::Statement {
            kind: bir::StatementKind::Race {
                destination: Some(bir::Place::from_local(destination)),
                arms,
            },
            span: hir_span_value,
        });
        self.temp_operand(destination, &ty)
    }

    /// Lower a race arm's block body, whose value is its trailing expression statement.
    ///
    /// That trailing-expression convention is the source contract the typechecker already applies, so lowering
    /// matches `check_race_arm_block_body` exactly, including its two non-expression cases: an empty block and a
    /// block whose last statement is not an expression both produce `Unit`, the same type the checker assigns them.
    /// Refusing either would make a program the source language accepts unrepresentable, and the established
    /// precedent for a valueless block arm is [`Self::lower_match`]'s own block body.
    pub(super) fn lower_race_arm_block(
        &mut self,
        stmts: &[ast::Spanned<ast::Statement>],
        arm_span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let Some((last, leading)) = stmts.split_last() else {
            return bir::Operand::Constant(bir::Constant::Unit);
        };
        for stmt in leading {
            self.lower_stmt_into(stmt, scope, out);
        }
        match &last.node {
            ast::Statement::Expr(expr) => self.lower_expr_to_operand(expr, scope, out),
            _ => {
                let _ = arm_span;
                self.lower_stmt_into(last, scope, out);
                bir::Operand::Constant(bir::Constant::Unit)
            }
        }
    }

    // ---- Closures and partial callables (#1101 bucket B4) ----
}
