//! Select the checked value that becomes an owned carrier payload at a call.

use incan_mir_plan_native::{Carrier, EnumDeclaration, PlanType, carrier_position, is_carrier_index};

use crate::collections::{collection_owned, is_collection};
use crate::plan_indices::table_position;
use crate::slice_inputs::viewed_list_shape;

/// Borrow the declared union whose runtime tag owns the materialized member.
pub(crate) fn declared_union<'a>(target: &PlanType, intrinsics: &'a [EnumDeclaration]) -> Option<&'a EnumDeclaration> {
    let owner = match target {
        PlanType::Enum(owner, _) | PlanType::EnumRef(owner, _) if is_carrier_index(*owner) => *owner,
        _ => return None,
    };
    intrinsics
        .get(table_position(carrier_position(owner)))
        .filter(|carrier| carrier.carrier == Carrier::Declared)
}

/// Resolve the target's exact payload from retained storage, preserving a reference-valued member when one exists.
pub(crate) fn boundary_payload_type(
    source: &PlanType,
    target: &PlanType,
    intrinsics: &[EnumDeclaration],
) -> Option<PlanType> {
    if let PlanType::Enum(owner, _) | PlanType::EnumRef(owner, _) = target
        && is_carrier_index(*owner)
        && let Some(option) = intrinsics.get(table_position(carrier_position(*owner)))
        && option.carrier == Carrier::Option
        && let Some(some) = option.variants.get(1)
    {
        if some.fields.as_slice() == std::slice::from_ref(source) {
            return Some(source.clone());
        }
        if matches!(
            source,
            PlanType::ModelRef(..)
                | PlanType::ModelMutRef(..)
                | PlanType::EnumRef(..)
                | PlanType::EnumMutRef(..)
                | PlanType::TupleRef(_)
                | PlanType::TupleMutRef(_)
        ) && let Ok((referent, _)) = crate::explicit_arguments::reference_contract(source)
            && some.fields.as_slice() == std::slice::from_ref(&referent)
        {
            return Some(referent);
        }
    }
    let union = declared_union(target, intrinsics)?;
    // A reference can itself be the checked member. Only materialize a referent if the union holds that referent.
    if has_member(union, source) {
        return Some(source.clone());
    }
    let owned = match source {
        PlanType::ModelRef(owner, name) | PlanType::ModelMutRef(owner, name) => PlanType::Model(*owner, name.clone()),
        PlanType::EnumRef(owner, name) | PlanType::EnumMutRef(owner, name) => PlanType::Enum(*owner, name.clone()),
        PlanType::StringRef | PlanType::FrozenStr => PlanType::String,
        PlanType::ListRef(..) | PlanType::SliceRef(_) | PlanType::ListMutRef(..) => {
            let (leaf, depth) = viewed_list_shape(source)?;
            PlanType::List(leaf, depth)
        }
        collection if is_collection(collection) => collection_owned(collection),
        _ => return None,
    };
    has_member(union, &owned).then_some(owned)
}

/// Check one declared tagged payload without reopening the source expression.
fn has_member(union: &EnumDeclaration, expected: &PlanType) -> bool {
    union
        .variants
        .iter()
        .any(|variant| variant.fields.as_slice() == std::slice::from_ref(expected))
}
