//! Scalar protocol slots and conversion requirements shared by preparation and lowering.

use incan_lang::lang::stdlib::stored_value as slots;
use incan_mir_plan_native::{ListLeaf, PlanType};
use incan_semantics_core::IncanType;

use crate::numerics::numeric_carrier;
use crate::stored_model::StoredCallback;

/// The codec callback and exact scalar representation at the stored boundary.
pub(super) struct StoredScalar {
    pub(super) callback: StoredCallback<'static>,
    pub(super) native: PlanType,
    pub(super) decimal: Option<(u8, u8)>,
    pub(super) range_error: Option<StoredCallback<'static>>,
}

impl StoredScalar {
    /// Select a supported checked scalar and identify the Source range branch before lowering its casts.
    pub(super) fn select(ty: &IncanType, native: &PlanType) -> Result<Self, String> {
        let (member, carrier, decimal) = match (ty, native) {
            (IncanType::Decimal { precision, scale }, _) => {
                (slots::DECIMAL, PlanType::Decimal, Some((*precision, *scale)))
            }
            (_, PlanType::Unit) => (slots::NONE, PlanType::Unit, None),
            (_, PlanType::Bool) => (slots::BOOL, PlanType::Bool, None),
            (_, PlanType::String | PlanType::FrozenStr) => (slots::STR, native.clone(), None),
            (_, PlanType::List(ListLeaf::U8, 1) | PlanType::FrozenBytes) => (slots::BYTES, native.clone(), None),
            (_, PlanType::U128) => (slots::UNSIGNED, PlanType::U128, None),
            (_, PlanType::Float | PlanType::F32 | PlanType::F64) => (slots::FLOAT, PlanType::Float, None),
            (_, native) if numeric_carrier(native) => (slots::INTEGER, PlanType::I128, None),
            _ => return Err(format!("stored scalar protocol is unavailable for {ty}")),
        };
        Ok(Self {
            callback: StoredCallback::plain(member),
            range_error: (decimal.is_some() || carrier != *native).then(|| StoredCallback::plain(slots::NUMERIC_RANGE)),
            native: carrier,
            decimal,
        })
    }
}
