//! Declare a model's selected clone operation from its checked receiver and layout.

use incan_lang::lang::surface::clone_methods::{CloneMethodId, as_str};
use incan_mir_plan_native::{CalleeKind, EnumDeclaration, PlanType};
use incan_semantics_core::body_ir::{ArgumentElement, Callee, Operand, ReflectionOperation};
use internal_models_native::namespace_nominal_records::CloneCallFacts;

use crate::derived_methods::{is_derived_clone, owns_method};
use crate::function_frames::FrameSelection;
use crate::layout_types::native_source_type;
use crate::method_calls::{owner_fills_slot, owner_identity};
use crate::nominal_frames::whole_slot;
use crate::type_parameters::substitute;

/// Record only clone selections the ordinary compiler recognizes on a plain local receiver.
pub(crate) fn checked_clone(callee: &Callee, args: &[ArgumentElement], start: usize) -> Option<CloneCallFacts> {
    let (Callee::Method(target), [receiver]) = (callee, args) else {
        return None;
    };
    if target.intrinsic_carrier.is_some()
        || target.has_builtin_selection() && !target.has_valid_builtin_selection()
        || !matches!(target.operation, None | Some(ReflectionOperation::Builtin(_)))
    {
        return None;
    }
    let (trait_slot, checked_slot) = if target.builtin_clone().is_some() {
        (None, false)
    } else if is_derived_clone(target) {
        (
            Some(target.canonical.as_ref()?.clone()),
            target.trait_arguments.is_some(),
        )
    } else {
        return None;
    };
    let Operand::Place(read) = receiver.as_one()? else {
        return None;
    };
    Some(CloneCallFacts {
        local: whole_slot(&read.place)?,
        trait_slot,
        checked_slot,
        start,
    })
}

/// Declare the native Clone operation only if the selected closed model uses its generated implementation.
pub(crate) fn declare_clone(
    frame: &FrameSelection<'_>,
    call: &CloneCallFacts,
    intrinsics: &[EnumDeclaration],
) -> Result<Option<CalleeKind>, String> {
    let local = frame
        .body
        .locals
        .get(call.local)
        .ok_or("clone declaration lost its checked receiver")?;
    let source = substitute(&local.ty, &frame.body.type_parameters, frame.type_arguments)?;
    let native = native_source_type(
        &frame.program.constructors,
        &frame.module.nominal_declarations,
        &frame.module.enum_declarations,
        frame.unions,
        &source,
        intrinsics,
        frame.file,
    )?;
    let (index, name, owned) = match native {
        PlanType::Model(index, name) => (index, name, true),
        PlanType::ModelRef(index, name) => (index, name, false),
        _ => return Ok(None),
    };
    if let Some(slot) = &call.trait_slot {
        let owner = owner_identity(frame.module, &PlanType::Model(index, name.clone()))?;
        if owner_fills_slot(frame.module, &owner, Some(slot))
            || owned && !call.checked_slot && owns_method(frame.module, &owner, &[as_str(CloneMethodId::Clone)])
        {
            return Ok(None);
        }
    }
    Ok(Some(CalleeKind::CloneModel(index, name)))
}
