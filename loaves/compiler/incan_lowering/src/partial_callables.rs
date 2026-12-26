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
/// A preset the target only borrows is lent by the environment and lent on (`lend_preset`), and a preset the
/// environment borrows for a target that keeps it is copied once for the call (`copy_lent_preset`), as
/// [`preset_binding`] selects. Otherwise a reusable
/// environment gives this invocation its own preset snapshot: the omitted branch transfers it and the supplied branch
/// drops the unused snapshot. Borrowed parameter storage lends the selected carrier payload
/// until return, while an owning parameter takes it; an `Owned[T]` parameter keeps its declared storage, so the
/// invocation gives it the preset itself. Source defaults use this same storage and need no fake holder.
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
    let declared = &lifted.locals[table_position(destination)].ty;
    // An `Owned[T]` parameter takes the value itself, as the target's own frame does; other lists are lent.
    let ty = if parameter.input_access == IncanInputAccess::Owned {
        declared.clone()
    } else {
        list_parameter_type(declared, parameter.mutable)
    };
    lifted.locals[table_position(destination)].ty = ty.clone();
    let carrier = plan_place(input_slot, span);
    lifted.owned.push(input_slot);
    let preset = match &parameter.default {
        CallableParamDefault::PartialPreset { capture } => Some(i64::from(capture.0) + 1 + lifted.local_offset),
        _ => None,
    };
    if let Some(preset) = preset {
        match preset_binding(&lifted.locals[table_position(preset)].ty, &payload, &ty) {
            PresetBinding::CopyAtCall => {
                return copy_lent_preset(lifted, carrier, owner, preset, destination, &ty, span);
            }
            PresetBinding::Lend { writable } => {
                return lend_preset(lifted, carrier, preset, destination, &ty, payload, writable, span);
            }
            PresetBinding::Own => {}
        }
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

/// How an invocation binds an omitted preset to its parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PresetBinding {
    /// The environment holds a reference to the preset, or the preset itself behind one, and lends it on: the
    /// parameter borrows, exclusively when `writable`.
    Lend { writable: bool },
    /// The environment borrows the preset's place and the parameter keeps its value: the invocation copies the
    /// borrowed place once, as a direct call with that place copies it.
    CopyAtCall,
    /// The environment owns the preset: the invocation takes its own snapshot of it, or lends it when
    /// [`lent_preset`] selects that.
    Own,
}

/// Select how an invocation binds an omitted preset from the preset capture's type, the parameter's payload type and
/// the parameter's storage type.
pub(crate) fn preset_binding(preset: &PlanType, payload: &PlanType, parameter: &PlanType) -> PresetBinding {
    match crate::explicit_arguments::reference_contract(preset) {
        Ok((referent, _)) if referent == *payload && parameter == payload => PresetBinding::CopyAtCall,
        Ok((referent, writable)) if referent == *payload => PresetBinding::Lend { writable },
        _ => PresetBinding::Own,
    }
}

/// Lend the supplied argument, or else the preset the environment holds or borrows, to a parameter the target
/// borrows. Neither branch copies: the presence carrier keeps a supplied value until return, and the environment
/// keeps the preset or its loan. An exclusive parameter reborrows the environment's exclusive loan for the call.
#[allow(clippy::too_many_arguments)] // The carrier, both sources, the destination and its access.
fn lend_preset(
    lifted: &mut Builder,
    carrier: incan_mir_plan_native::Place,
    preset: i64,
    destination: i64,
    ty: &PlanType,
    payload: PlanType,
    writable: bool,
    span: &SourceSpan,
) -> Result<(), String> {
    use incan_semantics_core::body_ir::OwnershipFact::{Borrow, MutBorrow};
    let (fact, access) = if writable {
        (MutBorrow, IncanInputAccess::Exclusive)
    } else {
        (Borrow, IncanInputAccess::Shared)
    };
    let supplied = lifted.new_block(span);
    let omitted = lifted.new_block(span);
    let joined = lifted.new_block(span);
    let condition = crate::options::variant_condition(lifted, &carrier, 1, span);
    lifted.finish(TerminatorKind::SwitchBool(condition, omitted, supplied), span);
    let field = variant_payload_place(&carrier, 1, 0, payload, span)?;
    for (block, source) in [(supplied, field), (omitted, plan_place(preset, span))] {
        lifted.select(block);
        let value = crate::explicit_arguments::explicit_place_argument(lifted, source, fact, ty, access, span)?;
        lifted.emit(plan_assign(plan_place(destination, span), RvalueKind::Use(value), span));
        lifted.finish(TerminatorKind::Goto(joined), span);
    }
    lifted.select(joined);
    Ok(())
}

/// Give a parameter the target keeps its own value when the environment only borrows the preset: the supplied
/// argument moves out of its presence carrier, and the omitted branch copies the borrowed place once for this call, as
/// a direct call with that place copies it. This is a plain input that settlement found the target keeps.
fn copy_lent_preset(
    lifted: &mut Builder,
    carrier: incan_mir_plan_native::Place,
    owner: i64,
    preset: i64,
    destination: i64,
    ty: &PlanType,
    span: &SourceSpan,
) -> Result<(), String> {
    let supplied = lifted.new_block(span);
    let omitted = lifted.new_block(span);
    let joined = lifted.new_block(span);
    let condition = crate::options::variant_condition(lifted, &carrier, 1, span);
    lifted.finish(TerminatorKind::SwitchBool(condition, omitted, supplied), span);
    let before = lifted.owned.clone();
    lifted.select(omitted);
    let borrowed = plan_place(preset, span);
    let referent = crate::frame::dereferenced_place(&borrowed, ty.clone(), span)?;
    let copy = crate::checked_values::target_read(
        lifted,
        referent,
        incan_semantics_core::body_ir::OwnershipFact::Clone,
        span,
    )?;
    crate::options::assign_carrier(lifted, carrier.clone(), owner, 1, vec![copy], span);
    if lifted.owned != before {
        return Err("unsupported Body IR partial preset copy leaving owned values".into());
    }
    lifted.finish(TerminatorKind::Goto(joined), span);
    lifted.select(supplied);
    lifted.owned = before;
    lifted.finish(TerminatorKind::Goto(joined), span);
    lifted.select(joined);
    let field = variant_payload_place(&carrier, 1, 0, ty.clone(), span)?;
    let owned = owns_resources(ty);
    if owned {
        forget_owned(lifted, carrier.local);
    }
    lifted.emit(plan_assign(
        plan_place(destination, span),
        RvalueKind::Use(read_place(field, owned, span)),
        span,
    ));
    if owned {
        lifted.owned.push(destination);
    }
    Ok(())
}

/// The capture type each call of a partial receives for a preset it lends, or `None` when it does not lend it. A preset
/// is lent when it is the preset of one parameter whose frame storage is a shared loan. Such a target is lent its
/// argument by every caller, and one that keeps it copies it itself, once per call, as it does for a direct call; the
/// environment adds no copy. An `Owned[T]` or changing parameter is never lent. The call receives the collection's own
/// shared reference, the type a parameter that borrows it has.
pub(crate) fn lent_preset(parameters: &[CallableParam], capture: LocalId, carrier: &PlanType) -> Option<PlanType> {
    let mut presets = parameters.iter().filter(|parameter| {
        matches!(parameter.default, CallableParamDefault::PartialPreset { capture: preset } if preset == capture)
    });
    let (Some(parameter), None) = (presets.next(), presets.next()) else {
        return None;
    };
    let lent = list_parameter_type(carrier, false);
    let lends = !matches!(
        parameter.input_access,
        IncanInputAccess::Owned | IncanInputAccess::Exclusive
    ) && !parameter.mutable
        && !parameter.native_owned
        && owns_resources(carrier)
        && lent != *carrier;
    lends.then_some(lent)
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
            let preset = i64::from(capture.0) + 1 + lifted.local_offset;
            let source = plan_place(preset, span);
            // A parameter that borrows a copyable preset the partial owns, such as a `Borrowed[int]` preset copied
            // when the partial was built, is lent the preset itself; the frame keeps nothing to release.
            if let Ok((referent, writable)) = crate::explicit_arguments::reference_contract(ty)
                && lifted.locals[table_position(preset)].ty == referent
                && !owns_resources(&referent)
            {
                let (fact, access) = if writable {
                    (
                        incan_semantics_core::body_ir::OwnershipFact::MutBorrow,
                        IncanInputAccess::Exclusive,
                    )
                } else {
                    (
                        incan_semantics_core::body_ir::OwnershipFact::Borrow,
                        IncanInputAccess::Shared,
                    )
                };
                return crate::explicit_arguments::explicit_place_argument(lifted, source, fact, ty, access, span);
            }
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
