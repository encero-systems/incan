//! Observe a checked collection using its prepared membership and view declarations.

use incan_mir_plan_native::operation_recipe::{MembershipView, OperationEffect, OperationRoute};
use incan_mir_plan_native::{
    CalleeKind, ExternalFunction, Operand, Place, PlanType, RvalueKind, SourceSpan, UnaryOp, assign,
};
use incan_semantics_core::IncanInputAccess;
use incan_semantics_core::body_ir::{ArgumentElement, Operand as SourceOperand, Place as SourcePlace, PlaceElem};
use internal_models_native::namespace_operation_sites::OperationInput;

use crate::call_arguments::call_argument_operand;
use crate::collections::{borrow_collection, is_collection};
use crate::frame::{Builder, read_place, value_type};
use crate::list_iteration::shared_sequence_receiver;
use crate::list_methods::{argument_value, call_destination, collection_signature, shared_receiver_place};
use crate::list_values::list_borrow;
use crate::operation_cursor::OperationClaim;
use crate::sequence_builtins::argument_type;
use crate::slice_inputs::{slice_argument, slice_element, slice_view, viewed_list_shape};

/// Claim a positioned predicate before evaluating the receiver, needle or output.
pub(crate) fn lower(
    builder: &mut Builder,
    negated: bool,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<bool, String> {
    let Some(cursor) = &builder.operation_cursor else {
        return Ok(false);
    };
    let Some(claim) = cursor.claim(OperationInput::Receiver) else {
        if positioned_receiver(builder, arguments, span)? {
            builder.require_operation(OperationInput::Receiver)?;
        }
        return Ok(false);
    };
    let OperationRoute::Membership(membership) = &claim.recipe().route else {
        return Err("checked membership has an incompatible native recipe".into());
    };
    let (_, declaration) = collection_signature(builder, &claim, 2, span)?;
    let [container, needle] = declaration.parameters.as_slice() else {
        return Err("checked membership has an incompatible native ABI".into());
    };
    let receiver;
    let argument;
    let reference;
    let hashed = is_collection(&membership.receiver);
    if hashed {
        receiver = shared_receiver_place(builder, arguments, 0, span)?;
        argument = argument_value(builder, arguments, 1, span)?;
        reference = borrow_collection(builder, &receiver, false, span)?;
    } else {
        receiver = match slice_argument(builder, arguments, 0, span)? {
            Some(place) => place,
            None => shared_sequence_receiver(builder, arguments, span)?,
        };
        let value = arguments[1]
            .as_one()
            .ok_or("unsupported Body IR list membership needle spread")?;
        argument = call_argument_operand(builder, value, needle, span, false, IncanInputAccess::Inferred)?;
        reference = member_view(builder, &claim, &receiver, container, membership.view.as_ref(), span)?;
    }
    let output = call_destination(builder, destination, PlanType::Bool, span)?;
    let operands = vec![reference, argument];
    if hashed {
        crate::collections::emit_collection_declaration(builder, declaration, operands, output.clone(), span)?;
    } else {
        builder
            .claim_declared(declaration, span)?
            .emit_result(builder, operands, output.clone(), span)?;
    }
    if negated {
        let value = read_place(output.clone(), false, span);
        builder.emit(assign(output, RvalueKind::Unary(UnaryOp::Not, value), span));
    }
    Ok(true)
}

/// Use the existing slice loan or call the exact vector adapter before invoking the predicate.
fn member_view(
    builder: &mut Builder,
    claim: &OperationClaim,
    receiver: &Place,
    container: &PlanType,
    view: Option<&MembershipView>,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let Some(view) = view else {
        return slice_view(builder, receiver, span)
            .map(|(operand, _)| operand)
            .ok_or("checked membership has no retained slice".into());
    };
    let Some(OperationEffect::Target { callee, .. }) = claim.effects().get(view.effect) else {
        return Err("checked membership has no declared vector view".into());
    };
    let CalleeKind::Instantiated(path, types) = &callee.kind else {
        return Err("checked membership vector view has an incompatible ABI".into());
    };
    let reference = list_borrow(builder, receiver.clone(), false, span)?;
    if value_type(builder, &reference)? != view.input {
        return Err("checked membership vector borrow disagrees with its declaration".into());
    }
    let declaration = ExternalFunction {
        path: path.clone(),
        type_arguments: types.clone(),
        parameters: vec![view.input.clone()],
        return_type: container.clone(),
        span: callee.span.clone(),
    };
    Ok(crate::operand_borrows::emit_declared_slice_view(
        builder,
        reference,
        declaration,
        false,
        span,
    )?)
}

/// Identify the checked local receiver shapes whose declaration must issue a predicate.
fn positioned_receiver(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    span: &SourceSpan,
) -> Result<bool, String> {
    let Some(SourceOperand::Place(read)) = arguments.first().and_then(ArgumentElement::as_one) else {
        return Ok(false);
    };
    if read.place.local_id().is_none() {
        return Ok(false);
    }
    let fields = read.place.projection.iter().all(|step| {
        matches!(
            step,
            PlaceElem::Field {
                canonical: Some(_),
                structural: false,
                ..
            }
        )
    });
    let dereferenced = matches!(read.place.projection.as_slice(), [PlaceElem::Deref]);
    if !fields && !dereferenced {
        return Ok(false);
    }
    let receiver = argument_type(builder, arguments, 0, span)?;
    Ok(viewed_list_shape(&receiver).is_some()
        || fields && (is_collection(&receiver) || slice_element(&receiver).is_some()))
}
