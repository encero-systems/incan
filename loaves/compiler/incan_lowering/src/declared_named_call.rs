//! Emit directly admitted calls from their selected ABI and written argument bindings.

use incan_mir_plan_native::operation_recipe::{
    CallOperation, OperandAccess, OperandSource, OperationEffect, OperationRecipe, OperationResult, OperationRoute,
};
use incan_mir_plan_native::{CalleeKind, ExternalFunction, Operand, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{
    ArgumentBinding, ArgumentElement, Body, BodyIrModule, LoafCallable, NamedCallableTarget, Place,
};
use incan_semantics_core::{IncanInputAccess, SemanticSourceTargetKind, SymbolOrigin};
use internal_models_native::namespace_operation_sites::OperationInput;

use super::emit_instantiated_external;
use crate::call_arguments::{CallFrame, call_argument_operand};
use crate::frame::Builder;
use crate::helper_sites::HelperSite;
use crate::list_methods::call_destination;
use crate::operation_cursor::OperationClaim;

/// Identify a direct metadata call while diagnosing the absence of its admitted operation.
pub(super) fn expects_recipe(
    callable: &LoafCallable,
    target: &NamedCallableTarget,
    arguments: &[ArgumentElement],
) -> bool {
    callable.canonical.kind == SemanticSourceTargetKind::RustItem
        && matches!(callable.canonical.origin, SymbolOrigin::RustCrate(_))
        && callable.type_parameters.is_empty()
        && callable.native_callable_parameters.is_empty()
        && callable.declaration_frame().is_none()
        && !crate::nominal_frames::future_result_type(&callable.return_type)
        && callable.parameters.len() == arguments.len()
        && crate::nominal_frames::fixed_written_arguments(target, arguments)
}

/// Verify each written input against the admitted binding before materializing any native argument.
pub(crate) fn lower(
    builder: &mut Builder,
    claim: &OperationClaim,
    target: &NamedCallableTarget,
    arguments: &[ArgumentElement],
    destination: &Option<Place>,
    span: &SourceSpan,
) -> Result<(), String> {
    let (callee, result) = closed_signature(claim)?;
    let (path, type_arguments) = match callee {
        CalleeKind::External(path) => (path.clone(), Vec::new()),
        CalleeKind::Instantiated(path, types) => (path.clone(), types.clone()),
        _ => return Err("native metadata call has an incompatible target".into()),
    };
    let parameters = claim
        .recipe()
        .operands
        .iter()
        .map(|operand| {
            operand
                .ty
                .as_ref()
                .cloned()
                .ok_or("native metadata call lost a parameter ABI")
        })
        .collect::<Result<Vec<_>, _>>()?;
    let operands = closed_operands(builder, claim.recipe(), target, arguments, span, None)?;
    let output = call_destination(builder, destination, result.clone(), span)?;
    emit_instantiated_external(
        builder,
        ExternalFunction {
            path,
            type_arguments,
            parameters,
            return_type: result.clone(),
            span: span.clone(),
        },
        operands,
        output,
    )
}

/// Call the admitted source owner while preserving the original result and explicit input profile.
pub(crate) fn lower_source(
    module: &BodyIrModule,
    builder: &mut Builder,
    claim: &OperationClaim,
    frame: CallFrame<'_>,
    target: &NamedCallableTarget,
    arguments: &[ArgumentElement],
    destination: &Option<Place>,
    span: &SourceSpan,
) -> Result<(), String> {
    let (callee, result) = closed_signature(claim)?;
    if !matches!(callee, CalleeKind::Planned(_)) {
        return Err("native source call has an incompatible target".into());
    }
    let operands = closed_operands(
        builder,
        claim.recipe(),
        target,
        arguments,
        span,
        Some((module, frame.signature)),
    )?;
    crate::explicit_arguments::validate_source_input_call(module, builder, frame)?;
    let output = call_destination(builder, destination, result.clone(), span)?;
    crate::callable_calls::lower_callable_result(builder, callee.clone(), operands, output, result.clone(), span)
}

/// Borrow the target and result ABI from the same declared call occurrence.
fn closed_signature(claim: &OperationClaim) -> Result<(&CalleeKind, &PlanType), String> {
    let recipe = claim.recipe();
    let OperationRoute::Call(CallOperation::Declared(effect)) = recipe.route else {
        return Err("native named call has an incompatible recipe".into());
    };
    let Some(OperationEffect::Target { callee, .. }) = claim.effects().get(effect) else {
        return Err("native named call has no declared effect".into());
    };
    let OperationResult::Temporary(result) = &recipe.result else {
        return Err("native named call has no declared result ABI".into());
    };
    Ok((&callee.kind, result))
}

/// Check the exact written binding and materialize its admitted carriers in source evaluation order.
fn closed_operands(
    builder: &mut Builder,
    recipe: &OperationRecipe,
    target: &NamedCallableTarget,
    arguments: &[ArgumentElement],
    span: &SourceSpan,
    source: Option<(&BodyIrModule, &Body)>,
) -> Result<Vec<Operand>, String> {
    let native = source.is_none();
    let valid = if native {
        crate::nominal_frames::fixed_written_arguments(target, arguments)
    } else {
        crate::nominal_frames::positioned_source_arguments(target, arguments)
    };
    let defaults = match &target.binding {
        ArgumentBinding::Resolved { defaulted_slots, .. }
        | ArgumentBinding::ResolvedDeclarationOrder { defaulted_slots, .. } => defaulted_slots.as_slice(),
        ArgumentBinding::UnresolvedPositional => &[],
    };
    if !valid || recipe.operands.len() != arguments.len() + defaults.len() {
        return Err("native named call has an incompatible binding".into());
    }
    let binding = target.binding.slot_arguments();
    let declaration_order = matches!(target.binding, ArgumentBinding::ResolvedDeclarationOrder { .. });
    let slot_for = |written: usize| binding.map_or(written, |slots| slots[written].slot);
    for written in 0..arguments.len() {
        let slot = slot_for(written);
        if declaration_order && written > 0 && slot_for(written - 1) >= slot {
            return Err("unsupported Body IR binding outside declaration order".into());
        }
        if !recipe.operands.get(slot).is_some_and(|operand| {
            operand.source == OperandSource::Written(written)
                && operand.ty.is_some()
                && input_access(&operand.access, native).is_some()
        }) {
            return Err("native named call changed a written operand position or ABI".into());
        }
    }
    let issued_defaults = recipe.operands.iter().enumerate().filter_map(|(slot, operand)| {
        (operand.source == OperandSource::Default(slot)
            && operand.ty.is_some()
            && input_access(&operand.access, native).is_some())
        .then_some(slot)
    });
    if !issued_defaults.eq(defaults.iter().copied()) {
        return Err("native source call changed its omitted operand positions".into());
    }
    let mut operands = std::iter::repeat_with(|| None)
        .take(recipe.operands.len())
        .collect::<Vec<_>>();
    for (written, argument) in arguments.iter().enumerate() {
        let slot = slot_for(written);
        let instruction = &recipe.operands[slot];
        let (Some(value), Some(ty), Some(access)) = (
            argument.as_one(),
            instruction.ty.as_ref(),
            input_access(&instruction.access, native),
        ) else {
            return Err("native named call lost its prepared argument ABI".into());
        };
        operands[slot] = Some(builder.at_helper_site(HelperSite::CallInput(slot), |builder| {
            let materialize = |builder: &mut Builder| call_argument_operand(builder, value, ty, span, native, access);
            if native {
                materialize(builder)
            } else {
                builder.at_scalar_input(OperationInput::BoundParameter(slot), value, materialize)
            }
        })?);
    }
    if let Some((module, body)) = source {
        for &slot in defaults {
            let instruction = &recipe.operands[slot];
            let (Some(ty), Some(access)) = (instruction.ty.as_ref(), input_access(&instruction.access, false)) else {
                return Err("native source call lost its prepared default ABI".into());
            };
            operands[slot] = Some(crate::defaults::evaluate_default_input(
                module,
                builder,
                body,
                slot,
                (ty, access),
                span,
                false,
            )?);
        }
    }
    operands
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| "native named call lost a bound operand".into())
}

/// Interpret the admitted argument action as the input contract used by native parameter emission.
fn input_access(access: &OperandAccess, native: bool) -> Option<IncanInputAccess> {
    match (access, native) {
        (OperandAccess::Materialize, _) => Some(IncanInputAccess::Inferred),
        (OperandAccess::Shared, false) => Some(IncanInputAccess::Shared),
        (OperandAccess::Exclusive, false) => Some(IncanInputAccess::Exclusive),
        (OperandAccess::OwnedInput, false) => Some(IncanInputAccess::Owned),
        (OperandAccess::InferredShared, false) => Some(IncanInputAccess::InferredShared),
        _ => None,
    }
}
