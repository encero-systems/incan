//! Slot selection for a callable exposed through another compatible signature.

use super::{CallableParam, ParamKind};

use incan_lang::lang::callables::SlotShape;

pub(crate) use incan_lang::lang::callables::callable_slot_projection;

impl SlotShape for CallableParam {
    /// Return the checked caller-facing parameter role.
    fn kind(&self) -> ParamKind {
        self.kind
    }

    /// Borrow the checked parameter name irrespective of whether it accepts keywords.
    fn keyword_or_label(&self) -> Option<&str> {
        self.name()
    }

    /// A checked default permits omission without evaluating the default.
    fn omittable(&self) -> bool {
        self.has_default
    }
}

/// An existing positional adapter handles omissions at the end of a signature. Reordering or repacking needs a
/// forwarding body that has the checked source roles available.
pub(crate) fn projection_changes_layout(
    supplied: &[CallableParam],
    required: &[CallableParam],
    projection: &[usize],
) -> bool {
    projection
        .iter()
        .zip(required)
        .enumerate()
        .any(|(index, (slot, parameter))| {
            *slot != index || supplied[*slot].kind.is_fixed() != parameter.kind.is_fixed()
        })
        || supplied[required.len().min(supplied.len())..]
            .iter()
            .any(|param| !param.kind.is_fixed())
}
