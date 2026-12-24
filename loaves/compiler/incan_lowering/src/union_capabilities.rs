//! Automatic native traits of union storage, without granting a deferred producer Clone or Debug.

use crate::plan_indices::table_position;
use incan_mir_plan_native::{
    EnumDeclaration, PlanType, carrier_position, is_carrier_index, list_leaf_type, tuple_element_type,
};
use std::collections::HashMap;

/// Determine both native traits in one affected-layout walk. Declared source nominals already satisfy their
/// automatic Clone/Debug checks; intrinsic carriers instead inherit the capabilities of their actual payloads.
pub(crate) fn capabilities(members: &[PlanType], intrinsics: &[EnumDeclaration]) -> (bool, bool) {
    let mut retained = HashMap::new();
    field_capabilities(members.iter(), intrinsics, &mut retained)
}

/// Cache each reached intrinsic owner once, and combine independent payload contracts without scanning siblings.
fn payload_capabilities(
    ty: &PlanType,
    intrinsics: &[EnumDeclaration],
    retained: &mut HashMap<i64, (bool, bool)>,
) -> (bool, bool) {
    match ty {
        PlanType::Generator(..)
        | PlanType::Future(_)
        | PlanType::ListIntoIter(..)
        | PlanType::ClosureOnce(_)
        | PlanType::ExclusiveClosure(_)
        | PlanType::LendingClosure(_) => (false, false),
        PlanType::Closure(_) | PlanType::SharedCallable(_) => (true, false),
        PlanType::NativeClosure(..) | PlanType::NativeTraitObject(..) => (false, false),
        PlanType::BorrowingClosure(_) => (false, false),
        PlanType::ScalarMutRef(_)
        | PlanType::StringMutRef
        | PlanType::ModelMutRef(..)
        | PlanType::EnumMutRef(..)
        | PlanType::ListMutRef(..)
        | PlanType::SetMutRef(_)
        | PlanType::DictMutRef(..)
        | PlanType::TupleMutRef(_)
        | PlanType::GeneratorMutRef(..)
        | PlanType::SliceMutRef(_)
        | PlanType::NativeArrayMutRef(..)
        | PlanType::ExclusiveClosureRef(_)
        | PlanType::LendingClosureRef(_) => (false, false),
        PlanType::Enum(owner, _) if is_carrier_index(*owner) => {
            if let Some(result) = retained.get(owner) {
                return *result;
            }
            // Intrinsic layout cycles provide no automatic trait evidence.
            retained.insert(*owner, (false, false));
            let result =
                intrinsics
                    .get(table_position(carrier_position(*owner)))
                    .map_or((false, false), |declaration| {
                        field_capabilities(
                            declaration.variants.iter().flat_map(|variant| variant.fields.iter()),
                            intrinsics,
                            retained,
                        )
                    });
            retained.insert(*owner, result);
            result
        }
        PlanType::Tuple(fields) => {
            let mut result = (true, true);
            for field in fields {
                combine(
                    &mut result,
                    payload_capabilities(&tuple_element_type(field), intrinsics, retained),
                );
            }
            result
        }
        PlanType::List(leaf, _) | PlanType::Set(leaf) => {
            payload_capabilities(&list_leaf_type(leaf), intrinsics, retained)
        }
        PlanType::Dict(key, value) => {
            let mut result = payload_capabilities(&list_leaf_type(key), intrinsics, retained);
            combine(
                &mut result,
                payload_capabilities(&list_leaf_type(value), intrinsics, retained),
            );
            result
        }
        PlanType::NativeArray(fields, _) | PlanType::Boxed(fields) => {
            field_capabilities(fields.iter(), intrinsics, retained)
        }
        _ => (true, true),
    }
}

/// Read each reached field once and retain the independent Clone and Debug requirements.
fn field_capabilities<'a>(
    types: impl Iterator<Item = &'a PlanType>,
    intrinsics: &[EnumDeclaration],
    retained: &mut HashMap<i64, (bool, bool)>,
) -> (bool, bool) {
    let mut result = (true, true);
    for ty in types {
        combine(&mut result, payload_capabilities(ty, intrinsics, retained));
    }
    result
}

/// A union provides an automatic trait only when every payload provides it.
fn combine(result: &mut (bool, bool), next: (bool, bool)) {
    result.0 &= next.0;
    result.1 &= next.1;
}
