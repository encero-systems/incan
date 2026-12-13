//! Close a lifted callback's checked captures before it opens its evaluator.

use std::collections::BTreeMap;

use incan_mir_plan_native::{Callee, EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::{IncanType, body_ir::OwnershipFact};
use internal_models_native::namespace_nominal_records::{ClosureCaptureSource, ClosureFrameFacts, OwnedCloneKind};

use crate::closures::{closure_capture_type, reference_capture};
use crate::collections::{collection_owned, is_collection};
use crate::function_frames::FrameSelection;
use crate::slice_inputs::require_viewed_list_shape;

/// Convert a value capture's storage using the same view and ownership rules as ordinary closure lowering.
pub(crate) fn value_capture_carrier(
    storage: &PlanType,
    checked: &PlanType,
    reference: bool,
    fact: OwnershipFact,
) -> Result<PlanType, String> {
    if reference {
        return Ok(storage.clone());
    }
    match storage {
        PlanType::StringRef => Ok(PlanType::String),
        PlanType::SliceRef(_) | PlanType::ListRef(..) | PlanType::ListMutRef(..) => {
            let (leaf, depth) = require_viewed_list_shape(storage, "unsupported Body IR capture list carrier")?;
            Ok(PlanType::List(leaf, depth))
        }
        PlanType::ModelRef(owner, name) if matches!(fact, OwnershipFact::Clone | OwnershipFact::Borrow) => {
            Ok(PlanType::Model(*owner, name.clone()))
        }
        PlanType::EnumRef(owner, name) if fact == OwnershipFact::Clone => Ok(PlanType::Enum(*owner, name.clone())),
        PlanType::ScalarRef(_) | PlanType::ScalarMutRef(_) => Ok(checked.clone()),
        ty if is_collection(ty) => Ok(collection_owned(ty)),
        ty => Ok(ty.clone()),
    }
}

/// Select the definite native loan retained by a checked shared or exclusive capture.
pub(crate) fn capture_loan(ty: &PlanType, fact: OwnershipFact) -> Result<Option<PlanType>, String> {
    use crate::explicit_arguments::reference_contract;
    use crate::layout_types::{mutable_receiver_type, shared_receiver_type};

    match fact {
        OwnershipFact::MutBorrow if reference_contract(ty).is_ok() => Ok(Some(ty.clone())),
        OwnershipFact::MutBorrow => mutable_receiver_type(ty.clone()).map(Some),
        OwnershipFact::Borrow if !reference_capture(ty) => shared_receiver_type(ty.clone()).map(Some),
        _ => Ok(None),
    }
}

/// Resolve the stored capture and retain any copies performed by the enclosing callable.
fn declare_capture(
    frame: &FrameSelection<'_>,
    capture: &ClosureCaptureSource,
    checked: &PlanType,
    storage: &PlanType,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<PlanType, String> {
    let source = frame
        .body
        .locals
        .get(capture.source)
        .ok_or("checked capture lost its source slot")?;
    let fact = capture.access.ownership();
    if capture.is_projected() {
        let projected = if capture.dereference && capture.fields.is_empty() {
            crate::explicit_arguments::reference_contract(storage)?.0
        } else {
            crate::frame_collection_uses::close_field_path(frame, storage.clone(), &capture.fields, intrinsics)?
        };
        return Ok(capture_loan(&projected, fact)?.unwrap_or_else(|| checked.clone()));
    }
    let reference = matches!(&source.ty, IncanType::Ref(_) | IncanType::RefMut(_));
    if fact == OwnershipFact::Borrow
        && let PlanType::Closure(signature) = storage
    {
        return Ok(PlanType::ClosureRef(signature.clone()));
    }
    let observed = capture_referent(storage, reference);
    if let Some(carrier) = capture_loan(&observed, fact)? {
        return Ok(carrier);
    }
    let carrier = value_capture_carrier(storage, checked, reference, fact)?;
    if !reference && matches!(fact, OwnershipFact::Clone | OwnershipFact::Borrow) {
        externals.extend(crate::frame_collection_uses::declare_collection_copy(storage, span)?);
        if let Some(kind) = crate::frame_clone_uses::declare_copy_carrier(
            frame,
            storage.clone(),
            OwnedCloneKind::Value,
            span,
            externals,
        ) {
            effects.push(Callee {
                kind,
                span: span.clone(),
            });
        }
    }
    Ok(carrier)
}

/// A model loan is read through its referent; inferred Copy scalar loans similarly expose their scalar.
fn capture_referent(storage: &PlanType, explicit: bool) -> PlanType {
    match storage {
        PlanType::ModelRef(owner, name) | PlanType::ModelMutRef(owner, name) => PlanType::Model(*owner, name.clone()),
        PlanType::StringMutRef => PlanType::String,
        PlanType::ScalarRef(items) | PlanType::ScalarMutRef(items) if !explicit && items.len() == 1 => items[0].clone(),
        ty => ty.clone(),
    }
}

/// Lend each capture's selected evaluator carrier, declaring value copies in the enclosing frame.
pub(crate) fn declare_capture_storage(
    frame: &FrameSelection<'_>,
    locals: &[PlanType],
    placed: &BTreeMap<usize, PlanType>,
    site: &ClosureFrameFacts,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<Vec<PlanType>, String> {
    let mut sources = site.capture_sources.iter().peekable();
    let mut captures = Vec::with_capacity(site.captures.len());
    for (position, &local) in site.captures.iter().enumerate() {
        let binding = locals
            .get(local + 1)
            .ok_or("checked closure site has no local carrier")?;
        let carrier = if let Some(source) = sources.next_if(|source| source.position == position) {
            let storage = placed
                .get(&(source.source + 1))
                .or_else(|| locals.get(source.source + 1))
                .ok_or("checked capture source slot has no carrier")?;
            declare_capture(frame, source, binding, storage, intrinsics, span, externals, effects)?
        } else if site.shared_text.binary_search(&position).is_ok() {
            // Records published before typed capture sources carry the scalar binding and a shared text flag.
            if *binding != PlanType::String {
                return Err("checked closure site has an unresolved shared text carrier".into());
            }
            PlanType::StringRef
        } else {
            binding.clone()
        };
        let callable_loan = !site.consumes && matches!(carrier, PlanType::ClosureRef(_));
        if !callable_loan && !closure_capture_type(&carrier, site.consumes) {
            return Err(format!("unsupported Body IR closure capture {carrier:?}"));
        }
        captures.push(carrier);
    }
    Ok(captures)
}
