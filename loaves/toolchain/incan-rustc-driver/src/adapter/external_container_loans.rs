//! Verify producer-declared collection payloads before native instantiation erases callable environment loans.

use rustc_hir::def_id::DefId;
use rustc_middle::ty::{self, Ty, TyCtxt, TypeVisitableExt};

use super::PlanError;
use crate::plan::{ExternalFunction, PlanType};

/// Check each loan-bearing payload against real collection storage and preserve the declared result dependency.
/// Ordinary callback binders remain subject to the separate direct-input rule; a payload claim cannot authorize
/// a direct-only callable input, a static requirement, an unsafe operation or a new result lifetime.
pub(super) fn verify(tcx: TyCtxt<'_>, def: DefId, external: &ExternalFunction) -> Result<(), PlanError> {
    let invalid = || PlanError::Unsupported {
        function: external.path.clone(),
        reason: "a callable container payload requires matching collection storage and its declared result loan".into(),
    };
    let contract = &external.loan_contract;
    let indices = super::callees::explicit_type_parameters(tcx, def, external.type_arguments.len())?;
    let mut payloads = std::collections::BTreeSet::new();
    for &slot in &contract.container_payloads {
        let slot = usize::try_from(slot).map_err(|_| invalid())?;
        let index = indices.get(slot).ok_or_else(invalid)?;
        if !payloads.insert(*index) {
            return Err(invalid());
        }
    }
    if payloads.is_empty() {
        return if contract.result_source.is_none() {
            Ok(())
        } else {
            Err(invalid())
        };
    }
    let signature = tcx
        .fn_sig(def)
        .instantiate_identity()
        .skip_normalization()
        .skip_binder();
    if signature.safety().is_unsafe() || signature.inputs().len() != external.parameters.len() {
        return Err(invalid());
    }
    // ---- Storage witnesses ----
    for (&index, argument) in indices.iter().zip(&external.type_arguments) {
        if !payloads.contains(&index) || !super::callback_contains_loan(argument) {
            continue;
        }
        let input_storage = signature
            .inputs()
            .iter()
            .zip(&external.parameters)
            .any(|(actual, planned)| collection_storage(planned) && nested_payload(*actual, index));
        let output_storage = collection_storage(&external.return_type) && nested_payload(signature.output(), index);
        if !(input_storage || output_storage)
            || signature
                .inputs()
                .iter()
                .zip(&external.parameters)
                .any(|(actual, planned)| {
                    contains(*actual, index)
                        && !(collection_storage(planned) && nested_payload(*actual, index))
                        && !(input_storage && direct_payload(*actual, index))
                })
        {
            return Err(invalid());
        }
    }
    // ---- Retained declaration constraints ----
    let mut owner = Some(def);
    while let Some(def) = owner {
        let predicates = tcx.predicates_of(def);
        if predicates.predicates.iter().any(|(clause, _)| {
            matches!(
                clause.kind().skip_binder(),
                ty::ClauseKind::TypeOutlives(_) | ty::ClauseKind::RegionOutlives(_)
            )
        }) {
            return Err(invalid());
        }
        owner = predicates.parent;
    }
    // ---- Result borrow flow ----
    match contract.result_source {
        None if borrowed_regions(signature.output()).next().is_some() => Err(invalid()),
        None if returns_owned_payload(signature.output(), &payloads) => Ok(()),
        None => {
            let result = crate::types::native_type(tcx, &external.return_type)?;
            if borrowed_regions(result).next().is_none() {
                Ok(())
            } else {
                Err(invalid())
            }
        }
        Some(slot) => {
            let slot = usize::try_from(slot).map_err(|_| invalid())?;
            let input = signature.inputs().get(slot).ok_or_else(invalid)?;
            let planned = external.parameters.get(slot).ok_or_else(invalid)?;
            let ty::Ref(source, _, _) = input.kind() else {
                return Err(invalid());
            };
            if !collection_storage(planned) || !payloads.iter().any(|index| nested_payload(*input, *index)) {
                return Err(invalid());
            }
            let mut borrowed = false;
            for region in borrowed_regions(signature.output()) {
                borrowed = true;
                if region != *source {
                    return Err(invalid());
                }
            }
            if borrowed { Ok(()) } else { Err(invalid()) }
        }
    }
}

/// Storage-bearing collection carriers come from lowering's checked ABI, not a spelling of a foreign callee.
fn collection_storage(ty: &PlanType) -> bool {
    matches!(
        ty,
        PlanType::List(..)
            | PlanType::ListRef(..)
            | PlanType::ListMutRef(..)
            | PlanType::Dict(..)
            | PlanType::DictRef(..)
            | PlanType::DictMutRef(..)
            | PlanType::Set(..)
            | PlanType::SetRef(..)
            | PlanType::SetMutRef(..)
            | PlanType::SliceRef(..)
            | PlanType::SliceMutRef(..)
            | PlanType::NativeSlice(..)
            | PlanType::NativeArray(..)
            | PlanType::NativeArrayRef(..)
            | PlanType::NativeArrayMutRef(..)
    )
}

/// A payload binder occurs under the collection's native aggregate, optionally behind its receiver reference.
/// Exact aggregate identity and every other ABI component are checked by ordinary signature verification.
fn nested_payload(mut ty: Ty<'_>, index: u32) -> bool {
    if let ty::Ref(_, inner, _) = ty.kind() {
        ty = *inner;
    }
    matches!(ty.kind(), ty::Adt(..) | ty::Slice(..) | ty::Array(..)) && contains(ty, index)
}

/// Inspect one declaration's type tree for its exact generic binder, without substituting erased native types.
fn contains(ty: Ty<'_>, index: u32) -> bool {
    ty.walk().any(|part| {
        part.as_type()
            .is_some_and(|ty| matches!(ty.kind(), ty::Param(parameter) if parameter.index == index))
    })
}

/// Include reference loans as well as native aggregate lifetime arguments; `Ty::walk` visits a reference's
/// referent as a type, so the reference node itself supplies its region.
fn borrowed_regions<'tcx>(ty: Ty<'tcx>) -> impl Iterator<Item = ty::Region<'tcx>> {
    ty.walk().filter_map(|part| {
        part.as_region().or_else(|| {
            part.as_type().and_then(|ty| match ty.kind() {
                ty::Ref(region, _, _) => Some(*region),
                _ => None,
            })
        })
    })
}

/// An insertion or comparison can take one payload by value or lend it while also operating on its collection.
/// This grants nothing without a separate collection storage witness for the same binder.
fn direct_payload(mut ty: Ty<'_>, index: u32) -> bool {
    if let ty::Ref(_, inner, _) = ty.kind() {
        ty = *inner;
    }
    matches!(ty.kind(), ty::Param(parameter) if parameter.index == index)
}

/// An erased environment may leave in its original payload owner, including a collection of those owners.
/// Independent generic results and associated projections do not inherit that exemption: their concrete result
/// must be owned, or the producer must declare a real source loan.
fn returns_owned_payload(ty: Ty<'_>, payloads: &std::collections::BTreeSet<u32>) -> bool {
    let mut payload = false;
    ty.walk().all(|part| {
        if let Some(ty) = part.as_type() {
            match ty.kind() {
                ty::Param(parameter) if payloads.contains(&parameter.index) => {
                    payload = true;
                    true
                }
                ty::Adt(..)
                | ty::Tuple(..)
                | ty::Array(..)
                | ty::Bool
                | ty::Char
                | ty::Int(_)
                | ty::Uint(_)
                | ty::Float(_)
                | ty::Never => true,
                _ => false,
            }
        } else {
            part.as_const().is_some_and(|value| !value.has_param())
        }
    }) && payload
}
