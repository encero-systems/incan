//! Recognize and type checked places that select a collection element or a copied text slice.
//!
//! No native place projection can name such an element directly: the runtime reaches it through a checked accessor.
//! Shared list access preserves intermediate elements for a field read; owned element reads materialize a copy.
//! Code that only needs the selected type computes it here without emitting either operation.

use incan_mir_plan_native::{ListLeaf, PlanType};
use incan_semantics_core::body_ir::{Place as SourcePlace, PlaceElem};

use crate::collections::{collection_arguments, is_collection};
use crate::frame::Builder;
use crate::frozen_plan::frozen_read_type;
use crate::lists::{is_list, list_element, list_shape, list_type_for_element};
use crate::model_lists::structural_prefix;
use crate::models::field_step_type;
use crate::plan_indices::table_position;
use crate::slice_inputs::slice_element;

/// Whether a local place selects a collection element or text slice rather than storage a native place can name.
///
/// Such a place is rooted at a list, dictionary or text value, or indexes a sequence after a structural field, payload
/// or tuple element prefix. A lone dereference reborrows the whole referent. A global place keeps its static path.
pub fn is_element_place(builder: &Builder, source: &SourcePlace) -> Result<bool, String> {
    if matches!(source.projection.as_slice(), [] | [PlaceElem::Deref]) {
        return Ok(false);
    }
    let Some(local) = source.local_id() else {
        return Ok(false);
    };
    let root = &builder.locals[table_position(builder.plan_local(local))].ty;
    if let Some((prefix, _)) = crate::models::primitive_receiver_payload(builder.constructors(), root, source)
        && prefix == source.projection.len()
    {
        return Ok(false);
    }
    if is_list(root)
        || is_collection(root)
        || slice_element(root).is_some()
        || matches!(
            root,
            PlanType::String
                | PlanType::StringRef
                | PlanType::StringMutRef
                | PlanType::FrozenStr
                | PlanType::FrozenBytes
                | PlanType::NativeArray(..)
                | PlanType::FrozenCollection(..)
                | PlanType::FrozenCollectionRef(..)
        )
    {
        return Ok(true);
    }
    match structural_prefix(builder, source)? {
        Some((count, _)) => Ok(count < source.projection.len()),
        None => Ok(false),
    }
}

/// Follow an element place's projections to the type of the value its read materializes, emitting nothing.
pub fn element_place_type(builder: &Builder, source: &SourcePlace) -> Result<PlanType, String> {
    element_prefix_type(builder, source, source.projection.len())
}

/// Resolve a checked element prefix once, without reading or borrowing its storage.
pub fn element_prefix_type(builder: &Builder, source: &SourcePlace, count: usize) -> Result<PlanType, String> {
    if count > source.projection.len() {
        return Err("invalid Body IR element type prefix length".into());
    }
    let Some(local) = source.local_id() else {
        return Err("unsupported Body IR global element place".into());
    };
    let root = &builder.locals[table_position(builder.plan_local(local))].ty;
    if let Some((prefix, primitive)) = crate::models::primitive_receiver_payload(builder.constructors(), root, source)
        && count >= prefix
    {
        return source.projection[prefix..count]
            .iter()
            .try_fold(primitive.clone(), |ty, projection| {
                projected_type(builder, ty, projection)
            });
    }
    // A receiver reference projects its model's fields.
    let mut ty = match root {
        PlanType::ModelRef(owner, name) | PlanType::ModelMutRef(owner, name) => PlanType::Model(*owner, name.clone()),
        PlanType::TupleMutRef(elements) | PlanType::TupleRef(elements) => PlanType::Tuple(elements.clone()),
        PlanType::StringRef | PlanType::StringMutRef => PlanType::String,
        PlanType::ScalarRef(types) | PlanType::ScalarMutRef(types)
            if matches!(types.as_slice(), [PlanType::Applied(..)]) =>
        {
            types[0].clone()
        }
        root => root.clone(),
    };
    for projection in &source.projection[..count] {
        ty = projected_type(builder, ty, projection)?;
    }
    Ok(ty)
}

/// Distinguish structural tuple indices from indexed or sliced storage that requires an accessor.
pub(crate) fn has_element_steps(
    builder: &Builder,
    mut ty: PlanType,
    projections: &[PlaceElem],
) -> Result<bool, String> {
    if !projections
        .iter()
        .any(|step| matches!(step, PlaceElem::Index(_) | PlaceElem::Slice { .. }))
    {
        return Ok(false);
    }
    for step in projections {
        if matches!(step, PlaceElem::Slice { .. })
            || (matches!(step, PlaceElem::Index(_))
                && !matches!(
                    ty,
                    PlanType::Tuple(_) | PlanType::TupleRef(_) | PlanType::TupleMutRef(_)
                ))
        {
            return Ok(true);
        }
        ty = projected_type(builder, ty, step)?;
    }
    Ok(false)
}

/// Select one step's carrier: an indexed Unicode scalar string, collection element, slice, field or tuple element.
pub(crate) fn projected_type(builder: &Builder, ty: PlanType, projection: &PlaceElem) -> Result<PlanType, String> {
    let source = match ty {
        PlanType::FrozenCollectionRef(name, elements) => PlanType::FrozenCollection(name, elements),
        other => other,
    };
    match projection {
        // RFC 164: a whole reference-valued local read or written through its reference names its referent.
        PlaceElem::Deref => {
            return Ok(crate::explicit_arguments::reference_contract(&source).map_or(source, |(referent, _)| referent));
        }
        PlaceElem::Index(_) => {
            if matches!(source, PlanType::String | PlanType::FrozenStr) {
                return Ok(PlanType::String);
            }
            if source == PlanType::FrozenBytes {
                return Ok(PlanType::U8);
            }
            match &source {
                PlanType::NativeArray(elements, _) if elements.len() == 1 => return Ok(elements[0].clone()),
                PlanType::FrozenCollection(name, elements) => {
                    if name == "FrozenDict" && elements.len() == 2 {
                        return Ok(frozen_read_type(&elements[1]));
                    }
                    if name == "FrozenList" && elements.len() == 1 {
                        return Ok(frozen_read_type(&elements[0]));
                    }
                    return Err("unsupported Body IR frozen collection index type".into());
                }
                _ => {}
            }
            if let Some(element) = slice_element(&source) {
                return Ok(element);
            }
            if let Some((leaf, depth)) = list_shape(&source) {
                return Ok(list_element(&leaf, depth));
            }
            if is_collection(&source) {
                return dictionary_value_type(&source);
            }
        }
        PlaceElem::Slice { .. } => {
            return slice_result_type(&source);
        }
        _ => {}
    }
    field_step_type(builder.tables(), &source, projection)
}

/// Select the owned carrier a checked slice produces for emission and native declaration closure.
pub(crate) fn slice_result_type(source: &PlanType) -> Result<PlanType, String> {
    if matches!(
        source,
        PlanType::String | PlanType::StringRef | PlanType::StringMutRef | PlanType::FrozenStr
    ) {
        return Ok(PlanType::String);
    }
    if *source == PlanType::FrozenBytes {
        return Ok(PlanType::List(ListLeaf::U8, 1));
    }
    if let Some(element) = slice_element(source) {
        return list_type_for_element(&element);
    }
    list_shape(source)
        .map(|(leaf, depth)| PlanType::List(leaf, depth))
        .ok_or_else(|| "unsupported Body IR slicing non-list".into())
}

/// A dictionary index selects its value type; a set has no indexable elements.
fn dictionary_value_type(ty: &PlanType) -> Result<PlanType, String> {
    let mut arguments = collection_arguments(ty);
    if arguments.len() != 2 {
        return Err("unsupported Body IR set indexing".into());
    }
    Ok(arguments.swap_remove(1))
}
