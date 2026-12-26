//! Presence inputs for local partials, sharing the stored callable ABI and keeping defaults in the supplier.

use crate::callable_optionals::{optional_input, optional_slot};
use crate::collections::is_owned_collection;
use crate::frame::{Builder, forget_owned, read_place, variant_payload_place};
use crate::helper_sites::HelperSite;
use crate::layout_types::native_source_type;
use crate::lists::list_parameter_type;
use crate::plan_indices::table_position;
use crate::statements::{is_nominal_type, is_owned_callable, lower_statement};
use incan_mir_plan_native::{
    Operand, PlanType, RvalueKind, SourceSpan, TerminatorKind, assign as plan_assign, place as plan_place,
};
use incan_semantics_core::IncanInputAccess;
use incan_semantics_core::body_ir::{BodyIrModule, CallableParam, CallableParamDefault};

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
/// A reusable environment already gives this invocation its own preset snapshot. The omitted branch transfers it;
/// the supplied branch drops the unused snapshot. Borrowed parameter storage lends the selected carrier payload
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
    let owned = owns_input(&ty);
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

/// An argument transfers resources only when its carrier owns them; shared views remain copies.
fn owns_input(ty: &PlanType) -> bool {
    *ty == PlanType::String
        || is_nominal_type(ty)
        || is_owned_collection(ty)
        || is_owned_callable(ty)
        || crate::tuples::tuple_has_owners(ty)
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
            Ok(read_place(source, owns_input(ty), span))
        }
        CallableParamDefault::Source(computation) => {
            for (index, statement) in computation.stmts.iter().enumerate() {
                lower_statement(module, lifted, statement, index)?;
            }
            crate::carrier_operands::boundary_operand(lifted, &computation.result, ty, span)
        }
        CallableParamDefault::Unsupported { description, .. } => {
            Err(format!("unsupported Body IR partial parameter default: {description}"))
        }
        CallableParamDefault::Required => Err("unsupported Body IR partial parameter default".into()),
    }
}
