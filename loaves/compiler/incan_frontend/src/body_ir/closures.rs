//! Lowering for closures and partial applications, including how each computes and represents its captures.

use super::free_vars::free_vars_in_closure_body;
use super::{BodyBuilder, CanonicalSymbolId, IncanType, SemanticSourceTargetKind, ast, bir, hir_span, parameter_types};
use incan_lang::lang::builtins::BuiltinFnId;
use incan_semantics_core::IncanInputAccess;

/// Follow straight-line whole-local moves to a checked canonical zip producer, refusing intervening control flow.
fn canonical_zip_local(mut local: bir::LocalId, mut statements: &[bir::Statement]) -> bool {
    loop {
        let mut predecessor = None;
        for (index, statement) in statements.iter().enumerate().rev() {
            match &statement.kind {
                bir::StatementKind::Call {
                    destination: Some(destination),
                    callee: bir::Callee::Function(bir::CallableTarget::Named(target)),
                    ..
                } if destination == &bir::Place::from_local(local) => return target.builtin == Some(BuiltinFnId::Zip),
                bir::StatementKind::Call {
                    destination: Some(destination),
                    ..
                } if destination.local_id() == Some(local) => return false,
                bir::StatementKind::Assign { place, rvalue } if place == &bir::Place::from_local(local) => {
                    if let bir::Rvalue::Use(bir::Operand::Place(read)) = rvalue
                        && read.place.projection.is_empty()
                        && let Some(source) = read.place.local_id()
                    {
                        predecessor = Some((source, index));
                    }
                    break;
                }
                bir::StatementKind::Assign { place, .. } if place.local_id() == Some(local) => return false,
                bir::StatementKind::If { .. }
                | bir::StatementKind::Loop { .. }
                | bir::StatementKind::UnsafeRegion { .. }
                | bir::StatementKind::Race { .. } => return false,
                _ => {}
            }
        }
        let Some((source, index)) = predecessor else {
            return false;
        };
        local = source;
        statements = &statements[..index];
    }
}

/// Retain consuming authority only when a captured canonical zip moves into a deferred generator source.
///
/// That source is the closure's only read of the capture, so the read takes the zip, as the closure's one run may.
/// Liveness never transfers a capture, which outlives each run of a closure that does not consume it.
///
/// The closure then holds its own copy of the zip, as a loop over a shared zip walks its own copy: a checked shared
/// capture becomes a copy, which liveness makes a move when nothing reads the zip afterward.
fn consumes_zip_environment(
    captures: &mut [bir::Operand],
    capture_locals: &[bir::LocalId],
    body: &mut [bir::Statement],
    result: &bir::Operand,
    prefix: &[bir::Statement],
) -> bool {
    let Some((position, local)) = body.iter().enumerate().find_map(|(position, statement)| {
        zip_generator_capture(&statement.kind, captures, capture_locals, prefix).map(|local| (position, local))
    }) else {
        return false;
    };
    if local_reads(body, local) + usize::from(reads_local(result, local)) != 1 {
        return false;
    }
    if let Some(index) = capture_locals.iter().position(|capture| *capture == local)
        && let Some(bir::Operand::Place(outer)) = captures.get_mut(index)
        && outer.fact == bir::OwnershipFact::Borrow
    {
        outer.fact = bir::OwnershipFact::Clone;
        outer.last_use = false;
    }
    if let bir::StatementKind::Assign {
        rvalue: bir::Rvalue::Generator {
            source: bir::Operand::Place(source),
            ..
        },
        ..
    } = &mut body[position].kind
    {
        source.fact = bir::OwnershipFact::Move;
        source.last_use = true;
    }
    true
}

/// The capture a generator takes whole as its source, when the closure captured a checked canonical zip there.
fn zip_generator_capture(
    kind: &bir::StatementKind,
    captures: &[bir::Operand],
    capture_locals: &[bir::LocalId],
    prefix: &[bir::Statement],
) -> Option<bir::LocalId> {
    let bir::StatementKind::Assign {
        rvalue: bir::Rvalue::Generator {
            source: bir::Operand::Place(source),
            ..
        },
        ..
    } = kind
    else {
        return None;
    };
    if !matches!(source.fact, bir::OwnershipFact::Move | bir::OwnershipFact::Clone)
        || !source.place.projection.is_empty()
    {
        return None;
    }
    let local = source.place.local_id()?;
    let index = capture_locals.iter().position(|capture| *capture == local)?;
    let Some(bir::Operand::Place(outer)) = captures.get(index) else {
        return None;
    };
    let zip = outer.place.projection.is_empty()
        && outer
            .place
            .local_id()
            .is_some_and(|outer| canonical_zip_local(outer, prefix));
    zip.then_some(local)
}

/// Count the operands that read `local` in a frame's statements, nested blocks and deferred bodies included.
fn local_reads(statements: &mut [bir::Statement], local: bir::LocalId) -> usize {
    statements
        .iter_mut()
        .map(|statement| statement_reads(&mut statement.kind, local))
        .sum()
}

/// Count one statement's reads of `local`: its own operands, then those of the blocks and bodies it holds.
fn statement_reads(kind: &mut bir::StatementKind, local: bir::LocalId) -> usize {
    let own = {
        let mut operands = Vec::new();
        super::liveness::own_operands(kind, &mut operands);
        operands.iter().filter(|operand| reads_local(operand, local)).count()
    };
    let nested = match kind {
        bir::StatementKind::If {
            then_block, else_block, ..
        } => {
            local_reads(&mut then_block.stmts, local)
                + else_block
                    .as_mut()
                    .map_or(0, |block| local_reads(&mut block.stmts, local))
        }
        bir::StatementKind::Loop { body } | bir::StatementKind::UnsafeRegion { body, .. } => {
            local_reads(&mut body.stmts, local)
        }
        bir::StatementKind::Race { arms, .. } => arms
            .iter_mut()
            .map(|arm| local_reads(&mut arm.body.stmts, local) + usize::from(reads_local(&arm.result, local)))
            .sum(),
        bir::StatementKind::Assign { rvalue, .. } => match rvalue {
            bir::Rvalue::Match { arms, .. } => arms
                .iter_mut()
                .map(|arm| {
                    local_reads(&mut arm.guard_stmts, local)
                        + local_reads(&mut arm.body_stmts, local)
                        + usize::from(arm.guard.as_ref().is_some_and(|guard| reads_local(guard, local)))
                        + usize::from(reads_local(&arm.result, local))
                })
                .sum(),
            bir::Rvalue::Closure { body, .. } => {
                local_reads(&mut body.stmts, local) + usize::from(reads_local(&body.result, local))
            }
            bir::Rvalue::Generator { body, .. } => local_reads(&mut body.stmts, local),
            _ => 0,
        },
        _ => 0,
    };
    own + nested
}

/// Whether an operand reads a place rooted at `local`.
fn reads_local(operand: &bir::Operand, local: bir::LocalId) -> bool {
    matches!(operand, bir::Operand::Place(read) if read.place.local_id() == Some(local))
}

impl<'type_info, 'source> BodyBuilder<'type_info, 'source> {
    /// Mark only a resolver-proven named function read, preserving its checked target rather than identifying it by
    /// the shape of an arbitrary source closure. The forwarding body remains available to older Body IR consumers.
    pub(super) fn retain_function_item(&self, statements: &mut [bir::Statement]) {
        let Some(bir::Statement {
            kind:
                bir::StatementKind::Assign {
                    rvalue: bir::Rvalue::Closure { body, .. },
                    ..
                },
            ..
        }) = statements.last_mut()
        else {
            return;
        };
        if let [
            bir::Statement {
                kind:
                    bir::StatementKind::Call {
                        callee: bir::Callee::Function(bir::CallableTarget::Named(_target)),
                        ..
                    },
                ..
            },
        ] = body.stmts.as_slice()
        {
            body.function_item = true;
        }
    }

    /// Lower a closure literal `(params) => expr` into a [`bir::Rvalue::Closure`].
    ///
    /// Body IR must represent captures explicitly rather than deferring to a consuming backend's own closure syntax
    /// to auto-capture (see this module's docs and #1101's B4 pre-intake), so this: (1) statically determines every
    /// free variable the closure body reads via [`free_vars_in_closure_body`]; (2) reads each one exactly once at this
    /// creation site, using authenticated construction ownership in an explicit body and ordinary place ownership
    /// otherwise, recording the result as this closure's `captured_operands`; (3) declares a fresh
    /// [`bir::LocalOrigin::Captured`] local per capture plus one [`bir::LocalOrigin::Parameter`] local per declared
    /// parameter, shadowing (and restoring afterward) any outer binding of the same name, so the closure body's own
    /// reads resolve to its own bound copy rather than silently reading through to the enclosing scope; then (4)
    /// lowers the body expression under those bindings. The restore step is what makes this different from every
    /// other nested block this file lowers -- ordinary nested blocks (`if`/`loop` bodies) let a shadowing binding
    /// leak forward in `self.bindings` with no restore, which is harmless for straight-line control flow but would
    /// be wrong here: code lexically after the closure literal must keep resolving the shadowed name to the
    /// *enclosing* variable, not to the closure's own captured copy.
    pub(super) fn lower_closure(
        &mut self,
        params: &[ast::Spanned<ast::Param>],
        body_expr: &ast::Spanned<ast::Expr>,
        expr_span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let hir_span_value = hir_span(expr_span);
        let closure_scope = self.new_scope(Some(scope), hir_span_value);

        // ---- Capture every free variable exactly once, at this closure-creation site ----
        let free_names = free_vars_in_closure_body(params, body_expr, Some(self.type_info));
        let mut captured_operands = Vec::with_capacity(free_names.len());
        let mut capture_locals = Vec::with_capacity(free_names.len());
        let mut saved_bindings: Vec<(String, Option<bir::LocalId>)> = Vec::new();
        let mut captured_aliases = Vec::new();
        let enclosing_identity_bindings = self.identity_bindings.clone();
        let construction_moves = self
            .input_body
            .as_ref()
            .ok()
            .and_then(|proof| proof.as_ref())
            .into_iter()
            .flat_map(|proof| proof.closure_capture_moves(hir_span_value))
            .collect::<std::collections::BTreeSet<_>>();
        let transfers = self
            .type_info
            .closure_transfers(expr_span)
            .chain(
                self.static_storage
                    .as_ref()
                    .into_iter()
                    .flat_map(|storage| storage.capture_transfers(hir_span_value)),
            )
            .collect::<std::collections::BTreeSet<_>>();
        let mut consumes_environment = false;
        for name in &free_names {
            // A free name that does not resolve to a tracked outer local (for example module storage) is not
            // captured. The closure body resolves that source reference independently from its canonical identity,
            // yielding a global place for a `const`/`static` or an explicit unsupported operand for an identity
            // Body IR cannot represent.
            // A captured local alias has no storage of its own. The closure evaluates its checked field directly.
            let Some((outer_place, outer_ty, mut fact, mut last_use, identity, previous)) =
                self.closure_capture(name, expr_span, &construction_moves)
            else {
                continue;
            };
            let takes_capture = identity.as_ref().is_some_and(|identity| transfers.contains(identity));
            if takes_capture && let Some(local) = outer_place.local_id() {
                self.moved_out.insert(local);
                consumes_environment = true;
                fact = bir::OwnershipFact::Move;
                last_use = true;
            }
            captured_operands.push(bir::Operand::place(outer_place, fact, last_use));

            let capture_local = self.declare_new_local(name.clone(), outer_ty, closure_scope, hir_span_value);
            self.locals[capture_local.index()].origin = bir::LocalOrigin::Captured;
            if takes_capture {
                self.owned_parameters.insert(capture_local);
            }
            if let Some(identity) = identity {
                self.locals[capture_local.index()].identity = Some(Box::new(identity.clone()));
                // The deferred frame reads this capture slot, not the enclosing alias's base and projection.
                if let Some(alias) = self.input_aliases.remove_entry(&identity) {
                    captured_aliases.push(alias);
                }
                self.identity_bindings.insert(identity, capture_local);
            }
            capture_locals.push(capture_local);
            saved_bindings.push((name.clone(), previous));
        }

        // ---- Bind the closure's own parameters, shadowing any outer binding of the same name ----
        let inputs = self.closure_inputs(params, expr_span);
        let checked_owner = self
            .type_info
            .declarations
            .nested_declaration_identities
            .get(&expr_span);
        let mut closure_inputs = Vec::with_capacity(params.len());
        for (param, (ty, access)) in params.iter().zip(inputs) {
            let previous = self.bindings.get(&param.node.name).copied();
            let local = self.declare_new_local(param.node.name.clone(), ty, closure_scope, hir_span(param.span));
            self.locals[local.index()].origin = bir::LocalOrigin::Parameter;
            if checked_owner.is_some()
                && let Some(identity) = self.type_info.resolved_write_identity(param.span, &param.node.name)
            {
                self.locals[local.index()].identity = Some(Box::new(identity.clone()));
                self.identity_bindings.insert(identity.clone(), local);
            }
            closure_inputs.push((local, access));
            saved_bindings.push((param.node.name.clone(), previous));
        }

        let closure_params = self.lower_closure_callable_params(params, closure_inputs, closure_scope);

        // ---- Lower the body under the closure's own bindings, then restore the enclosing scope's ----
        let (mut body_stmts, result) =
            self.lower_deferred_closure_expression(body_expr, expr_span, checked_owner, closure_scope);
        self.restore_local_bindings(saved_bindings);
        self.identity_bindings = enclosing_identity_bindings;
        self.input_aliases.extend(captured_aliases);

        let takes_zip =
            consumes_zip_environment(&mut captured_operands, &capture_locals, &mut body_stmts, &result, out);
        let closure_body = bir::ClosureBody {
            native_storage: self.type_info.rust.closure_storage.get(&expr_span).cloned(),
            original_callable: None,
            function_item: false,
            consumes_environment: consumes_environment || takes_zip,
            capture_locals,
            stmts: body_stmts,
            result,
        };
        let ty = self.retain_closure_result_channels(expr_span, &closure_body.result);
        self.push_assign_temp(
            bir::Rvalue::Closure {
                params: closure_params,
                captured_operands,
                body: Box::new(closure_body),
            },
            ty,
            scope,
            hir_span_value,
            out,
        )
    }

    /// Lower the deferred expression under its own checked input proof and keep outer range facts intact.
    /// Captured aliases are suspended by the caller so every read resolves to this invocation's capture slot.
    fn lower_deferred_closure_expression(
        &mut self,
        body_expr: &ast::Spanned<ast::Expr>,
        expr_span: ast::Span,
        checked_owner: Option<&CanonicalSymbolId>,
        closure_scope: bir::ScopeId,
    ) -> (Vec<bir::Statement>, bir::Operand) {
        let hir_span_value = hir_span(expr_span);
        // The closure body is deferred. Its assignments must not update the enclosing body's proof that a local
        // currently has the source-local range aggregate layout; its captured/writeable locals are a distinct
        // invocation frame.
        let saved_materialized_range_locals = self.materialized_range_locals.clone();
        // An `Ok(...)` or `Err(...)` the body returns is built with the result type the checker settled for the
        // closure, which fixes the side the constructor leaves open.
        if let IncanType::Function { return_type, .. } = self.resolve_ty(expr_span) {
            self.settle_open_result_value(body_expr, &return_type);
        }
        let mut body_stmts = Vec::new();
        // The deferred frame reads its capture locals. It cannot access the enclosing body's alias map directly.
        let checked_body = checked_owner.map_or(Ok(None), |owner| self.type_info.checked_input_body(owner));
        if let Ok(Some(proof)) = &checked_body {
            self.nested_input_requirements
                .get_or_insert_with(Vec::new)
                .extend(proof.result_requirements().map(|(span, ty)| {
                    (
                        span,
                        parameter_types::checked_parameter_type(ty, self.type_info, &self.type_parameters),
                    )
                }));
        }
        let static_storage = checked_owner.and_then(|owner| self.type_info.checked_static_storage(owner));
        let saved_static_storage = std::mem::replace(&mut self.static_storage, static_storage);
        let saved_input_body = std::mem::replace(&mut self.input_body, checked_body);
        let result = match self.input_body {
            Err(reason) => self.unsupported_operand(reason.into(), closure_scope, hir_span_value, &mut body_stmts),
            Ok(_) => self.lower_expr_to_operand(body_expr, closure_scope, &mut body_stmts),
        };
        self.input_body = saved_input_body;
        self.static_storage = saved_static_storage;
        self.materialized_range_locals = saved_materialized_range_locals;
        (body_stmts, result)
    }

    /// Resolve one free name to the enclosing place and checked ownership fact the closure captures.
    fn closure_capture(
        &mut self,
        name: &str,
        span: ast::Span,
        construction_moves: &std::collections::BTreeSet<&CanonicalSymbolId>,
    ) -> Option<(
        bir::Place,
        IncanType,
        bir::OwnershipFact,
        bool,
        Option<CanonicalSymbolId>,
        Option<bir::LocalId>,
    )> {
        if let Some((identity, place, ty, fact)) = self.closure_alias_capture(name, span) {
            return Some((place, ty, fact, false, Some(identity), None));
        }
        let outer_local = self.bindings.get(name).copied()?;
        let ty = self.locals[outer_local.index()].ty.clone();
        let place = bir::Place::from_local(outer_local);
        let identity = self.locals[outer_local.index()].identity.as_deref().cloned();
        let checked_loan = identity.as_ref().is_some_and(|identity| {
            self.input_body
                .as_ref()
                .ok()
                .and_then(|proof| proof.as_ref())
                .is_some_and(|proof| proof.closure_capture_access(hir_span(span), identity).is_some())
        });
        let checked_move = identity
            .as_ref()
            .is_some_and(|identity| construction_moves.contains(identity));
        let (fact, last_use) = if checked_move {
            self.moved_out.insert(outer_local);
            (bir::OwnershipFact::Move, true)
        } else if checked_loan {
            // The checked capture borrows the binding even on its final read, so its lexical drop remains due.
            (bir::OwnershipFact::Borrow, false)
        } else {
            self.ownership_fact_for_place(&place, &ty)
        };
        // RFC 164: a closure reading an exclusive borrow local holds a shared reborrow of what it borrows (`&*x`)
        // until its last call, as the explicit spelling's exclusive input did.
        if let IncanType::RefMut(referent) = &ty
            && fact != bir::OwnershipFact::Move
        {
            let mut reborrowed = place;
            reborrowed.projection.push(bir::PlaceElem::Deref);
            let shared = IncanType::Ref(referent.clone());
            return Some((
                reborrowed,
                shared,
                bir::OwnershipFact::Borrow,
                false,
                identity,
                Some(outer_local),
            ));
        }
        Some((place, ty, fact, last_use, identity, Some(outer_local)))
    }

    /// Capture the place selected by a checked alias, preserving a writable reborrow in the deferred frame.
    fn closure_alias_capture(
        &self,
        name: &str,
        span: ast::Span,
    ) -> Option<(CanonicalSymbolId, bir::Place, IncanType, bir::OwnershipFact)> {
        let proof = self.input_body.as_ref().ok()?.as_ref()?;
        let identity = proof
            .closure_captures(hir_span(span))?
            .iter()
            .find(|identity| identity.declaration_name == name)?;
        let alias = self.input_alias(identity)?;
        let referent = self.checked_type(proof.local_value_type(identity)?);
        // A declared `Borrowed[T]` or `BorrowedMut[T]` local is its reference slot (RFC 164), so the closure reads it
        // as that reference, as the enclosing body does.
        let declared_reference = self.alias_is_reference_slot(alias);
        let (ty, fact) = if proof.closure_capture_access(hir_span(span), identity) == Some(IncanInputAccess::Exclusive)
        {
            (IncanType::RefMut(Box::new(referent)), bir::OwnershipFact::MutBorrow)
        } else if declared_reference {
            (IncanType::Ref(Box::new(referent)), bir::OwnershipFact::Borrow)
        } else if referent.abi_v0_facts().ownership.is_trivially_copy() {
            (referent, bir::OwnershipFact::Copy)
        } else {
            (referent, bir::OwnershipFact::Borrow)
        };
        Some((identity.clone(), self.alias_referent_place(alias), ty, fact))
    }

    /// Retain the checked closure parameter surface after its invocation-frame locals have been declared.
    ///
    /// Defaults lower in the closure scope. Native ownership is selected from the checker's parameter type rather
    /// than inferred from a later backend representation, and owned native inputs enter the closure's drop ledger.
    fn lower_closure_callable_params(
        &mut self,
        params: &[ast::Spanned<ast::Param>],
        inputs: Vec<(bir::LocalId, IncanInputAccess)>,
        scope: bir::ScopeId,
    ) -> Vec<bir::CallableParam> {
        let mut parameters = Vec::with_capacity(params.len());
        for (param, (local, input_access)) in params.iter().zip(inputs) {
            let ty = self.locals[local.index()].ty.clone();
            parameters.push(bir::CallableParam {
                local,
                kind: parameter_types::source_parameter_kind(param.node.kind),
                name: param.node.name.clone(),
                ty,
                span: hir_span(param.span),
                default: self.lower_callable_default(param.node.default.as_ref(), scope),
                mutable: param.node.is_mut,
                input_access,
                native_vector: false,
                native_owned: self
                    .type_info
                    .expr_type(param.span)
                    .is_some_and(|ty| parameter_types::native_collection_parameter(ty, self.type_info)),
            });
        }
        self.owned_parameters.extend(
            parameters
                .iter()
                .filter(|parameter| parameter.native_owned)
                .map(|parameter| parameter.local),
        );
        parameters
    }

    /// Project the checked callable's inputs onto its deferred frame. A shared input is already a reference in the
    /// checked closure body. The frame stores that reference directly, while the function type retains `Shared` as
    /// its caller contract. This also keeps the reference representation portable without an owning body profile.
    fn closure_inputs(
        &self,
        params: &[ast::Spanned<ast::Param>],
        expr_span: ast::Span,
    ) -> Vec<(IncanType, IncanInputAccess)> {
        match self.resolve_ty(expr_span) {
            IncanType::Function { params: checked, .. } if checked.len() == params.len() => checked
                .into_iter()
                .map(|parameter| match parameter.input_access {
                    IncanInputAccess::Shared => (IncanType::Ref(Box::new(parameter.ty)), IncanInputAccess::Inferred),
                    access => (parameter.ty, access),
                })
                .collect(),
            _ => vec![(IncanType::Unknown, IncanInputAccess::Inferred); params.len()],
        }
    }

    /// Lower a local partial using the checker's target identity and full parameter surface.
    ///
    /// A retained same-module constructor uses its checked field layout; functions and methods keep their existing
    /// forwarding frames. Checked newtype ingress remains refused until its deferred validation operations are
    /// retained.
    ///
    /// A method receiver and each preset are evaluated once before any deferred-frame binding is introduced.
    /// Forwarding borrows the captured receiver, retains named overrideable presets, and preserves source defaults
    /// only when their declaration-owned computations are available.
    /// Independently checked module/function identities select the existing capture-free module forwarding path,
    /// without treating a namespace as a value receiver.
    pub(super) fn lower_partial(
        &mut self,
        partial: &ast::PartialExpr,
        expr_span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let module_function = match &partial.target.node {
            ast::Expr::Field(receiver, _) => {
                self.is_module_namespace_span(receiver.span)
                    && self
                        .type_info
                        .resolved_identity(partial.target.span)
                        .is_some_and(|identity| identity.kind == SemanticSourceTargetKind::Function)
            }
            _ => false,
        };
        if module_function
            || self
                .type_info
                .resolved_identity(partial.target.span)
                .is_some_and(|identity| {
                    matches!(
                        identity.kind,
                        SemanticSourceTargetKind::Model
                            | SemanticSourceTargetKind::Class
                            | SemanticSourceTargetKind::Newtype
                    )
                })
        {
            return self.lower_local_partial(partial, expr_span, scope, out);
        }
        match self.partial_target(partial, expr_span) {
            Ok(target) => self.lower_partial_target(partial, target, expr_span, scope, out),
            Err(description) => self.unsupported_operand(description, scope, hir_span(expr_span), out),
        }
    }
}
