//! Borrowed scalars and callable owners read through their actual storage.

use incan_mir_plan_native::{Local, Place, PlanType, Projection};

use crate::numerics::numeric_carrier;
use crate::plan_indices::table_position;

/// Read a borrowed Copy scalar or owned callable through its storage without taking ownership of the referent.
pub fn scalar_storage_place(locals: &[Local], reference_values: &[i64], source: Place) -> Result<Place, String> {
    if source.projection != Projection::Whole || reference_values.contains(&source.local) {
        return Ok(source);
    }
    if let Some(referent) = implicit_scalar_referent(&locals[table_position(source.local)].ty)? {
        return Ok(Place {
            local: source.local,
            projection: Projection::Deref(referent.clone()),
            span: source.span,
        });
    }
    Ok(source)
}

/// Lend the value seen through an implicit scalar reference, after the caller has ruled out explicit reference values.
/// A `mut` parameter of a frozen collection, function pointer or type token writes through its exclusive reference.
pub(crate) fn implicit_scalar_referent(ty: &PlanType) -> Result<Option<&PlanType>, String> {
    let (PlanType::ScalarRef(elements) | PlanType::ScalarMutRef(elements)) = ty else {
        return Ok(None);
    };
    let [referent] = elements.as_slice() else {
        return Err("invalid Body IR scalar reference storage arity".into());
    };
    Ok((numeric_carrier(referent)
        || matches!(
            referent,
            PlanType::Bool
                | PlanType::Unit
                | PlanType::Decimal
                | PlanType::FrozenStr
                | PlanType::FrozenBytes
                | PlanType::StaticText
                | PlanType::StaticBytes
                | PlanType::Closure(_)
                | PlanType::BorrowingClosure(_)
                | PlanType::ExclusiveClosure(_)
        )
        || (matches!(ty, PlanType::ScalarMutRef(_))
            && matches!(
                referent,
                PlanType::FrozenCollection(..) | PlanType::FunctionPointer(_) | PlanType::TypeToken(_)
            )))
    .then_some(referent))
}
