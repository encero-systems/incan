//! Select the native storage and loan of each value a closure captures.

use incan_mir_plan_native::PlanType;
use incan_semantics_core::body_ir::OwnershipFact;

use crate::closures::reference_capture;
use crate::collections::{collection_owned, is_collection};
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
