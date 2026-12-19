//! Emit a directly retained Rust call without resolving native metadata again.

use incan_mir_plan_native::operation_recipe::{
    CallOperation, OperandAccess, OperandSource, OperationEffect, OperationResult, OperationRoute,
};
use incan_mir_plan_native::{CalleeKind, ExternalFunction, SourceSpan};
use incan_semantics_core::body_ir::{ArgumentBinding, ArgumentElement, LoafCallable, NamedCallableTarget, Place};
use incan_semantics_core::{IncanInputAccess, SemanticSourceTargetKind, SymbolOrigin};

use super::emit_instantiated_external;
use crate::call_arguments::call_argument_operand;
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
pub(super) fn lower(
    builder: &mut Builder,
    claim: &OperationClaim,
    target: &NamedCallableTarget,
    arguments: &[ArgumentElement],
    destination: &Option<Place>,
    span: &SourceSpan,
) -> Result<(), String> {
    let recipe = claim.recipe();
    let OperationRoute::Call(CallOperation::Declared(effect)) = recipe.route else {
        return Err("native metadata call has an incompatible recipe".into());
    };
    let Some(OperationEffect::Target { callee, .. }) = claim.effects().get(effect) else {
        return Err("native metadata call has no declared effect".into());
    };
    let (path, type_arguments) = match &callee.kind {
        CalleeKind::External(path) => (path.clone(), Vec::new()),
        CalleeKind::Instantiated(path, types) => (path.clone(), types.clone()),
        _ => return Err("native metadata call has an incompatible target".into()),
    };
    let OperationResult::Temporary(result) = &recipe.result else {
        return Err("native metadata call has no declared result ABI".into());
    };
    if !crate::nominal_frames::fixed_written_arguments(target, arguments) || recipe.operands.len() != arguments.len() {
        return Err("native metadata call has an incompatible binding".into());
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
            operand.source == OperandSource::Written(written) && operand.access == OperandAccess::Materialize
        }) {
            return Err("native metadata call changed a written operand position".into());
        }
    }
    let parameters = recipe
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
    let mut operands = std::iter::repeat_with(|| None)
        .take(parameters.len())
        .collect::<Vec<_>>();
    for (written, argument) in arguments.iter().enumerate() {
        let slot = slot_for(written);
        let value = argument
            .as_one()
            .ok_or("native metadata call lost its checked written argument")?;
        operands[slot] = Some(builder.at_helper_site(HelperSite::CallInput(slot), |builder| {
            call_argument_operand(
                builder,
                value,
                &parameters[slot],
                span,
                true,
                IncanInputAccess::Inferred,
            )
        })?);
    }
    let operands = operands
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .ok_or("native metadata call lost a bound operand")?;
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
