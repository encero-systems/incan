//! Preserve the complete native requirement vocabulary without re-inferring a body's checked obligations.

use crate::native_requirements::{ClosureCloneUse, ForeignUse, NativeRequirements, StaticGuard};
use incan_mir_plan_native::shape_authority::{ShapeAuthority, ShapeAuthorityBuilder, ShapeReference};
use incan_mir_plan_native::{PlanType, TupleElement};
use incan_mir_plan_native::{
    capture_native_foreign_function, capture_native_shape_callee, restore_native_foreign_function,
    restore_native_shape_callee,
};
use incan_mir_plan_native::{
    capture_native_tuple_element, capture_native_type, restore_native_tuple_element, restore_native_type,
};
use std::collections::{BTreeMap, BTreeSet};

/// Capture only native declarations and metadata, once per roster boundary; no executable product is read.
pub(super) fn capture(
    value: &NativeRequirements,
    shapes: &mut ShapeAuthorityBuilder,
) -> Result<internal_models::NativeRosterRequirements, String> {
    let NativeRequirements {
        roots,
        nominal_paths,
        foreign,
        clone_bounds,
        closure_clones,
        static_loads,
        static_guards,
        injected_bodies,
        formats,
        field_metadata,
        shape_metadata,
        future_outputs,
        zip_shapes,
        shared_signatures,
        cloned_signatures,
        panic_signatures,
    } = value;
    Ok(internal_models::NativeRosterRequirements {
        roots: roots.iter().cloned().collect(),
        nominal_paths: nominal_paths
            .iter()
            .map(|(root, path)| (root.clone(), path.clone()))
            .collect(),
        foreign: foreign
            .iter()
            .map(|usage| {
                let ForeignUse { owner, declaration } = usage;
                Ok((owner.clone(), capture_native_foreign_function(declaration)?))
            })
            .collect::<Result<_, String>>()?,
        clone_bounds: clone_bounds
            .iter()
            .map(|callee| capture_native_shape_callee(callee, shapes))
            .collect::<Result<_, _>>()?,
        closure_clones: closure_clones
            .iter()
            .map(|usage| {
                let ClosureCloneUse { owner, captures } = usage;
                Ok((owner.clone(), capture_types(captures)?))
            })
            .collect::<Result<_, String>>()?,
        static_loads: static_loads.iter().copied().collect(),
        static_guards: static_guards
            .iter()
            .map(|guard| match guard {
                StaticGuard::Local(slot, helper) => internal_models::NativeRosterGuard::Local(*slot, helper.clone()),
                StaticGuard::Linked(path, helper) => {
                    internal_models::NativeRosterGuard::Linked(path.clone(), helper.clone())
                }
            })
            .collect(),
        injected_bodies: super::injected::capture_map(injected_bodies, shapes)?,
        formats: formats.clone(),
        field_metadata: field_metadata.clone(),
        shape_metadata: shape_metadata
            .iter()
            .map(|(name, carrier, shape)| Ok((name.clone(), *carrier, shapes.admit(shape)?.digest.to_vec())))
            .collect::<Result<_, String>>()?,
        future_outputs: capture_types(future_outputs)?,
        zip_shapes: zip_shapes
            .iter()
            .map(|(left, right)| {
                Ok((
                    capture_native_tuple_element(left)?,
                    capture_native_tuple_element(right)?,
                ))
            })
            .collect::<Result<_, String>>()?,
        shared_signatures: capture_signatures(shared_signatures)?,
        cloned_signatures: capture_signatures(cloned_signatures)?,
        panic_signatures: capture_signatures(panic_signatures)?,
    })
}

/// Move the admitted exact facts into their existing owners, preserving first-use ordering and rejecting duplicate
/// keys.
pub(super) fn restore(
    value: internal_models::NativeRosterRequirements,
    shapes: &ShapeAuthority,
) -> Result<NativeRequirements, String> {
    Ok(NativeRequirements {
        roots: unique_set(value.roots)?,
        nominal_paths: unique_map(value.nominal_paths)?,
        foreign: value
            .foreign
            .into_iter()
            .map(|(owner, declaration)| {
                Ok(ForeignUse {
                    owner,
                    declaration: restore_native_foreign_function(declaration)?,
                })
            })
            .collect::<Result<_, String>>()?,
        clone_bounds: value
            .clone_bounds
            .into_iter()
            .map(|callee| restore_native_shape_callee(callee, shapes))
            .collect::<Result<_, _>>()?,
        closure_clones: value
            .closure_clones
            .into_iter()
            .map(|(owner, captures)| {
                Ok(ClosureCloneUse {
                    owner,
                    captures: restore_types(captures)?,
                })
            })
            .collect::<Result<_, String>>()?,
        static_loads: unique_set(value.static_loads)?,
        static_guards: value
            .static_guards
            .into_iter()
            .map(|guard| match guard {
                internal_models::NativeRosterGuard::Local(slot, helper) => StaticGuard::Local(slot, helper),
                internal_models::NativeRosterGuard::Linked(path, helper) => StaticGuard::Linked(path, helper),
            })
            .collect(),
        injected_bodies: super::injected::restore_map(value.injected_bodies, shapes)?,
        formats: value.formats,
        field_metadata: value.field_metadata,
        shape_metadata: value
            .shape_metadata
            .into_iter()
            .map(|(name, carrier, shape)| {
                Ok((
                    name,
                    carrier,
                    shapes.restore(ShapeReference {
                        digest: shape
                            .as_slice()
                            .try_into()
                            .map_err(|_| "INCAN-NATIVE-SHAPE-AUTHORITY: native roster shape digest has another width; rebuild the native request")?,
                    })?,
                ))
            })
            .collect::<Result<_, String>>()?,
        future_outputs: restore_types(value.future_outputs)?,
        zip_shapes: value
            .zip_shapes
            .into_iter()
            .map(restore_pair)
            .collect::<Result<_, _>>()?,
        shared_signatures: restore_signatures(value.shared_signatures)?,
        cloned_signatures: restore_signatures(value.cloned_signatures)?,
        panic_signatures: restore_signatures(value.panic_signatures)?,
    })
}

/// Preserve one complete native signature without an intermediate serialized field.
pub(super) fn capture_types(values: &[PlanType]) -> Result<Vec<internal_models::NativeReceiptType>, String> {
    values.iter().map(capture_native_type).collect()
}

/// Move one complete admitted signature into its native owner.
fn restore_types(values: Vec<internal_models::NativeReceiptType>) -> Result<Vec<PlanType>, String> {
    values.into_iter().map(restore_native_type).collect()
}

/// Preserve the producer's signature-group order without flattening the group boundaries.
fn capture_signatures(values: &[Vec<PlanType>]) -> Result<Vec<Vec<internal_models::NativeReceiptType>>, String> {
    values.iter().map(|values| capture_types(values)).collect()
}

/// Restore signatures once, with the same nested group boundaries.
fn restore_signatures(values: Vec<Vec<internal_models::NativeReceiptType>>) -> Result<Vec<Vec<PlanType>>, String> {
    values.into_iter().map(restore_types).collect()
}

/// Restore both typed zip leaves without looking up another layout or declaration.
fn restore_pair(
    pair: (
        internal_models::NativeReceiptTupleElement,
        internal_models::NativeReceiptTupleElement,
    ),
) -> Result<(TupleElement, TupleElement), String> {
    Ok((
        restore_native_tuple_element(pair.0)?,
        restore_native_tuple_element(pair.1)?,
    ))
}

/// Refuse duplicate retained keys instead of silently merging record facts at admission.
fn unique_set<T: Ord>(values: Vec<T>) -> Result<BTreeSet<T>, String> {
    let mut result = BTreeSet::new();
    for value in values {
        if !result.insert(value) {
            return Err("native roster repeats a requirement key; prepare the request again".into());
        }
    }
    Ok(result)
}

/// Restore unique nominal roots while preserving their exact native path spelling.
fn unique_map(values: Vec<(String, String)>) -> Result<BTreeMap<String, String>, String> {
    let mut result = BTreeMap::new();
    for (name, path) in values {
        if result.insert(name, path).is_some() {
            return Err("native roster repeats a nominal path; prepare the request again".into());
        }
    }
    Ok(result)
}
