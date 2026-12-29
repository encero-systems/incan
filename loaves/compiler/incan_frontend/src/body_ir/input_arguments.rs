//! Materialize explicit direct-call inputs only from their checked invocation and existing source storage.

use super::args::{DeclaredSlot, plan_declared_args};
use super::carrier_projection::is_payload_projection;
use super::{BodyBuilder, IncanType, ast, bir, hir_span};
use crate::typechecker::{CheckedInputInvocation, CheckedInputSource};
use incan_semantics_core::{CanonicalSymbolId, IncanInputAccess};

#[cfg(test)]
mod tests;

impl BodyBuilder<'_, '_> {
    /// Lower a held call's arguments using its checked storage identity and invocation flow.
    pub(super) fn bind_held_input_args(
        &mut self,
        arguments: &[ast::CallArg],
        span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> Option<Result<(Vec<bir::ArgumentElement>, bir::ArgumentBinding), String>> {
        let target = self.type_info.held_function_call_target(span)?.clone();
        self.bind_explicit_input_args(Some(&target), arguments, span, scope, out)
    }

    /// Keep ordinary argument lowering unchanged. An explicit obligation with missing owner, target or flow proof
    /// refuses rather than acquiring inferred passing semantics through a default or indirect evaluation frame.
    pub(super) fn bind_explicit_input_args(
        &mut self,
        target: Option<&CanonicalSymbolId>,
        arguments: &[ast::CallArg],
        span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> Option<Result<(Vec<bir::ArgumentElement>, bir::ArgumentBinding), String>> {
        if !self.type_info.has_explicit_input_invocation(span, target) {
            return None;
        }
        Some((|| {
            let target = target.ok_or("explicit input call has no canonical target")?;
            let proof = self
                .input_body
                .as_ref()
                .map_err(|reason| reason.to_string())?
                .as_ref()
                .ok_or("explicit input call has no owning source body proof")?;
            let invocation = proof.invocation(span, target)?;
            if invocation.receiver.is_some() {
                return Err("explicit method inputs require their checked receiver materialization".into());
            }
            self.lower_explicit_input_args(invocation, arguments, None, scope, out)
        })())
    }

    /// Borrow a checked method receiver in its existing owner storage, then bind the explicit arguments in the
    /// graph's authenticated order. The receiver is evaluated before the arguments, as the source graph records.
    pub(super) fn bind_explicit_method_input(
        &mut self,
        target: Option<&CanonicalSymbolId>,
        receiver: &ast::Spanned<ast::Expr>,
        arguments: &[ast::CallArg],
        span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> Option<Result<(bir::Operand, Vec<bir::ArgumentElement>, bir::ArgumentBinding), String>> {
        if !self.type_info.has_explicit_input_invocation(span, target) {
            return None;
        }
        Some(self.bind_checked_method_input(target, receiver, arguments, None, span, scope, out))
    }

    /// Lower the two source operands through the same invocation proof and slot materialization as a written call.
    pub(super) fn bind_checked_operator_input(
        &mut self,
        receiver: &ast::Spanned<ast::Expr>,
        right: &ast::Spanned<ast::Expr>,
        span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> Option<Result<(bir::Operand, Vec<bir::ArgumentElement>, bir::ArgumentBinding), String>> {
        let target = self.type_info.resolved_identity(span);
        let proven = self
            .input_body
            .as_ref()
            .ok()
            .and_then(Option::as_ref)
            .is_some_and(|proof| proof.has_invocation(span));
        if !proven && !self.type_info.has_explicit_input_invocation(span, target) {
            return None;
        }
        Some(self.bind_checked_method_input(target, receiver, &[], Some(right), span, scope, out))
    }

    /// Materialize the authenticated receiver before binding positional operands or written method arguments.
    #[allow(clippy::too_many_arguments)]
    fn bind_checked_method_input(
        &mut self,
        target: Option<&CanonicalSymbolId>,
        receiver: &ast::Spanned<ast::Expr>,
        arguments: &[ast::CallArg],
        right_operand: Option<&ast::Spanned<ast::Expr>>,
        span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> Result<(bir::Operand, Vec<bir::ArgumentElement>, bir::ArgumentBinding), String> {
        let target = target.ok_or("explicit method call has no canonical target")?;
        let proof = self
            .input_body
            .as_ref()
            .map_err(|reason| reason.to_string())?
            .as_ref()
            .ok_or("explicit method call has no owning source body proof")?;
        let mut invocation = proof.invocation(span, target)?;
        let checked = invocation
            .receiver
            .take()
            .ok_or("explicit method call has no checked receiver")?;
        let access = if checked.owned {
            IncanInputAccess::Owned
        } else if checked.exclusive {
            IncanInputAccess::Exclusive
        } else {
            IncanInputAccess::Shared
        };
        let receiver = match (checked.source, checked.owned) {
            (Some(CheckedInputSource::Place { root, fields, elements }), false) => {
                let place = self.lower_expr_to_place(receiver, scope, out);
                self.authenticate_input_place(&place, &root, &fields, &elements)?;
                let place = self.through_borrow_local(place, access);
                let fact = if checked.exclusive {
                    bir::OwnershipFact::MutBorrow
                } else {
                    bir::OwnershipFact::Borrow
                };
                bir::Operand::place(place, fact, false)
            }
            (Some(CheckedInputSource::Place { root, fields, elements }), true) => {
                let ty = self
                    .type_info
                    .expr_type(receiver.span)
                    .map(|ty| self.checked_type(ty))
                    .ok_or("explicit method receiver has no checked type")?;
                let place = self.lower_expr_to_place(receiver, scope, out);
                self.authenticate_input_place(&place, &root, &fields, &elements)?;
                self.explicit_place_operand(place, &ty, access, receiver)?
            }
            (Some(CheckedInputSource::Temporary) | None, _) => {
                let ty = self
                    .type_info
                    .expr_type(receiver.span)
                    .map(|ty| self.checked_type(ty))
                    .ok_or("explicit method receiver has no checked type")?;
                let value = self.lower_boundary_value(receiver, Some(&ty), scope, out);
                self.explicit_temporary_operand(value, ty, access, receiver.span, scope, out)?
            }
            (Some(CheckedInputSource::CarriedLocal), _) => {
                return Err("explicit method receiver cannot use a retained carrier local proof".into());
            }
            (Some(CheckedInputSource::NativeReference(_)), _) => {
                return Err("explicit method receiver needs its own native reference proof".into());
            }
        };
        let (operands, binding) = self.lower_explicit_input_args(invocation, arguments, right_operand, scope, out)?;
        Ok((receiver, operands, binding))
    }

    /// Evaluate in the graph's authenticated order and retain written positions for the existing binding protocol.
    /// Closed call-site value types are used here; declaration wrappers are never treated as runtime containers.
    fn lower_explicit_input_args(
        &mut self,
        invocation: CheckedInputInvocation<'_>,
        arguments: &[ast::CallArg],
        right_operand: Option<&ast::Spanned<ast::Expr>>,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> Result<(Vec<bir::ArgumentElement>, bir::ArgumentBinding), String> {
        let slots = invocation
            .parameters
            .iter()
            .map(DeclaredSlot::from_checked_param)
            .collect::<Vec<_>>();
        let planned = if let Some(right) = right_operand {
            if slots.len() != 1 || invocation.declaration_order {
                return Err("checked binary operator requires one receiver-first slot".into());
            }
            vec![(0, right)]
        } else {
            plan_declared_args("explicit input call", &slots, arguments)?
        };
        if planned.len() != invocation.arguments.len() {
            return Err("explicit input call does not retain every supplied argument".into());
        }
        let declaration_order = invocation.declaration_order;
        let argument_count = invocation.arguments.len();
        let mut lowered = (0..slots.len()).map(|_| None).collect::<Vec<_>>();
        for argument in invocation.arguments {
            let (slot, expression) = planned
                .get(argument.written_position)
                .ok_or("explicit input lost its written argument")?;
            if *slot != argument.slot || expression.span != argument.span {
                return Err("explicit input argument differs from its checked source binding".into());
            }
            let parameter = invocation
                .parameters
                .get(*slot)
                .ok_or("explicit input has no selected value parameter")?;
            let value_type = if invocation.indirect {
                self.type_info
                    .checked_function_input(&parameter.ty)
                    .map_or(&parameter.ty, |(_, value)| value)
            } else {
                &parameter.ty
            };
            let ty = super::parameter_types::physical_type_argument(self.checked_type(value_type));
            // RFC 164: an `Owned[T]` parameter never receives an implicit clone of a borrowed value.
            if argument.access == IncanInputAccess::Owned
                && matches!(self.resolve_ty(expression.span), IncanType::Ref(_))
                && !matches!(ty, IncanType::Ref(_) | IncanType::RefMut(_))
            {
                return Err(
                    "an Owned[T] parameter takes no implicit clone of a borrowed value; write `.clone()` on it".into(),
                );
            }
            let value = match argument.source {
                Some(CheckedInputSource::Place { root, fields, elements }) => {
                    let source = super::parameter_types::physical_type_argument(self.resolve_ty(expression.span));
                    let through_borrow = matches!(&source, IncanType::Ref(inner) | IncanType::RefMut(inner)
                        if super::parameter_types::physical_type_argument(inner.as_ref().clone()) == ty);
                    // A checked inferred callable input keeps the frame's carrier for its existing invocation loan.
                    let callable = ty.callable_view_signature();
                    let same_callable = argument.access == IncanInputAccess::Inferred
                        && matches!(callable, IncanType::Function { .. })
                        && source.callable_view_signature() == callable;
                    if source != ty && !through_borrow && !same_callable {
                        return Err("explicit source-place input cannot coerce or copy its owner".into());
                    }
                    let place = self.lower_expr_to_place(expression, scope, out);
                    self.authenticate_input_place(&place, &root, &fields, &elements)?;
                    let place = self.through_borrow_local(place, argument.access);
                    if argument.access == IncanInputAccess::Inferred
                        && (argument.ordinary_read || argument.copies_if_overlapping)
                    {
                        // Preserve the source's ordinary value settlement. A classified read does not need an
                        // overlapping second input to retain its independent-read authority.
                        self.source_place_operand(place, &ty, hir_span(expression.span))
                    } else {
                        self.explicit_place_operand(place, &ty, argument.access, expression)?
                    }
                }
                Some(CheckedInputSource::CarriedLocal) => {
                    return Err("explicit input argument cannot use a retained carrier local proof".into());
                }
                Some(CheckedInputSource::NativeReference(producer)) => {
                    self.lower_native_reference_input(expression, producer, &ty, argument.access, scope, out)?
                }
                Some(CheckedInputSource::Temporary) | None => {
                    let value = self.lower_boundary_value(expression, Some(&ty), scope, out);
                    self.explicit_temporary_operand(value, ty, argument.access, expression.span, scope, out)?
                }
            };
            let entry = lowered
                .get_mut(*slot)
                .ok_or("explicit input parameter slot is missing")?;
            if entry.replace((value, argument.written_position)).is_some() {
                return Err("explicit input parameter was materialized twice".into());
            }
        }
        Self::bind_lowered_input_args(invocation.parameters, lowered, argument_count, declaration_order)
    }

    /// Build the native slot binding after all supplied arguments have evaluated in checked source order.
    fn bind_lowered_input_args(
        parameters: &[super::CallableParam],
        lowered: Vec<Option<(bir::Operand, usize)>>,
        argument_count: usize,
        declaration_order: bool,
    ) -> Result<(Vec<bir::ArgumentElement>, bir::ArgumentBinding), String> {
        let mut operands = Vec::with_capacity(argument_count);
        let mut bindings = Vec::with_capacity(argument_count);
        let mut defaulted_slots = Vec::new();
        for (slot, argument) in lowered.into_iter().enumerate() {
            match argument {
                Some((operand, written_position)) => {
                    operands.push(bir::ArgumentElement::One(operand));
                    bindings.push(bir::BoundArgument { slot, written_position });
                }
                None if parameters.get(slot).is_some_and(|parameter| parameter.has_default) => {
                    defaulted_slots.push(slot);
                }
                None => return Err("explicit input call omits a required selected parameter".into()),
            }
        }
        let binding = if declaration_order {
            bir::ArgumentBinding::ResolvedDeclarationOrder {
                arguments: bindings,
                defaulted_slots,
            }
        } else {
            bir::ArgumentBinding::Resolved {
                arguments: bindings,
                defaulted_slots,
            }
        };
        Ok((operands, binding))
    }

    /// Evaluate a native reference once and lend its referent. The checked invocation already tracks the native
    /// loan's original source, so only the materialized reference and its exact referent type belong in this slot.
    fn lower_native_reference_input(
        &mut self,
        expression: &ast::Spanned<ast::Expr>,
        producer: ast::Span,
        ty: &IncanType,
        access: IncanInputAccess,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> Result<bir::Operand, String> {
        let mut call = expression;
        while let ast::Expr::Paren(inner) = &call.node {
            call = inner;
        }
        if call.span != producer {
            return Err("explicit input expression differs from its checked native reference producer".into());
        }
        let place = self.lower_expr_to_place(expression, scope, out);
        let reference = place
            .local_id()
            .filter(|_| place.projection.is_empty())
            .and_then(|local| self.locals.get(local.index()))
            .map(|local| &local.ty);
        let inner = match (access, reference) {
            (IncanInputAccess::Shared | IncanInputAccess::InferredShared, Some(IncanType::Ref(inner)))
            | (
                IncanInputAccess::Shared | IncanInputAccess::InferredShared | IncanInputAccess::Exclusive,
                Some(IncanType::RefMut(inner)),
            ) => inner,
            _ => return Err("explicit input requires a compatible native reference".into()),
        };
        if inner.as_ref() != ty {
            return Err("explicit input native reference differs from the declared referent type".into());
        }
        let place = self.through_borrow_local(place, access);
        self.explicit_place_operand(place, ty, access, expression)
    }

    /// The physical local and every stored field must name the checked source place; similar names or layouts do
    /// not authorize a borrow. Indexed, global and adapted carriers remain refused by this first consumer.
    /// RFC 164: a whole native borrow local named as the place of a borrowed input lends what it borrows (`*x`), as
    /// the explicit spelling's value-typed input did. Every other place is lent as it is.
    fn through_borrow_local(&self, mut place: bir::Place, access: IncanInputAccess) -> bir::Place {
        let borrowed_access = matches!(
            access,
            IncanInputAccess::Shared | IncanInputAccess::InferredShared | IncanInputAccess::Exclusive
        );
        let borrow_local = place
            .local_id()
            .and_then(|id| self.locals.get(id.index()))
            .is_some_and(|local| matches!(local.ty, IncanType::Ref(_) | IncanType::RefMut(_)));
        if borrowed_access && borrow_local && place.projection.is_empty() {
            place.projection.push(bir::PlaceElem::Deref);
        }
        place
    }

    /// Confirm `place` is the checked source place of an explicit input: a local whose identity is `root`, entered
    /// through a whole borrow local's dereference when there is one, then exactly the checked `fields`, with an index
    /// or the checked structural tuple field at each of the `elements` positions. Checker-proven union and option
    /// payload steps retain that same source owner and add no source field or element; their typed projections stay
    /// on the operand for native lowering to validate against the carrier layout.
    pub(super) fn authenticate_input_place(
        &self,
        place: &bir::Place,
        root: &CanonicalSymbolId,
        fields: &[CanonicalSymbolId],
        elements: &[(usize, Option<usize>)],
    ) -> Result<(), String> {
        let place = self.indexed_alias_source(place);
        let (identity, through_borrow) = if let Some(global) = place.global() {
            (Some(&global.identity), 0)
        } else {
            let local = place
                .local_id()
                .and_then(|id| self.locals.get(id.index()))
                .ok_or("explicit input has no owner storage")?;
            // A whole native reference local adds its physical dereference before the checked projections.
            let through_borrow = usize::from(
                matches!(place.projection.first(), Some(bir::PlaceElem::Deref))
                    && matches!(local.ty, IncanType::Ref(_) | IncanType::RefMut(_)),
            );
            (local.identity.as_deref(), through_borrow)
        };
        if identity != Some(root) {
            return Err("explicit input storage differs from its checked source owner".into());
        }
        let expected = fields.len() + elements.len();
        let mut fields = fields.iter();
        let mut projected = 0;
        for projection in place.projection.iter().skip(through_borrow) {
            if is_payload_projection(projection) {
                continue;
            }
            let position = projected + through_borrow;
            projected += 1;
            if let Some((_, tuple_slot)) = elements.iter().find(|(at, _)| *at == position) {
                let expected = match (tuple_slot, projection) {
                    (None, bir::PlaceElem::Index(_)) => true,
                    (
                        Some(slot),
                        bir::PlaceElem::Field {
                            name,
                            canonical: None,
                            structural: true,
                        },
                    ) => name.parse::<usize>() == Ok(*slot),
                    _ => false,
                };
                if !expected {
                    return Err("explicit input storage differs from its checked element projection".into());
                }
            } else {
                let field = fields
                    .next()
                    .ok_or("explicit input lost its checked field projection")?;
                if !matches!(projection, bir::PlaceElem::Field { canonical: Some(identity), structural: false, .. } if identity == field)
                {
                    return Err("explicit input storage differs from its checked field projection".into());
                }
            }
        }
        if projected != expected {
            return Err("explicit input storage differs from its checked source owner".into());
        }
        if fields.next().is_some() {
            return Err("explicit input did not materialize every checked field projection".into());
        }
        Ok(())
    }

    /// Borrow in place or transfer the actual owner. Conditional whole transfers require authenticated subjects
    /// and statement-if or statement-loop state joins; a partial transfer takes one stored field out of a model the
    /// frame owns. Other conditional or partial transfers remain refused without repair clones.
    pub(super) fn explicit_place_operand(
        &mut self,
        place: bir::Place,
        ty: &IncanType,
        access: IncanInputAccess,
        expression: &ast::Spanned<ast::Expr>,
    ) -> Result<bir::Operand, String> {
        let local = place.local_id().ok_or("explicit source input has no local storage")?;
        let proof = self
            .input_body
            .as_ref()
            .map_err(|reason| reason.to_string())?
            .as_ref()
            .ok_or("explicit input has no owning source body proof")?;
        let copy = if matches!(access, IncanInputAccess::Owned | IncanInputAccess::Inferred) {
            proof.value_is_copy(expression.span)?
        } else {
            false
        };
        // A closure local passed to a parameter its callee only calls lends the callee its callable object.
        let passed_closure = proof.is_closure_argument(expression.span);
        let (fact, last_use) = match access {
            IncanInputAccess::Shared | IncanInputAccess::InferredShared => (bir::OwnershipFact::Borrow, false),
            IncanInputAccess::Exclusive => (bir::OwnershipFact::MutBorrow, false),
            IncanInputAccess::Owned if copy => (bir::OwnershipFact::Copy, false),
            IncanInputAccess::Owned => {
                // A stored field of a model the frame owns leaves it; the model keeps its scope-exit drop, which rustc
                // elaborates to the fields left behind (DD-0018).
                let field = !place.projection.is_empty() && self.field_may_leave_owner(&place, ty);
                if (!place.projection.is_empty() && !field) || !self.input_transfer_path_supported(local) {
                    return Err("explicit projected or conditional transfer requires checked drop obligations".into());
                }
                if self.is_borrowed_parameter(local) || self.is_receiver_local(local) {
                    return Err("explicit transfer cannot consume an inferred borrowed parameter or receiver".into());
                }
                if !field {
                    self.moved_out.insert(local);
                }
                (bir::OwnershipFact::Move, true)
            }
            IncanInputAccess::Inferred if copy => (bir::OwnershipFact::Copy, false),
            IncanInputAccess::Inferred if passed_closure => (bir::OwnershipFact::Borrow, false),
            IncanInputAccess::Inferred => {
                return Err("ordinary non-Copy input requires its inferred access proof".into());
            }
        };
        Ok(bir::Operand::place(place, fact, last_use))
    }

    /// A fresh value may own temporary storage for the invocation. Existing places must use the authenticated
    /// source route; a Clone operand never becomes an explicit ownership transfer by changing its tag.
    pub(super) fn explicit_temporary_operand(
        &mut self,
        mut value: bir::Operand,
        ty: IncanType,
        access: IncanInputAccess,
        span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> Result<bir::Operand, String> {
        if let bir::Operand::Place(read) = &value {
            let local = read.place.local_id().and_then(|id| self.locals.get(id.index()));
            if !read.place.projection.is_empty()
                || local.is_none_or(|local| local.origin != bir::LocalOrigin::Temporary)
                || !matches!(read.fact, bir::OwnershipFact::Copy | bir::OwnershipFact::Move)
            {
                return Err("explicit temporary input requires a fresh owned result".into());
            }
        }
        if matches!(
            access,
            IncanInputAccess::Shared | IncanInputAccess::InferredShared | IncanInputAccess::Exclusive
        ) {
            if !matches!(value, bir::Operand::Place(_)) {
                value = self.push_assign_temp(bir::Rvalue::Use(value), ty, scope, hir_span(span), out);
            }
            let bir::Operand::Place(read) = &mut value else {
                return Err("explicit temporary could not be materialized".into());
            };
            self.retain_argument_borrow(read, access == IncanInputAccess::Exclusive);
        }
        Ok(value)
    }
}
