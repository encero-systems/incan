//! Lowering for `assert` forms and their explicit panic facts.

use incan_lang::lang::errors as runtime_errors;
use incan_lang::lang::testing::{self, TestingAssertHelperId};
use incan_semantics_core::{IncanPrimitiveType, SymbolOrigin};

use super::refusals::match_pattern_is_supported;
use super::{
    AbiV0RuntimeRequirement, BodyBuilder, CanonicalSymbolId, HashMap, HirSourceSpan, IncanType,
    SemanticSourceTargetKind, ast, bir, hir_span,
};

/// Name a messageless boolean assertion's condition in its failure, as authored: `assert <expression>`. The text is a
/// constant the failure branch materializes, so a passing assertion does no work for it.
fn condition_text(kind: &ast::AssertKind) -> Option<bir::Constant> {
    let ast::AssertKind::Condition(condition) = kind else {
        return None;
    };
    Some(bir::Constant::Str(format!(
        "assert {}",
        incan_format::expression_text(condition)
    )))
}

impl<'type_info, 'source> BodyBuilder<'type_info, 'source> {
    /// Lower RFC 018 assertions with explicit panic facts. A branch selects whether to compute a condition's or
    /// pattern's message. A successful pattern assertion leaves its payload binding in the enclosing scope.
    pub(super) fn lower_assert(
        &mut self,
        assert_stmt: &ast::AssertStmt,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) {
        let Some(kind) = self.lower_assert_kind(&assert_stmt.kind, scope, span, out) else {
            return;
        };
        match (kind, assert_stmt.message.as_ref()) {
            (bir::AssertionKind::Condition { cond }, Some(message)) => {
                let failure = self.lower_assertion_failure(message, scope, span);
                out.push(bir::Statement {
                    kind: bir::StatementKind::If {
                        cond,
                        then_block: bir::Block {
                            scope,
                            stmts: Vec::new(),
                        },
                        else_block: Some(failure),
                    },
                    span,
                });
            }
            (bir::AssertionKind::Pattern { scrutinee, pattern }, Some(message))
                if !matches!(message.node, ast::Expr::Literal(ast::Literal::String(_))) =>
            {
                let failure = self.lower_assertion_failure(message, scope, span);
                self.lower_pattern_message(scrutinee, *pattern, failure, scope, span, out);
            }
            (kind @ bir::AssertionKind::Raises { .. }, Some(message))
                if !matches!(message.node, ast::Expr::Literal(ast::Literal::String(_))) =>
            {
                let message = self.deferred_assertion_expression(
                    message,
                    IncanType::Primitive(IncanPrimitiveType::Str),
                    scope,
                    out,
                );
                self.push_assertion(kind, Some(message), span, out);
            }
            (kind, Some(message)) => {
                let message = self.lower_expr_to_operand(message, scope, out);
                self.push_assertion(kind, Some(message), span, out);
            }
            (kind, None) => {
                let message = condition_text(&assert_stmt.kind).map(bir::Operand::Constant);
                self.push_assertion(kind, message, span, out);
            }
        }
    }

    /// Emit one assertion and record the panic effect and runtime requirement retained with its body.
    fn push_assertion(
        &mut self,
        kind: bir::AssertionKind,
        message: Option<bir::Operand>,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) {
        self.panic_facts.push(bir::PanicFact {
            span,
            reason: bir::PanicReason::AssertFailure,
        });
        self.record_runtime_requirement(AbiV0RuntimeRequirement::PanicStrategy);
        out.push(bir::Statement {
            kind: bir::StatementKind::Assert {
                kind,
                message,
                may_panic: true,
            },
            span,
        });
    }

    /// Lower the failure path shared by boolean and pattern assertions with computed messages.
    ///
    /// The successful path must neither evaluate the message nor initialize its temporaries. Existing Body-IR blocks
    /// express this deferred execution, so consumers need no source-expression reconstruction or extra vocabulary.
    /// An owner read only by the message remains live on the successful path that skips it.
    fn lower_assertion_failure(
        &mut self,
        message: &ast::Spanned<ast::Expr>,
        scope: bir::ScopeId,
        span: HirSourceSpan,
    ) -> bir::Block {
        let failure_scope = self.new_scope(Some(scope), span);
        let subjects = self.input_subject_locals();
        let continuing_moves = self.input_move_state(&subjects);
        let mut failure = Vec::new();
        self.conditional_scopes.push(failure_scope);
        self.input_if_scopes.push(failure_scope);
        let message = self.lower_expr_to_operand(message, failure_scope, &mut failure);
        self.input_if_scopes.pop();
        self.conditional_scopes.pop();
        self.push_assertion(
            bir::AssertionKind::Condition {
                cond: bir::Operand::Constant(bir::Constant::Bool(false)),
            },
            Some(message),
            span,
            &mut failure,
        );
        self.insert_scope_drops(&mut failure, failure_scope);
        self.restore_input_move_state(&subjects, &continuing_moves);
        bir::Block {
            scope: failure_scope,
            stmts: failure,
        }
    }

    /// Dispatch the checked carrier once. A binding pattern yields its payload into the enclosing local, and the
    /// wildcard arm runs the same terminal failure block as a boolean assertion.
    fn lower_pattern_message(
        &mut self,
        scrutinee: bir::Operand,
        mut pattern: bir::Pattern,
        failure: bir::Block,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) {
        let fields = match &mut pattern {
            bir::Pattern::Enum { fields, .. } | bir::Pattern::Result { fields, .. } => fields.as_mut_slice(),
            _ => &mut [],
        };
        let unit = bir::Operand::Constant(bir::Constant::Unit);
        let (destination, result) = if let [bir::Pattern::Var(binding)] = fields {
            let destination = binding.local;
            let ty = self.locals[destination.index()].ty.clone();
            let success_scope = self.new_scope(Some(scope), span);
            binding.local = self.new_temp(ty, success_scope, span);
            let result = self.temp_operand(binding.local, &self.locals[binding.local.index()].ty);
            (destination, result)
        } else {
            (
                self.new_temp(IncanType::Primitive(IncanPrimitiveType::Unit), scope, span),
                unit.clone(),
            )
        };
        out.push(bir::Statement {
            kind: bir::StatementKind::Assign {
                place: bir::Place::from_local(destination),
                rvalue: bir::Rvalue::Match {
                    scrutinee,
                    arms: vec![
                        bir::MatchArm {
                            pattern,
                            guard_stmts: Vec::new(),
                            guard: None,
                            body_stmts: Vec::new(),
                            result,
                        },
                        bir::MatchArm {
                            pattern: bir::Pattern::Wildcard,
                            guard_stmts: Vec::new(),
                            guard: None,
                            body_stmts: failure.stmts,
                            result: unit,
                        },
                    ],
                },
            },
            span,
        });
    }

    /// Lower the form-specific payload of one assertion, or push an explicit refusal and return `None`.
    ///
    /// Each refusal names the form it hit, so a placeholder left in a lowered body says which assertion spelling
    /// lowering could not represent instead of lumping two unrelated forms under one label. Both refusals are
    /// decided *before* any of the form's operands are lowered — the same "check before partially lowering"
    /// precedent [`Self::lower_match`] and [`Self::lower_binary`] follow — so a refused assertion never leaves
    /// half-lowered reads behind it.
    fn lower_assert_kind(
        &mut self,
        kind: &ast::AssertKind,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) -> Option<bir::AssertionKind> {
        match kind {
            ast::AssertKind::Condition(cond_expr) => {
                let cond = self.lower_expr_to_operand(cond_expr, scope, out);
                Some(bir::AssertionKind::Condition { cond })
            }
            ast::AssertKind::IsPattern { value, pattern } => {
                // The same rule `lower_match` applies to every arm pattern, for the same reason: a byte-string
                // literal is the one shape `bir::Constant` cannot represent. RFC 018's parser only ever produces
                // `Some`/`Ok`/`Err` with a single binding or `_`, plus bare `None`, so this is unreachable from
                // real source and stands as defense in depth for a hand-built AST -- the same standing
                // `unsupported_for_pattern`'s own type-agreement check has.
                if !match_pattern_is_supported(&pattern.node) {
                    self.push_unsupported_stmt(
                        "assert `is` form with a byte-string literal pattern".to_string(),
                        span,
                        out,
                    );
                    return None;
                }

                let scrutinee_ty = self.resolve_ty(value.span);
                let scrutinee_place = self.lower_expr_to_place(value, scope, out);
                // Read the whole scrutinee as `Borrow`, exactly as `lower_match` does and for the same reason: the
                // overall read must not risk an unconditional move while the pattern's own bindings compute more
                // precise facts against places projected out of it.
                let scrutinee = bir::Operand::place(scrutinee_place.clone(), bir::OwnershipFact::Borrow, false);

                // The binding belongs to the enclosing block. Its checked identity remains visible to later
                // statements, including when a match arm supplies the local's value.
                let mut seen: HashMap<String, bir::LocalId> = HashMap::new();
                let mut saved_bindings: Vec<(String, Option<bir::LocalId>)> = Vec::new();
                let pattern = self.lower_match_pattern(
                    pattern,
                    &scrutinee_ty,
                    &scrutinee_place,
                    scope,
                    &mut seen,
                    &mut saved_bindings,
                );
                Some(bir::AssertionKind::Pattern {
                    scrutinee,
                    pattern: Box::new(pattern),
                })
            }
            ast::AssertKind::Raises { call, error_type } => {
                let Some(expected_error) = expected_runtime_error(&error_type.node) else {
                    self.push_unsupported_stmt(
                        format!(
                            "assert `raises` form with an unresolved error type `{}`",
                            error_type.node
                        ),
                        span,
                        out,
                    );
                    return None;
                };
                let call = self.lower_deferred_raises_call(call, scope, out);
                Some(bir::AssertionKind::Raises { call, expected_error })
            }
        }
    }

    /// Retain a checked zero-argument unit function as an item instead of executing it before its unwind boundary.
    /// The checker need not type a callee as a value; project the verified call signature only onto this synthetic
    /// read. Other synchronous calls use a checked deferred frame, so neither the callee nor its arguments run
    /// before the panic boundary.
    fn lower_deferred_raises_call(
        &mut self,
        call: &ast::Spanned<ast::Expr>,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        if let ast::Expr::Call(callee, type_args, args) = &call.node
            && let ast::Expr::Ident(name) = &callee.node
            && type_args.is_empty()
            && args.is_empty()
            && self
                .declared_slots_for_direct_call(name, callee.span, call.span)
                .is_ok_and(|declaration| {
                    !declaration.is_async && declaration.slots.is_some_and(|slots| slots.is_empty())
                })
            && self.resolve_ty(call.span) == IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Unit)
            && self
                .type_info
                .resolved_identity(callee.span)
                .is_some_and(|identity| identity.kind == SemanticSourceTargetKind::Function)
        {
            let key = callee.span;
            let signature = IncanType::Function {
                params: Vec::new(),
                return_type: Box::new(self.resolve_ty(call.span)),
            };
            let previous = self.type_overrides.insert(key, signature);
            let operand = self.lower_expr_to_operand(callee, scope, out);
            match previous {
                Some(previous) => {
                    self.type_overrides.insert(key, previous);
                }
                None => {
                    self.type_overrides.remove(&key);
                }
            }
            return operand;
        }
        self.deferred_assertion_expression(call, self.resolve_ty(call.span), scope, out)
    }

    /// Build a call-scoped frame around the already checked expression. A distinct zero-width source address gives
    /// the synthetic callable its signature without replacing the expression's own checked result. Captures lend
    /// their places, preserving argument evaluation and caller-visible mutation; explicit transfers move once.
    fn deferred_assertion_expression(
        &mut self,
        expression: &ast::Spanned<ast::Expr>,
        result: IncanType,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let mut address = expression.span;
        address.end = address.start;
        let signature = IncanType::Function {
            params: Vec::new(),
            return_type: Box::new(result),
        };
        let previous = self.type_overrides.insert(address, signature);
        let value = self.lower_closure(&[], expression, address, scope, out);
        match previous {
            Some(previous) => {
                self.type_overrides.insert(address, previous);
            }
            None => {
                self.type_overrides.remove(&address);
            }
        }
        if let Some(bir::Statement {
            kind:
                bir::StatementKind::Assign {
                    rvalue:
                        bir::Rvalue::Closure {
                            captured_operands,
                            body,
                            ..
                        },
                    ..
                },
            ..
        }) = out.last_mut()
        {
            body.consumes_environment = true;
            let mut exclusive = std::collections::HashSet::new();
            let mut moved = std::collections::HashSet::new();
            super::shared_reads::walk(&body.stmts, &mut |statement| {
                statement.kind.visit_storage_accesses(|access| {
                    if let bir::StorageAccess::Operand(bir::Operand::Place(read), access) = access
                        && let Some(local) = read.place.local_id()
                    {
                        if access == bir::OperandAccess::Write {
                            exclusive.insert(local);
                        }
                        if access == bir::OperandAccess::Move {
                            moved.insert(local);
                        }
                    }
                });
            });
            for (capture, local) in captured_operands.iter_mut().zip(&body.capture_locals) {
                if let bir::Operand::Place(read) = capture {
                    read.last_use = false;
                    let generator = self.locals.get(local.index()).is_some_and(|local| {
                        matches!(
                            local.ty.collection(),
                            Some((incan_lang::lang::types::collections::CollectionTypeId::Generator, _))
                        )
                    });
                    read.fact = if moved.contains(local) || generator && !exclusive.contains(local) {
                        body.consumes_environment = true;
                        read.last_use = true;
                        bir::OwnershipFact::Move
                    } else if exclusive.contains(local) {
                        bir::OwnershipFact::MutBorrow
                    } else {
                        bir::OwnershipFact::Borrow
                    };
                }
            }
        }
        value
    }

    /// Normalize only the canonical SDK testing helper into the same deferred assertion as the language form.
    /// The common binder preserves named arguments, checked spreads and declaration evaluation order. An omitted
    /// message uses its retained declaration constant; a supplied expression follows ordinary call evaluation.
    pub(super) fn lower_testing_raises_call(
        &mut self,
        callee: &ast::Spanned<ast::Expr>,
        type_args: &[ast::Spanned<ast::Type>],
        args: &[ast::CallArg],
        span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> Option<bir::Operand> {
        let identity = self.type_info.resolved_identity(callee.span)?;
        if !is_testing_raises_helper(identity) {
            return None;
        }
        let [error_type] = type_args else {
            return None;
        };
        let expected_error = expected_runtime_error(&error_type.node)?;
        let parameters = self.declarations.published_parameters(identity)?;
        if parameters.len() != 2 {
            return None;
        }
        let default = self.testing_raises_default_message(identity);
        let slots = parameters
            .iter()
            .map(|parameter| super::args::DeclaredSlot {
                name: Some(parameter.name.clone()),
                accepts_position: true,
                has_default: !matches!(parameter.default, bir::CallableParamDefault::Required),
                is_partial_preset: false,
                kind: parameter.kind,
                ty: parameter.ty.clone(),
                is_mut: parameter.mutable,
                rest_element: None,
            })
            .collect();
        let (arguments, binding) = match self.bind_declared_args_with_order(
            "testing raises helper",
            Some(slots),
            args,
            scope,
            out,
            true,
            Some(span),
        ) {
            Ok(bound) => bound,
            Err(reason) => return Some(self.unsupported_operand(reason, scope, hir_span(span), out)),
        };
        let bound = match binding {
            bir::ArgumentBinding::Resolved { arguments, .. }
            | bir::ArgumentBinding::ResolvedDeclarationOrder { arguments, .. } => arguments,
            _ => {
                return Some(self.unsupported_operand(
                    "testing raises helper without fixed binding".into(),
                    scope,
                    hir_span(span),
                    out,
                ));
            }
        };
        let mut selected = [None, None];
        for (argument, bound) in arguments.into_iter().zip(bound) {
            if let bir::ArgumentElement::One(value) = argument
                && let Some(slot) = selected.get_mut(bound.slot)
            {
                *slot = Some(value);
            }
        }
        let [Some(call), message] = selected else {
            return None;
        };
        let message = match message {
            Some(message) => message,
            None => bir::Operand::Constant(bir::Constant::Str(default?)),
        };
        let span = hir_span(span);
        self.panic_facts.push(bir::PanicFact {
            span,
            reason: bir::PanicReason::AssertFailure,
        });
        self.record_runtime_requirement(AbiV0RuntimeRequirement::PanicStrategy);
        out.push(bir::Statement {
            kind: bir::StatementKind::Assert {
                kind: bir::AssertionKind::Raises { call, expected_error },
                message: Some(message),
                may_panic: true,
            },
            span,
        });
        Some(bir::Operand::Constant(bir::Constant::Unit))
    }

    /// Read the selected helper's message default from its declaration record among the linked Loaves' declarations;
    /// deferred statements and non-string results grant no message.
    fn testing_raises_default_message(&self, identity: &CanonicalSymbolId) -> Option<String> {
        let parameter = self.declarations.published_parameters(identity)?.get(1)?;
        let bir::CallableParamDefault::Source(default) = &parameter.default else {
            return None;
        };
        if !default.stmts.is_empty() {
            return None;
        }
        match &default.result {
            bir::Operand::Constant(bir::Constant::Str(text)) => Some(text.clone()),
            _ => None,
        }
    }
}

/// Require the selected standard declaration's full identity, so aliases work and same-spelled user calls do not.
fn is_testing_raises_helper(identity: &CanonicalSymbolId) -> bool {
    let SymbolOrigin::Package { library, module_path } = &identity.origin else {
        return false;
    };
    if incan_lang::lang::standard_packages::standard_package_namespace_policy(library).is_none() {
        return false;
    }
    let path = std::iter::once("std".to_owned())
        .chain(module_path.iter().cloned())
        .chain(std::iter::once(identity.declaration_name.clone()))
        .collect::<Vec<_>>();
    identity.kind == SemanticSourceTargetKind::Function
        && testing::is_assert_helper_std_path(&path, TestingAssertHelperId::AssertRaises)
}

/// Resolve the type named after `raises` to its builtin-exception identity, or `None` when it is not one.
///
/// Body IR stores the resolved [`incan_lang::errors::ErrorKind`] instead of the source spelling, so a consumer
/// never has to re-resolve a name against the exception registry to know which error an assertion expects. The
/// accepted set is exactly the registry the typechecker validates this position against (its own
/// `check_assert_stmt`), so the two stages cannot disagree about which `raises` spellings are meaningful. A
/// non-simple type spelling, or a name outside the registry, yields `None` and refuses; the typechecker has
/// already reported such a program as an unknown symbol, so this only decides how lowering represents a body it
/// was asked to lower anyway.
fn expected_runtime_error(error_type: &ast::Type) -> Option<incan_lang::errors::ErrorKind> {
    match error_type {
        ast::Type::Simple(name) => runtime_errors::from_str(name),
        _ => None,
    }
}
