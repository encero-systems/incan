//! Block and statement lowering, statement temporaries, returns, unsafe regions, `break` and `yield`.

use super::{
    AbiV0RuntimeRequirement, BodyBuilder, CompilerNodeId, HirSourceSpan, ast, bir, hir_span, unsupported_stmt_label,
};

impl<'type_info, 'source> BodyBuilder<'type_info, 'source> {
    /// Lower a block in source order. A nested block cannot change the handle selected by an enclosing static binding
    /// without a runtime handle fact. Compiler temporaries end at their source statement so a native borrow guard
    /// cannot remain live into the next statement.
    pub(in crate::body_ir) fn lower_block_into(
        &mut self,
        stmts: &[ast::Spanned<ast::Statement>],
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) {
        // ---- Context: storage bindings in the enclosing scope ----
        let nested = self.scopes.iter().any(|info| info.id == scope && info.parent.is_some());
        let enclosing_aliases = self.static_aliases.clone();
        let enclosing_handles = self.static_binding_locals.clone();

        for (index, stmt) in stmts.iter().enumerate() {
            // Documentation has no effect, so it never reaches Body IR or the plans keyed on it.
            if crate::documentation::is_documentation(stmt, &stmts[index + 1..]) {
                continue;
            }
            let first_temporary = self.locals.len();
            self.insert_dependent_storage_drops(out, scope, hir_span(stmt.span), true);
            self.lower_stmt_into(stmt, scope, out);
            self.insert_statement_temporary_drops(out, scope, first_temporary, None, hir_span(stmt.span));
            self.insert_dependent_storage_drops(out, scope, hir_span(stmt.span), false);
            if self.input_paths_checked && !super::conditional_inputs::reaches_join(std::slice::from_ref(stmt)) {
                break;
            }
        }
        // ---- Context: a handle selected by runtime control flow ----
        if nested {
            if enclosing_handles
                .iter()
                .any(|local| self.static_aliases.get(local) != enclosing_aliases.get(local))
            {
                self.push_unsupported_stmt(
                    "control-flow-dependent static binding handle".to_string(),
                    self.scope_span(scope),
                    out,
                );
            }
            self.static_aliases = enclosing_aliases;
        }
    }

    /// End fresh compiler-owned expression storage after its source statement, in reverse construction order.
    /// Named bindings keep their lexical lifetime. Nested blocks handle their own locals, and moved temporaries
    /// carry no drop obligation; recording these ends prevents a second lexical-scope drop for the same storage.
    /// `kept` stays live past this point: a scrutinee's value, which its arms still read.
    pub(in crate::body_ir) fn insert_statement_temporary_drops(
        &mut self,
        out: &mut Vec<bir::Statement>,
        scope: bir::ScopeId,
        first: usize,
        kept: Option<bir::LocalId>,
        span: HirSourceSpan,
    ) {
        let candidates = self.locals[first..]
            .iter()
            .rev()
            .filter(|local| local.scope == scope && local.origin == bir::LocalOrigin::Temporary)
            .filter(|local| !local.ty.abi_v0_facts().ownership.is_trivially_copy())
            .filter(|local| !self.retained_statement_temporaries.contains(&local.id))
            .filter(|local| !self.moved_out.contains(&local.id) && Some(local.id) != kept)
            .map(|local| local.id)
            .collect::<Vec<_>>();
        for local in candidates {
            out.push(bir::Statement {
                kind: bir::StatementKind::Drop { local },
                span,
            });
            self.moved_out.insert(local);
        }
    }

    /// Lower one statement into `out` under the binding and storage facts of its source scope.
    ///
    /// Source unsafe regions retain their acknowledgment boundary rather than being silently flattened; see
    /// [`Self::lower_unsafe_region`]. Everything the catch-all still reaches is vocab/surface residue
    /// (`Surface`, `VocabBlock`, `VocabExpressionItem`), whose disposition belongs to the Body IR input-contract
    /// work rather than to any single construct: those nodes reach this module only when a caller skips the
    /// desugar pass the legacy pipeline runs first (#1166). No statement kind lowers under the bare `"statement"`
    /// label any more (#1162).
    pub(in crate::body_ir) fn lower_stmt_into(
        &mut self,
        stmt: &ast::Spanned<ast::Statement>,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) {
        let span = hir_span(stmt.span);
        match &stmt.node {
            ast::Statement::Assignment(assignment) => self.lower_assignment(assignment, scope, span, out),
            ast::Statement::FieldAssignment(field_assignment) => {
                self.lower_field_assignment(field_assignment, scope, span, out)
            }
            ast::Statement::IndexAssignment(index_assignment) => {
                // The raw AST span keys a resolved `__setitem__` hook, as for compound assignment below.
                self.lower_index_assignment(index_assignment, scope, stmt.span, out)
            }
            ast::Statement::CompoundAssignment(compound_assignment) => {
                // Passed the raw AST span, not `span`: the typechecker keys a resolved operator hook by source
                // span, and only the untranslated span can look one up.
                self.lower_compound_assignment(compound_assignment, scope, stmt.span, out)
            }
            ast::Statement::TupleUnpack(tuple_unpack) => self.lower_tuple_unpack(tuple_unpack, scope, span, out),
            ast::Statement::TupleAssign(tuple_assign) => self.lower_tuple_assign(tuple_assign, scope, span, out),
            ast::Statement::ChainedAssignment(chained_assignment) => {
                self.lower_chained_assignment(chained_assignment, scope, span, out)
            }
            ast::Statement::Return(Some(returned)) if self.returned_view.is_some() => {
                let view = self.returned_view.as_ref().map(|source| source.view.clone());
                let lowered = match view {
                    Some(view) if !view.component.is_empty() && view.carried.is_none() => {
                        self.lower_aggregate_return(returned, scope, span, out);
                        Ok(())
                    }
                    Some(view) => match view.carried {
                        Some(payload) => self.lower_carried_return(returned, payload, scope, span, out),
                        None => self.lower_view_return(returned, scope, span, out),
                    },
                    None => Ok(()),
                };
                if let Err(reason) = lowered {
                    self.push_unsupported_stmt(reason, span, out);
                }
            }
            ast::Statement::Return(value) => {
                let value = value
                    .as_ref()
                    .map(|returned| self.lower_return_operand(returned, scope, out));
                out.push(bir::Statement {
                    kind: bir::StatementKind::Return { value },
                    span,
                });
            }
            ast::Statement::If(if_stmt) if if_stmt.with_context => {
                self.lower_restriction_suite(if_stmt, scope, span, out)
            }
            ast::Statement::If(if_stmt) => self.lower_if(if_stmt, scope, span, out),
            ast::Statement::Loop(loop_stmt) => {
                self.lower_input_loop(false, |builder| builder.lower_loop_stmt(loop_stmt, scope, span, out))
            }
            ast::Statement::While(while_stmt) => {
                // A literal `true` condition never fails, so only a `break` leaves the loop.
                let endless = matches!(&while_stmt.condition,
                    ast::Condition::Expr(condition) if matches!(condition.node, ast::Expr::Literal(ast::Literal::Bool(true))));
                self.lower_input_loop(!endless, |builder| builder.lower_while(while_stmt, scope, span, out))
            }
            ast::Statement::For(for_stmt) => {
                self.lower_input_loop(true, |builder| builder.lower_for(for_stmt, scope, span, out))
            }
            ast::Statement::Unsafe(region) => self.lower_unsafe_region(region, scope, span, out),
            ast::Statement::Expr(expr) => {
                // `yield value` parses as an ordinary expression statement wrapping `ast::Expr::Yield(Some(_))`
                // (there is no separate `ast::Statement::Yield` AST node). A bare `yield` falls through to ordinary
                // expression lowering; only a statement with a value reaches the suspension operation here.
                if let ast::Expr::Yield(Some(value)) = &expr.node {
                    self.lower_yield(value, scope, span, out);
                } else {
                    let value = self.lower_expr_to_operand(expr, scope, out);
                    // A discarded view call, or a carried view `?` took out, already ran for its effects; its
                    // substituted place is not read.
                    if self.type_info.selected_call_view(expr.span).is_none() && !self.carried_view_try(expr) {
                        out.push(bir::Statement {
                            kind: bir::StatementKind::Expr { value },
                            span,
                        });
                    }
                }
            }
            ast::Statement::Assert(assert_stmt) => self.lower_assert(assert_stmt, scope, span, out),
            ast::Statement::Pass => {}
            ast::Statement::Break(value) => self.lower_break(value.as_ref(), scope, span, out),
            ast::Statement::Continue => {
                if let Some(actions) = self.loop_continue_actions.last() {
                    out.extend(actions.iter().cloned());
                }
                out.push(bir::Statement {
                    kind: bir::StatementKind::Continue,
                    span,
                });
            }
            other => self.push_unsupported_stmt(unsupported_stmt_label(other), span, out),
        }
    }

    /// Give the native restriction guard ordinary block ownership, including every terminating edge.
    fn lower_restriction_suite(
        &mut self,
        suite: &ast::IfStmt,
        parent: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) {
        use incan_lang::lang::stdlib::RESTRICTION_GUARD_TYPE;
        use incan_semantics_core::IncanType;

        let scope = self.new_scope(Some(parent), span);
        let mut stmts = Vec::new();
        let ast::Condition::Expr(context) = &suite.condition else {
            self.push_unsupported_stmt("invalid context manager".into(), span, out);
            return;
        };
        let ast::Expr::MethodCall(_, _, _, args) = &context.node else {
            self.push_unsupported_stmt("invalid context manager".into(), span, out);
            return;
        };
        let Some(arguments) = self.lower_restriction_arguments(args, context.span, scope, &mut stmts) else {
            self.push_unsupported_stmt("context manager has no checked restriction".into(), span, out);
            return;
        };

        let bindings = self.bindings.clone();
        self.push_call_temp(
            bir::Callee::Helper(bir::HelperOp::BuildRestriction),
            arguments,
            IncanType::RustInteropPath(RESTRICTION_GUARD_TYPE.into()),
            scope,
            span,
            true,
            &mut stmts,
        );
        self.lower_block_into(&suite.then_body, scope, &mut stmts);
        self.insert_scope_drops(&mut stmts, scope);
        self.bindings = bindings;
        out.push(bir::Statement {
            kind: bir::StatementKind::If {
                cond: bir::Operand::Constant(bir::Constant::Bool(true)),
                then_block: bir::Block { scope, stmts },
                else_block: None,
            },
            span,
        });
    }

    /// Lower a return value with the declared return destination and retain its owned boundary.
    pub(in crate::body_ir) fn lower_return_operand(
        &mut self,
        returned: &ast::Spanned<ast::Expr>,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let destination = self.owner_return_type.clone();
        self.settle_open_result_value(returned, &destination);
        let operand = self.lower_boundary_value(returned, Some(&destination), scope, out);
        self.owned_parameter_operand(returned, operand)
    }

    /// Retain a source acknowledgment and its operations without introducing an Incan binding or drop scope.
    pub(super) fn lower_unsafe_region(
        &mut self,
        region: &ast::UnsafeStmt,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) {
        let mut operations = Vec::new();
        for statement in &region.body {
            self.lower_stmt_into(statement, scope, &mut operations);
        }
        out.push(bir::Statement {
            kind: bir::StatementKind::UnsafeRegion {
                acknowledgment: bir::UnsafeAcknowledgment {
                    receipt: CompilerNodeId::statement_at(self.module_identity, span),
                    span,
                    scope,
                },
                body: bir::Block {
                    scope,
                    stmts: operations,
                },
            },
            span,
        });
    }

    /// Lower a `break` / `break value` statement. A value routes into the innermost enclosing loop's result place
    /// when that loop is a value-producing `loop:` expression (see [`Self::lower_loop_expr`]) -- otherwise it stays
    /// on the `Break` statement itself, matching [`bir::StatementKind::Break`]'s documented default. The innermost
    /// context comes from [`Self::loop_break_targets`], which every loop-lowering path pushes/pops around its own
    /// body so a `break` always targets the loop it is lexically inside, never an outer one.
    pub(in crate::body_ir) fn lower_break(
        &mut self,
        value: Option<&ast::Spanned<ast::Expr>>,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) {
        let target = self.loop_break_targets.last().copied().flatten();
        let destination = target.map(|local| self.locals[local.index()].ty.clone());
        let operand = value.map(|expr| self.lower_boundary_value(expr, destination.as_ref(), scope, out));
        self.retain_input_break();
        match (operand, target) {
            (Some(operand), Some(result_local)) => {
                out.push(bir::Statement {
                    kind: bir::StatementKind::Assign {
                        place: bir::Place::from_local(result_local),
                        rvalue: bir::Rvalue::Use(operand),
                    },
                    span,
                });
                out.push(bir::Statement {
                    kind: bir::StatementKind::Break { value: None },
                    span,
                });
            }
            (operand, _) => {
                out.push(bir::Statement {
                    kind: bir::StatementKind::Break { value: operand },
                    span,
                });
            }
        }
    }

    /// Lower a statement-position `yield value` (`ast::Expr::Yield(Some(value))` reached through
    /// [`Self::lower_stmt_into`]'s `ast::Statement::Expr` arm) into a [`bir::StatementKind::Yield`].
    ///
    /// The checked destination boundary retains numeric widening before the generator consumes the value; ownership
    /// facts and last-use tracking still apply to its source operand exactly as for another value read.
    ///
    /// Records the runtime dependencies the existing Rust-emission backend's own `yield` lowering actually needs
    /// (`__incan_yield.yield_value(..)` on a `GeneratorYield` handle backed by `std::thread::spawn` and
    /// `std::sync::mpsc::sync_channel` -- see `loaves/stdlib/primitives/rust/src/iter.rs`'s
    /// `Generator`/`SpawnedGenerator`):
    /// a named runtime helper (mirroring how [`Self::lower_fstring`] records `"fstring"` without a new
    /// [`bir::HelperOp`] variant, since `Yield` is its own statement kind, not a [`bir::Callee::Helper`] call),
    /// [`AbiV0RuntimeRequirement::HostedStd`] (the spawned-thread/channel machinery is not freestanding-compatible),
    /// and [`AbiV0RuntimeRequirement::Allocator`] (the channel and boxed iterator both allocate).
    pub(in crate::body_ir) fn lower_yield(
        &mut self,
        value: &ast::Spanned<ast::Expr>,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) {
        let operand = self.lower_boundary_value(value, None, scope, out);
        out.push(bir::Statement {
            kind: bir::StatementKind::Yield { value: operand },
            span,
        });
        self.record_runtime_requirement(AbiV0RuntimeRequirement::RuntimeHelper("generator".to_string()));
        self.record_runtime_requirement(AbiV0RuntimeRequirement::HostedStd);
        self.record_runtime_requirement(AbiV0RuntimeRequirement::Allocator);
    }
}
