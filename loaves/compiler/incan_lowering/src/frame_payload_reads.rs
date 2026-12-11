//! Retain and close checked union member and Some payload operands.

use incan_mir_plan_native::{EnumDeclaration, PlanType};
use incan_semantics_core::body_ir::{OwnershipFact, Place, PlaceElem};
use internal_models_native::namespace_nominal_records::{
    CheckedOperandAccess, CheckedPayloadStep, CheckedTextInput, NativeOperandFacts,
};

use crate::frame_collection_uses::{checked_collection_fields_in, close_field_path, selected_field_type};
use crate::function_frames::FrameSelection;
use crate::models::{PlaceTables, field_step_type};

/// Retain exact checked narrowing before resolving any canonical field after it.
pub(crate) fn checked_payload_operand(
    parameter: usize,
    place: &Place,
    fact: OwnershipFact,
) -> Option<NativeOperandFacts> {
    if matches!(fact, OwnershipFact::MutBorrow | OwnershipFact::Unknown) {
        return None;
    }
    let slot = place.local_id()?.index();
    let mut payload_steps = Vec::new();
    for step in &place.projection {
        let step = match step {
            PlaceElem::UnionMember { ty } => CheckedPayloadStep::Union(ty.clone()),
            PlaceElem::OptionPayload {
                option_type,
                payload_type,
            } => CheckedPayloadStep::Option {
                option_type: option_type.clone(),
                payload_type: payload_type.clone(),
            },
            _ => break,
        };
        payload_steps.push(step);
    }
    if payload_steps.is_empty() {
        return None;
    }
    let fields = checked_collection_fields_in(&place.projection[payload_steps.len()..])?;
    Some(NativeOperandFacts {
        parameter,
        value: CheckedTextInput::Local {
            slot,
            clone: matches!(fact, OwnershipFact::Borrow | OwnershipFact::Clone),
        },
        fields,
        access: CheckedOperandAccess::Payload,
        indexed_field: Vec::new(),
        payload_steps,
    })
}

/// Resolve each narrowed member through the emitter's checked native field projection before selecting a copy or loan.
pub(crate) fn selected_payload_type(
    frame: &FrameSelection<'_>,
    slot: usize,
    operand: &NativeOperandFacts,
    intrinsics: &[EnumDeclaration],
) -> Result<PlanType, String> {
    let tables = PlaceTables {
        constructors: &frame.program.constructors,
        declarations: &frame.module.nominal_declarations,
        enums: &frame.module.enum_declarations,
        unions: frame.unions,
        intrinsics,
    };
    let close = |ty| crate::type_parameters::substitute(ty, &frame.body.type_parameters, frame.type_arguments);
    let mut selected = selected_field_type(frame, slot, &[], intrinsics)?;
    for step in &operand.payload_steps {
        let step = match step {
            CheckedPayloadStep::Union(ty) => PlaceElem::UnionMember { ty: close(ty)? },
            CheckedPayloadStep::Option {
                option_type,
                payload_type,
            } => PlaceElem::OptionPayload {
                option_type: close(option_type)?,
                payload_type: close(payload_type)?,
            },
        };
        selected = field_step_type(tables, &selected, &step)?;
    }
    close_field_path(frame, selected, &operand.fields, intrinsics)
}
