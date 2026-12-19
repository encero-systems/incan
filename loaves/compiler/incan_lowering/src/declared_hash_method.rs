//! Emit a local hashed method from its exact checked receiver and closed ABI.

use incan_mir_plan_native::operation_recipe::{HashAction, OperationRoute};
use incan_mir_plan_native::{
    Constant, ExternalFunction, Operand, PlanType, RvalueKind, SourceSpan, assign as plan_assign,
};
use incan_semantics_core::body_ir::{ArgumentElement, Operand as SourceOperand, Place as SourcePlace, PlaceElem};
use internal_models_native::namespace_operation_sites::OperationInput;

use super::{replace_optional, require_mutable_receiver};
use crate::carrier_operands::element_plan_operand;
use crate::collections::{borrow_collection, emit_collection_declaration, insert_declared_collection};
use crate::frame::{Builder, literal, place_type, temporary};
use crate::helper_sites::HelperSite;
use crate::list_iteration::list_root_place;
use crate::list_methods::{
    argument_value, call_destination, collection_signature, exclusive_receiver_place, shared_receiver_place,
};

/// Borrow a selected local method before materializing its receiver, arguments or result.
pub(super) fn lower(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<bool, String> {
    let Some(cursor) = &builder.operation_cursor else {
        return Ok(false);
    };
    let Some(claim) = cursor.claim(OperationInput::Primary) else {
        if positioned_receiver(arguments) {
            builder.require_operation(OperationInput::Primary)?;
        }
        return Ok(false);
    };
    let OperationRoute::Collection(selected) = &claim.recipe().route else {
        return Err("checked hashed method has another native recipe".into());
    };
    let action = selected
        .hash_action
        .ok_or("checked collection recipe has no hashed method route")?;
    let (_, declaration) = collection_signature(builder, &claim, arguments.len(), span)?;
    match action {
        HashAction::Read | HashAction::Optional => read(builder, action, arguments, destination, declaration, span)?,
        HashAction::Clear | HashAction::Insert => write(builder, action, arguments, destination, declaration, span)?,
    }
    Ok(true)
}

/// Match the local receiver shapes the checked method producer positions, leaving indexed and static receivers to their
/// own scopes.
fn positioned_receiver(arguments: &[ArgumentElement]) -> bool {
    matches!(arguments.first().and_then(ArgumentElement::as_one), Some(SourceOperand::Place(read))
        if read.place.local_id().is_some() && read.place.projection.iter().all(|step|
            matches!(step, PlaceElem::Field { canonical: Some(_), structural: false, .. })))
}

/// Lend the observed receiver, replacing an optional result only after the admitted lookup returns.
fn read(
    builder: &mut Builder,
    action: HashAction,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    declaration: ExternalFunction,
    span: &SourceSpan,
) -> Result<(), String> {
    let receiver = shared_receiver_place(builder, arguments, 0, span)?;
    let optional = if action == HashAction::Optional {
        let place = destination
            .as_ref()
            .ok_or("unsupported Body IR discarded optional dictionary get")?;
        let place = list_root_place(builder, place, span)?;
        if place_type(&builder.locals, &place) != declaration.return_type {
            return Err("checked dictionary lookup disagrees with its Option result".into());
        }
        Some(place)
    } else {
        None
    };
    let mut operands = written_arguments(builder, arguments, &declaration, false, span)?;
    operands.insert(0, borrow_collection(builder, &receiver, false, span)?);
    let result = declaration.return_type.clone();
    let output = if optional.is_some() {
        temporary(builder, result, span)
    } else {
        call_destination(builder, destination, result, span)?
    };
    emit_collection_declaration(builder, declaration, operands, output.clone(), span)?;
    if let Some(place) = optional {
        replace_optional(builder, place, output, span);
    }
    Ok(())
}

/// Evaluate each supplied replacement before taking the exclusive receiver and calling its declared mutation.
fn write(
    builder: &mut Builder,
    action: HashAction,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    declaration: ExternalFunction,
    span: &SourceSpan,
) -> Result<(), String> {
    require_mutable_receiver(arguments)?;
    if declaration.return_type != PlanType::Unit {
        return Err("checked hashed mutation has an incompatible native result".into());
    }
    let insert = action == HashAction::Insert;
    let mut operands = written_arguments(builder, arguments, &declaration, insert, span)?;
    let output = call_destination(builder, destination, PlanType::Unit, span)?;
    let receiver = exclusive_receiver_place(builder, arguments, span)?;
    if insert {
        insert_declared_collection(builder, &receiver, operands, declaration, span)?;
        builder.emit(plan_assign(
            output,
            RvalueKind::Use(literal(Constant::Unit, span)),
            span,
        ));
    } else {
        operands.insert(0, borrow_collection(builder, &receiver, true, span)?);
        emit_collection_declaration(builder, declaration, operands, output, span)?;
    }
    Ok(())
}

/// Execute the selected shared or inserted input instructions in written order.
fn written_arguments(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    declaration: &ExternalFunction,
    insert: bool,
    span: &SourceSpan,
) -> Result<Vec<Operand>, String> {
    declaration
        .parameters
        .iter()
        .skip(1)
        .enumerate()
        .map(|(slot, carrier)| {
            if insert {
                builder.at_helper_site(HelperSite::mutation(span, slot), |builder| {
                    let argument = argument_value(builder, arguments, slot + 1, span)?;
                    element_plan_operand(builder, argument, carrier, span)
                })
            } else {
                argument_value(builder, arguments, slot + 1, span)
            }
        })
        .collect()
}
