//! Presence inputs for local partials, sharing the stored callable ABI and keeping defaults in the supplier.

use crate::callable_optionals::{optional_input, optional_slot};
use crate::frame::{Builder, forget_owned, read_place, variant_payload_place};
use crate::helper_sites::HelperSite;
use crate::layout_types::native_source_type;
use crate::lists::list_parameter_type;
use crate::plan_indices::table_position;
use crate::statements::{lower_statement, owns_resources};
use incan_mir_plan_native::{
    Operand, PlanType, RvalueKind, SourceSpan, TerminatorKind, assign as plan_assign, place as plan_place,
};
use incan_semantics_core::IncanInputAccess;
use incan_semantics_core::body_ir::{BodyIrModule, CallableParam, CallableParamDefault, LocalId};

/// Replace each defaulted source input with the same presence carrier used by erased callable storage.
pub fn with_presence_inputs(
    builder: &Builder,
    signature: &[PlanType],
    parameters: &[CallableParam],
) -> Result<Vec<PlanType>, String> {
    if signature.len() != parameters.len() + 1 {
        return Err("invalid Body IR partial callable signature".into());
    }
    let mut inputs = signature.to_vec();
    for (input, parameter) in inputs.iter_mut().zip(parameters) {
        if !matches!(parameter.default, CallableParamDefault::Required) {
            *input = native_source_type(
                builder.constructors(),
                builder.nominals(),
                builder.enums(),
                &builder.unions,
                &optional_input(parameter.ty.clone()),
                &builder.intrinsics,
                "",
            )?;
        }
    }
    Ok(inputs)
}

/// Preserve omission in an inferred callable binding without boxing a named item or changing an erased slot.
/// The already retained checked local type determines defaults, so no side table follows a value's moves.
pub(crate) fn retain_local_presence(
    builder: &mut Builder,
    target: &incan_mir_plan_native::Place,
    source: &PlanType,
) -> Result<(), String> {
    let source_index = target.local - 1 - builder.local_offset;
    let Ok(index) = usize::try_from(source_index) else {
        return Ok(());
    };
    let Some(incan_semantics_core::IncanType::Function { params, .. }) = builder.checked_local_types.get(index) else {
        return Ok(());
    };
    if !params.iter().any(|parameter| parameter.has_default) {
        return Ok(());
    }
    let signature = crate::closures::callable_signature(source)?;
    if signature.len() != params.len() + 1 {
        return Err("invalid checked callable input count".into());
    }
    // The checked binding retains this exact supplier, including its presence layout; no type is resolved again.
    builder.locals[table_position(target.local)].ty = PlanType::Closure(signature);
    Ok(())
}

/// Resolve an omitted input in its existing presence carrier, then bind the selected payload once.
/// A preset the target only borrows is lent by the environment and lent on (`lend_preset`). Otherwise a reusable
/// environment gives this invocation its own preset snapshot: the omitted branch transfers it and the supplied branch
/// drops the unused snapshot. Borrowed parameter storage lends the selected carrier payload
/// until return, while an owning parameter takes it. Source defaults use this same storage and need no fake holder.
#[allow(clippy::too_many_arguments)]
pub fn bind_defaulted_parameter(
    module: &BodyIrModule,
    lifted: &mut Builder,
    parameter: &CallableParam,
    destination: i64,
    input_slot: i64,
    input: PlanType,
    span: &SourceSpan,
) -> Result<(), String> {
    let Some((owner, payload)) = optional_slot(lifted, &input) else {
        return Err("invalid Body IR default argument without a presence carrier".into());
    };
    let ty = list_parameter_type(&lifted.locals[table_position(destination)].ty, parameter.mutable);
    lifted.locals[table_position(destination)].ty = ty.clone();
    let carrier = plan_place(input_slot, span);
    lifted.owned.push(input_slot);
    let preset = match &parameter.default {
        CallableParamDefault::PartialPreset { capture } => Some(i64::from(capture.0) + 1 + lifted.local_offset),
        _ => None,
    };
    if let Some(preset) = preset
        && lifted.locals[table_position(preset)].ty == PlanType::ScalarRef(vec![payload.clone()])
    {
        return lend_preset(lifted, carrier, preset, destination, &ty, payload, span);
    }
    let supplied = lifted.new_block(span);
    let omitted = lifted.new_block(span);
    let joined = lifted.new_block(span);
    let condition = crate::options::variant_condition(lifted, &carrier, 1, span);
    lifted.finish(TerminatorKind::SwitchBool(condition, omitted, supplied), span);
    let before = lifted.owned.clone();
    lifted.select(supplied);
    if let Some(preset) = preset {
        crate::frame::drop_owned(lifted, preset, span);
    }
    let incoming = lifted.owned.clone();
    lifted.finish(TerminatorKind::Goto(joined), span);
    lifted.select(omitted);
    lifted.owned = before;
    let value = lifted.at_helper_site(HelperSite::Default(parameter.local.index()), |lifted| {
        default_value(module, lifted, parameter, &payload, span)
    })?;
    crate::options::assign_carrier(lifted, carrier.clone(), owner, 1, vec![value], span);
    if lifted.owned != incoming {
        return Err("unsupported Body IR partial default leaving owned values".into());
    }
    lifted.finish(TerminatorKind::Goto(joined), span);
    lifted.select(joined);
    lifted.owned = incoming;
    let field = variant_payload_place(&carrier, 1, 0, payload.clone(), span)?;
    let owned = owns_resources(&ty);
    let value = if ty == payload {
        if owned {
            forget_owned(lifted, input_slot);
        }
        read_place(field, owned, span)
    } else {
        let (referent, writable) = crate::explicit_arguments::reference_contract(&ty)?;
        if referent != payload {
            return Err("invalid Body IR default input payload".into());
        }
        let fact = if writable {
            incan_semantics_core::body_ir::OwnershipFact::MutBorrow
        } else {
            incan_semantics_core::body_ir::OwnershipFact::Borrow
        };
        let access = if writable {
            IncanInputAccess::Exclusive
        } else {
            IncanInputAccess::Shared
        };
        crate::explicit_arguments::explicit_place_argument(lifted, field, fact, &ty, access, span)?
    };
    lifted.emit(plan_assign(plan_place(destination, span), RvalueKind::Use(value), span));
    if owned {
        lifted.owned.push(destination);
    }
    Ok(())
}

/// Lend the supplied argument, or else the environment's preset, to a parameter the target only borrows. Neither
/// branch copies: the presence carrier keeps a supplied value until return, and the environment keeps the preset.
fn lend_preset(
    lifted: &mut Builder,
    carrier: incan_mir_plan_native::Place,
    preset: i64,
    destination: i64,
    ty: &PlanType,
    payload: PlanType,
    span: &SourceSpan,
) -> Result<(), String> {
    use incan_semantics_core::body_ir::OwnershipFact::Borrow;
    let supplied = lifted.new_block(span);
    let omitted = lifted.new_block(span);
    let joined = lifted.new_block(span);
    let condition = crate::options::variant_condition(lifted, &carrier, 1, span);
    lifted.finish(TerminatorKind::SwitchBool(condition, omitted, supplied), span);
    let field = variant_payload_place(&carrier, 1, 0, payload, span)?;
    for (block, source) in [(supplied, field), (omitted, plan_place(preset, span))] {
        lifted.select(block);
        let value = crate::explicit_arguments::explicit_place_argument(
            lifted,
            source,
            Borrow,
            ty,
            IncanInputAccess::Shared,
            span,
        )?;
        lifted.emit(plan_assign(plan_place(destination, span), RvalueKind::Use(value), span));
        lifted.finish(TerminatorKind::Goto(joined), span);
    }
    lifted.select(joined);
    Ok(())
}

/// Whether a partial lends this capture to each call: it is the preset of a parameter the target only borrows, whose
/// frame storage is a shared loan, and of no other parameter. A preset the target keeps stays a per-call copy.
pub(crate) fn lends_preset(parameters: &[CallableParam], capture: LocalId, carrier: &PlanType) -> bool {
    let mut presets = parameters.iter().filter(|parameter| {
        matches!(parameter.default, CallableParamDefault::PartialPreset { capture: preset } if preset == capture)
    });
    let (Some(parameter), None) = (presets.next(), presets.next()) else {
        return false;
    };
    parameter.input_access.is_shared()
        && !parameter.mutable
        && !parameter.native_owned
        && owns_resources(carrier)
        && list_parameter_type(carrier, false) != *carrier
}

/// Transfer this invocation's preset snapshot or evaluate a source default into the existing presence carrier.
fn default_value(
    module: &BodyIrModule,
    lifted: &mut Builder,
    parameter: &CallableParam,
    ty: &PlanType,
    span: &SourceSpan,
) -> Result<Operand, String> {
    match &parameter.default {
        CallableParamDefault::PartialPreset { capture } => {
            let source = plan_place(i64::from(capture.0) + 1 + lifted.local_offset, span);
            Ok(read_place(source, owns_resources(ty), span))
        }
        CallableParamDefault::Source(computation) => {
            for (index, group) in crate::assertion_messages::statement_groups(&computation.stmts) {
                lower_statement(module, lifted, group, index)?;
            }
            crate::carrier_operands::boundary_operand(lifted, &computation.result, ty, span)
        }
        CallableParamDefault::Unsupported { description, .. } => {
            Err(format!("unsupported Body IR partial parameter default: {description}"))
        }
        CallableParamDefault::Required => Err("unsupported Body IR partial parameter default".into()),
    }
}
