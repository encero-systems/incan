//! Close explicit Clone receivers while retaining the checked accessors that materialize an indexed path.

use incan_mir_plan_native::{Callee, EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{Constant, Operand, Place, PlaceElem};
use internal_models_native::namespace_nominal_records::{
    CheckedTextInput, CloneCallFacts, CloneReceiverStep, OwnedCloneKind,
};

use crate::collections::collection_arguments;
use crate::frame_collection_uses::{
    checked_collection_field, checked_text_input, close_field_path, declare_collection_copy, selected_field_type,
};
use crate::frame_runtime::FrameRuntimeCall;
use crate::function_frames::FrameSelection;
use crate::hashed_collections::CollectionPoll;
use crate::lists::{list_element, list_shape};
use crate::slice_inputs::{slice_element, slice_element_declaration};

/// Retain canonical fields and checked keys in the order that the native receiver visits them.
pub(crate) fn checked_projection(place: &Place) -> Option<Vec<CloneReceiverStep>> {
    checked_steps(&place.projection)
}

/// Retain the steps of a projection, or of a prefix of one, that a checked dereference may start.
pub(crate) fn checked_steps(projection: &[PlaceElem]) -> Option<Vec<CloneReceiverStep>> {
    let projections = match projection {
        [PlaceElem::Deref, referent @ ..] => referent,
        projections => projections,
    };
    projections
        .iter()
        .map(|step| match step {
            PlaceElem::Index(key) => Some(match key.as_ref() {
                Operand::Constant(Constant::Int(index)) if let Ok(index) = usize::try_from(*index) => {
                    CloneReceiverStep::LiteralIndex(index)
                }
                _ => CloneReceiverStep::Index(checked_text_input(key)),
            }),
            PlaceElem::Field {
                name,
                canonical: None,
                structural: true,
            } => name.parse().ok().map(CloneReceiverStep::TupleField),
            field => checked_collection_field(field).map(CloneReceiverStep::Field),
        })
        .collect()
}

/// Close the receiver's final carrier and the copies its checked indexed path performs first.
pub(crate) fn declare(
    frame: &FrameSelection<'_>,
    call: &CloneCallFacts,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<Option<PlanType>, String> {
    let mut storage = selected_field_type(frame, call.local, &[], intrinsics)?;
    let mut materialized = false;
    for step in &call.projection {
        let selected = match step {
            CloneReceiverStep::Field(field) => {
                close_field_path(frame, storage, std::slice::from_ref(field), intrinsics)?
            }
            CloneReceiverStep::TupleField(slot) => tuple_field_type(&storage, *slot)?,
            CloneReceiverStep::LiteralIndex(slot) if tuple_storage(&storage) => tuple_field_type(&storage, *slot)?,
            CloneReceiverStep::Index(_) | CloneReceiverStep::LiteralIndex(_) => {
                let key = step.index_input().ok_or("checked projection lost its index")?;
                materialized = true;
                let Some(selected) = declare_index(frame, storage, key, intrinsics, span, externals, effects)? else {
                    return Ok(None);
                };
                storage = selected;
                continue;
            }
        };
        if materialized {
            declare_copy(frame, &selected, span, externals, effects)?;
        }
        storage = selected;
    }
    Ok(Some(storage))
}

/// Determine whether a checked literal index selects a positional field instead of a collection entry.
pub(crate) fn tuple_storage(storage: &PlanType) -> bool {
    matches!(
        storage,
        PlanType::Tuple(_) | PlanType::TupleRef(_) | PlanType::TupleMutRef(_)
    )
}

/// Select the checked positional field from its exact tuple representation.
pub(crate) fn tuple_field_type(storage: &PlanType, slot: usize) -> Result<PlanType, String> {
    let (PlanType::Tuple(fields) | PlanType::TupleRef(fields) | PlanType::TupleMutRef(fields)) = storage else {
        return Err("checked structural field lost its tuple carrier".into());
    };
    fields
        .get(slot)
        .map(incan_mir_plan_native::tuple_element_type)
        .ok_or_else(|| "checked tuple field is outside its carrier".to_owned())
}

/// Declare the selected owned index; slices materialize only the selected referent.
fn declare_index(
    frame: &FrameSelection<'_>,
    storage: PlanType,
    key: CheckedTextInput,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<Option<PlanType>, String> {
    if let Some(element) = slice_element(&storage) {
        externals.push(slice_element_declaration(&element, span)?);
        if matches!(element, PlanType::Tuple(_)) {
            crate::frame_carrier_methods::declare_payload_copy(&element, span, externals)?;
        } else {
            declare_copy(frame, &element, span, externals, effects)?;
        }
        return Ok(Some(element));
    }
    if let Some((leaf, depth)) = list_shape(&storage) {
        let element = list_element(&leaf, depth);
        externals.push(CollectionPoll::Item(element.clone()).declare(&storage, span)?);
        return Ok(Some(element));
    }
    if let Ok([_, value]) = <[PlanType; 2]>::try_from(collection_arguments(&storage)) {
        crate::frame_sequence_reads::declare_dictionary_read(frame, storage, key, intrinsics, span, externals)?;
        return Ok(Some(value));
    }
    Ok(None)
}

/// Retain each native copy that transfers a field or slice item into its own storage.
pub(crate) fn declare_copy(
    frame: &FrameSelection<'_>,
    ty: &PlanType,
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<(), String> {
    if *ty == PlanType::String {
        externals.push(FrameRuntimeCall::CloneText.declare(span));
    } else if crate::lists::is_owned_list(ty) || crate::collections::is_owned_collection(ty) {
        externals.extend(declare_collection_copy(ty, span)?);
    } else if matches!(ty, PlanType::Model(..) | PlanType::Enum(..) | PlanType::ValidationError) {
        if *ty == PlanType::ValidationError {
            externals.extend(crate::options::carrier_payload_clone_declaration(ty, span)?);
        } else if let Some(kind) =
            crate::frame_clone_uses::declare_copy_carrier(frame, ty.clone(), OwnedCloneKind::Value, span, externals)
        {
            effects.push(Callee {
                kind,
                span: span.clone(),
            });
        }
    }
    Ok(())
}
