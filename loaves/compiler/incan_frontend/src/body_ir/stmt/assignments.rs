//! Assignment lowering, assignment targets, and field and index assignments.

use super::{BodyBuilder, HirSourceSpan, IncanPrimitiveType, IncanType, ResolvedOperatorKind, ast, bir, hir_span};
use crate::body_ir::{CompoundPlaceRead, CompoundPlaceTarget};

impl<'type_info, 'source> BodyBuilder<'type_info, 'source> {
    /// Lower an assignment statement while preserving its checked lexical binding decision.
    ///
    /// A discard evaluates its checked value as an expression statement and creates no named local or write target.
    /// A plain inferred assignment and the internal `Reassign` spelling reuse the nearest active local when one is
    /// bound, falling back to a declaration for an otherwise unbound name. `let` and `mut` always declare a fresh
    /// local: those are the two source declaration forms that deliberately shadow an enclosing binding.
    /// A Result constructor rebind whose legacy payload is missing retains a named refusal even when Body IR keeps
    /// the local's closed carrier.
    /// An inferred binding of a nongeneric source call retains its providing module's closed return carrier, so a
    /// private import alias in the producer cannot become a consumer-side storage type.
    /// Inferred SDK task bindings likewise keep the checked call's executable output; explicitly annotated bindings
    /// keep their declared contract. A shared-reference binding retains a borrow fact and keeps its source owner
    /// initialized rather than transferring it into the new binding.
    pub(in crate::body_ir) fn lower_assignment(
        &mut self,
        assignment: &ast::AssignmentStmt,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) {
        if let Some(result) = self.lower_local_input_binding(assignment, scope, span, out) {
            if let Err(reason) = result {
                self.push_unsupported_stmt(reason, span, out);
            }
            return;
        }
        let ty = self.assignment_binding_type(assignment, span, out);
        let mut ty = self.retained_stored_callable_type(assignment.value.span, ty);
        // RFC 164: a value assigned to an exclusive borrow replaces what it borrows (`*x = value`), as for
        // `BorrowedMut[T]`; a reference value rebinds the name.
        if let Some(referent) = self.written_through_referent(assignment) {
            ty = referent;
        }
        let materializes_range = self.expr_has_materialized_range_layout(&assignment.value);
        self.settle_open_result_value(&assignment.value, &ty);
        let mut value = self.lower_assignment_value(assignment, &mut ty, scope, out);
        if assignment.name == "_" {
            // A discard binds nothing, so it takes nothing from a named owner: it reads the value in place.
            if let bir::Operand::Place(read) = &mut value
                && matches!(read.fact, bir::OwnershipFact::Move | bir::OwnershipFact::Clone)
                && read
                    .place
                    .local_id()
                    .and_then(|local| self.locals.get(local.index()))
                    .is_some_and(|local| local.origin != bir::LocalOrigin::Temporary)
            {
                self.retain_argument_borrow(read, false);
            }
            out.push(bir::Statement {
                kind: bir::StatementKind::Expr { value },
                span,
            });
            return;
        }
        let Some(place) = self.assignment_target_place(assignment, ty, scope, span, out) else {
            return;
        };
        self.finish_assignment(assignment, place, value, materializes_range, span, out);
    }

    /// The referent a reassignment writes through: the target is an exclusive reference local and the value is not
    /// itself a reference (RFC 164).
    fn written_through_referent(&self, assignment: &ast::AssignmentStmt) -> Option<IncanType> {
        let local = self.reassigned_local(assignment)?;
        let IncanType::RefMut(referent) = &self.locals.get(local.index())?.ty else {
            return None;
        };
        let value = self.resolve_ty(assignment.value.span);
        (!matches!(value, IncanType::Ref(_) | IncanType::RefMut(_))).then(|| referent.as_ref().clone())
    }

    /// Evaluate the replacement and adapt it to the checked destination before writing it.
    pub(super) fn lower_assignment_value(
        &mut self,
        assignment: &ast::AssignmentStmt,
        ty: &mut IncanType,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let replacement = self.reassigned_local(assignment);
        let mut value = self.lower_local_borrow_initializer(assignment, ty, scope, out);
        if matches!(ty, IncanType::Ref(_))
            && let bir::Operand::Place(read) = &mut value
        {
            self.retain_argument_borrow(read, false);
        }
        // RFC 164: a local exclusive borrow bound to another exclusive borrow held in a named place (a local, a field
        // or an element) reborrows what it borrows (`&mut *x`); a reference never takes a clone of another. A call's
        // exclusive result is bound as it is.
        if matches!(ty, IncanType::RefMut(_))
            && replacement.is_none()
            && matches!(self.resolve_ty(assignment.value.span), IncanType::RefMut(_))
            && let bir::Operand::Place(read) = &mut value
            && (!read.place.projection.is_empty()
                || read
                    .place
                    .local_id()
                    .and_then(|local| self.locals.get(local.index()))
                    .is_some_and(|local| {
                        matches!(local.ty, IncanType::RefMut(_)) && !matches!(local.origin, bir::LocalOrigin::Temporary)
                    }))
        {
            read.place.projection.push(bir::PlaceElem::Deref);
            self.retain_argument_borrow(read, true);
        }
        // RFC 164: a local exclusive borrow of a value lends it exclusively, as an `&mut T` argument does.
        if matches!(ty, IncanType::RefMut(_))
            && replacement.is_none()
            && !matches!(
                self.resolve_ty(assignment.value.span),
                IncanType::Ref(_) | IncanType::RefMut(_)
            )
            && let bir::Operand::Place(read) = &mut value
        {
            self.retain_argument_borrow(read, true);
        }
        // An awaited method can retain its closed output only after its future has been constructed. Preserve that
        // checked native constraint through an inferred binding without changing an explicit annotation.
        if assignment.ty.is_none()
            && let Some(settled) = self.settled_types.get(&assignment.value.span)
        {
            *ty = self.fill_open_type_parts(ty, settled);
        }
        if let Some(actual) = self.result_operand_type(&value) {
            *ty = self.refine_result_channels(ty, &actual);
        }
        // Future construction is a distinct Body IR value even when the surface checker exposes its output type.
        // Preserve that carrier through a binding or alias instead of silently turning it into a scalar copy.
        // An inferred SDK task binding also keeps the individual checked call's concrete output argument, and an
        // inferred binding of native frozen storage keeps its native element storage rather than the source view's.
        if let bir::Operand::Place(read) = &value
            && read.place.projection.is_empty()
            && let Some(local) = read.place.local_id()
        {
            let storage = &self.locals[local.index()].ty;
            let future = matches!(storage, IncanType::Generic { base, .. } if base == "Awaitable");
            let inferred_task =
                assignment.ty.is_none() && super::runtime_nominals::retains_task_storage(self.type_info, storage);
            let native_frozen = assignment.ty.is_none() && super::rust_values::native_frozen_storage(storage);
            let reference_list = assignment.ty.is_none()
                && self
                    .input_body
                    .as_ref()
                    .ok()
                    .and_then(|proof| proof.as_ref())
                    .is_some_and(|proof| proof.dependent_value(assignment.value.span))
                && matches!(
                    storage,
                    IncanType::Generic { base, args }
                        if base == "List"
                            && matches!(args.as_slice(), [IncanType::Ref(_) | IncanType::RefMut(_)])
                );
            if future || inferred_task || native_frozen || reference_list {
                *ty = storage.clone();
            }
        }
        value
    }

    /// Identify an existing canonical assignment destination; declarations introduce a new owner instead.
    pub(super) fn reassigned_local(&self, assignment: &ast::AssignmentStmt) -> Option<bir::LocalId> {
        if !matches!(
            assignment.binding,
            ast::BindingKind::Inferred | ast::BindingKind::Reassign
        ) {
            return None;
        }
        match self
            .type_info
            .resolved_write_identity(assignment.name_span, &assignment.name)
        {
            Some(identity) => self.identity_bindings.get(identity).copied(),
            None => self.bindings.get(&assignment.name).copied(),
        }
    }

    /// Publish the replacement and reestablish its drop obligation and checked binding metadata.
    pub(in crate::body_ir) fn finish_assignment(
        &mut self,
        assignment: &ast::AssignmentStmt,
        place: bir::Place,
        value: bir::Operand,
        materializes_range: bool,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) {
        if assignment.ty.is_some()
            && !self.type_info.binds_capturing_callable(span)
            && let Some(local) = place.local_id()
            && matches!(self.locals[local.index()].ty, IncanType::Function { .. })
            && !self.function_pointer_locals.contains(&local)
        {
            self.function_pointer_locals.push(local);
        }
        if self.type_info.binds_capturing_callable(span)
            && let Some(local) = place.local_id()
            && !self.closure_holding_locals.contains(&local)
        {
            self.closure_holding_locals.push(local);
        }
        if !place.permits_write() {
            let target = place
                .global()
                .map_or_else(|| assignment.name.clone(), |global| global.identity.render_compact());
            self.push_unsupported_stmt(format!("assignment target `{target}` is not writable"), span, out);
            return;
        }
        self.record_static_alias_assignment(assignment, &place, &value);
        out.push(bir::Statement {
            kind: bir::StatementKind::Assign {
                place: place.clone(),
                rvalue: bir::Rvalue::Use(value),
            },
            span,
        });
        if let Some(local) = place.local_id() {
            self.moved_out.remove(&local);
            if materializes_range {
                self.materialized_range_locals.insert(local);
            } else {
                self.materialized_range_locals.remove(&local);
            }
        }
    }

    /// Select the checked binding carrier before lowering the assigned value. Explicit annotations and atomic
    /// newtype storage keep their contract; inferred ordinary bindings may use the retained executable result.
    pub(super) fn assignment_binding_type(
        &mut self,
        assignment: &ast::AssignmentStmt,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) -> IncanType {
        let atomic_storage = self
            .type_info
            .assignment_binding_type(span)
            .is_some_and(|ty| self.type_info.body_ir_newtypes.controls_type(ty));
        let mut ty = self
            .type_info
            .body_ir_newtypes
            .assignment_type(span, self.type_info)
            .or_else(|| self.type_info.assignment_binding_type(span))
            .map(|ty| {
                super::super::trait_erasure::storage_type(ty, self.type_info, &self.type_parameters)
                    .unwrap_or_else(|| self.checked_type(ty))
            })
            .or_else(|| self.callable_value_ty(&assignment.value))
            .unwrap_or_else(|| self.resolve_ty(assignment.value.span));
        // A `mut` local owns what it holds: a native `&'static str` constant initializes owned text storage, so a
        // later text value can replace it, rather than fixing the local to the constant's native `&str`.
        let mutable_static_text = assignment.binding == ast::BindingKind::Mutable
            && self
                .type_info
                .rust
                .checked_constants
                .contains_key(&assignment.value.span);
        if assignment.ty.is_none()
            && !atomic_storage
            && !mutable_static_text
            && let Some(returned) = self
                .type_info
                .expressions
                .body_ir_expr_types
                .get(&assignment.value.span)
                .or_else(|| {
                    self.type_info
                        .calls
                        .inferred_call_result_types
                        .get(&assignment.value.span)
                })
                .map(|ty| self.checked_type(ty))
                .or_else(|| self.published_expression_type(&assignment.value))
        {
            ty = returned;
        }
        self.retained_result_binding_type(assignment, ty, out)
    }

    /// Resolve a plain assignment through the same checked place selection as every other binding write.
    pub(in crate::body_ir) fn assignment_target_place(
        &mut self,
        assignment: &ast::AssignmentStmt,
        ty: IncanType,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) -> Option<bir::Place> {
        match self.bind_multi_target_name(&assignment.name, ty, assignment.binding, scope, assignment.name_span) {
            Ok(place) => Some(place),
            Err(reason) => {
                self.push_unsupported_stmt(reason, span, out);
                None
            }
        }
    }

    /// Evaluate a field target before its value. A compound field read projects the same receiver so an effectful
    /// receiver, including a mutable Rust loan, is evaluated once.
    pub(in crate::body_ir) fn lower_field_assignment(
        &mut self,
        field_assignment: &ast::FieldAssignmentStmt,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) {
        let mut place = self.lower_expr_to_place(&field_assignment.object, scope, out);
        let projection = self.lower_checked_field_projection(
            &field_assignment.object,
            &field_assignment.field,
            field_assignment.target_span,
        );
        // Legacy writes still emit the source alias as a Rust field (#1337 lane repro). Do not admit a write
        // that legacy cannot compile merely because the checker already selected its canonical storage.
        if matches!(&projection, bir::PlaceElem::Field { name, .. } if name != &field_assignment.field) {
            self.push_unsupported_stmt(
                format!("model field alias assignment `{}`", field_assignment.field),
                span,
                out,
            );
            return;
        }
        place.projection.push(projection);
        if !place.permits_write() {
            let target = place.global().map_or_else(
                || "field assignment target".to_string(),
                |global| global.identity.render_compact(),
            );
            self.push_unsupported_stmt(format!("assignment target `{target}` is not writable"), span, out);
            return;
        }
        if field_assignment.compound_op.is_some() {
            self.retain_compound_projection(&field_assignment.value, &place);
        }
        let expected = self.resolve_ty(field_assignment.target_span);
        let value = self.lower_boundary_value(
            &field_assignment.value,
            expected.stored_callable_requires_mut().then_some(&expected),
            scope,
            out,
        );
        self.compound_place_target = None;
        out.push(bir::Statement {
            kind: bir::StatementKind::Assign {
                place,
                rvalue: bir::Rvalue::Use(value),
            },
            span,
        });
    }

    /// Evaluate the indexed object, index, and supplied value in written order, including for a checked setter.
    /// A compound update reads the element already evaluated for the write.
    /// A deferred index read reserves its owner until the value has been evaluated, as an earlier call argument does.
    pub(in crate::body_ir) fn lower_index_assignment(
        &mut self,
        index_assignment: &ast::IndexAssignmentStmt,
        scope: bir::ScopeId,
        source_span: ast::Span,
        out: &mut Vec<bir::Statement>,
    ) {
        let span = hir_span(source_span);
        if let Some(dispatch) = self.type_info.resolved_operator_call(source_span)
            && dispatch.kind == ResolvedOperatorKind::IndexAssign
        {
            let method = dispatch.method.clone();
            self.lower_index_assignment_hook(index_assignment, &method, source_span, scope, out);
            return;
        }
        let mut place = self.lower_expr_to_place(&index_assignment.object, scope, out);
        let index_operand = self.lower_expr_to_operand(&index_assignment.index, scope, out);
        place.projection.push(bir::PlaceElem::Index(Box::new(index_operand)));
        if !place.permits_write() {
            let target = place.global().map_or_else(
                || "index assignment target".to_string(),
                |global| global.identity.render_compact(),
            );
            self.push_unsupported_stmt(format!("assignment target `{target}` is not writable"), span, out);
            return;
        }
        if index_assignment.compound_op.is_some() {
            self.retain_compound_projection(&index_assignment.value, &place);
        }
        let target = self.resolve_ty(index_assignment.object.span);
        let expected = target
            .collection_arguments(incan_lang::lang::types::collections::CollectionTypeId::List)
            .and_then(|types| types.first())
            .or_else(|| {
                target
                    .collection_arguments(incan_lang::lang::types::collections::CollectionTypeId::Dict)
                    .and_then(|types| types.get(1))
            })
            .filter(|ty| ty.stored_callable_requires_mut());
        let value = self.lower_boundary_value(&index_assignment.value, expected, scope, out);
        self.compound_place_target = None;
        out.push(bir::Statement {
            kind: bir::StatementKind::Assign {
                place,
                rvalue: bir::Rvalue::Use(value),
            },
            span,
        });
    }

    /// Evaluate a checked setter's receiver and index before its value. Its paired getter borrows the same receiver
    /// and reads the saved index before the right-hand operand of the compound operation.
    fn lower_index_assignment_hook(
        &mut self,
        assignment: &ast::IndexAssignmentStmt,
        method: &str,
        span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) {
        let unit = IncanType::Primitive(IncanPrimitiveType::Unit);
        if assignment.compound_op.is_none() {
            let arguments = [&assignment.index, &assignment.value];
            self.lower_operator_dispatch(method, &assignment.object, &arguments, unit, span, scope, out);
            return;
        }
        let receiver = self.lower_expr_to_place(&assignment.object, scope, out);
        let receiver = bir::Operand::place(receiver, bir::OwnershipFact::Borrow, false);
        let index = self.lower_operator_argument(&assignment.index, span, 0, scope, out);
        let index = self.capture_compound_hook_index(&assignment.index, index, scope, out);
        let mut read_index = index.clone();
        retain_index_for_write(&mut read_index);
        self.retain_compound_place_read(&assignment.value, CompoundPlaceRead::Hook(receiver.clone(), read_index));
        let value = self.lower_operator_argument(&assignment.value, span, 1, scope, out);
        self.compound_place_target = None;
        let elements = [receiver, index, value]
            .into_iter()
            .map(bir::ArgumentElement::One)
            .collect();
        self.emit_operator_dispatch(method, elements, unit, span, scope, out);
    }

    /// Capture a source value before either hook can change its storage. A call's temporary and a literal already
    /// hold evaluated values. An explicit borrow keeps its checked source place.
    fn capture_compound_hook_index(
        &mut self,
        expression: &ast::Spanned<ast::Expr>,
        index: bir::Operand,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let bir::Operand::Place(read) = &index else {
            return index;
        };
        let temporary = read.place.projection.is_empty()
            && read
                .place
                .local_id()
                .is_some_and(|id| matches!(self.locals[id.index()].origin, bir::LocalOrigin::Temporary));
        if temporary || read.fact == bir::OwnershipFact::Borrow {
            return index;
        }
        let ty = self.resolve_ty(expression.span);
        self.push_assign_temp(bir::Rvalue::Use(index), ty, scope, hir_span(expression.span), out)
    }

    /// Capture the read's projection and keep any index operands available for the eventual write.
    fn retain_compound_projection(&mut self, expanded: &ast::Spanned<ast::Expr>, place: &bir::Place) {
        let mut read_place = place.clone();
        for projection in &mut read_place.projection {
            if let bir::PlaceElem::Index(index) = projection {
                retain_index_for_write(index);
            }
        }
        self.retain_compound_place_read(expanded, CompoundPlaceRead::Projection(read_place));
    }

    /// Store the evaluated inputs for the expanded read of the compound assignment.
    fn retain_compound_place_read(&mut self, expanded: &ast::Spanned<ast::Expr>, target: CompoundPlaceRead) {
        let ast::Expr::Binary(read, _, _) = &expanded.node else {
            return;
        };
        self.compound_place_target = Some(CompoundPlaceTarget {
            read: read.span,
            target,
        });
    }

    /// Take the evaluated target when `span` identifies the expanded read of the compound assignment.
    pub(in crate::body_ir) fn take_compound_place_read(&mut self, span: ast::Span) -> Option<CompoundPlaceRead> {
        if self.compound_place_target.as_ref()?.read != span {
            return None;
        }
        self.compound_place_target.take().map(|target| target.target)
    }
}

/// Keep the evaluated index alive for the write after the read.
fn retain_index_for_write(index: &mut bir::Operand) {
    if let bir::Operand::Place(read) = index
        && read.fact == bir::OwnershipFact::Move
    {
        read.fact = bir::OwnershipFact::Clone;
        read.last_use = false;
    }
}
