//! Slot selection for a callable exposed through another compatible signature.

use super::{CallableParam, ParamKind};

/// Map each caller slot to a slot of the supplied callable. Several positional slots can select a single rest pack.
/// The returned map preserves caller order; the adapter assembles it into the supplier's declaration order. A local
/// partial's preset is overridden only by name, so a positional slot selects the partial's next slot that is not a
/// preset, as a call through the partial binds it.
pub(crate) fn callable_slot_projection(supplied: &[CallableParam], required: &[CallableParam]) -> Option<Vec<usize>> {
    let mut fixed_positions = supplied
        .iter()
        .enumerate()
        .filter(|(_, param)| param.kind.accepts_position() && !param.is_partial_preset);
    let rest_positional = supplied
        .iter()
        .position(|param| param.kind == ParamKind::RestPositional);
    let rest_keyword = supplied.iter().position(|param| param.kind == ParamKind::RestKeyword);
    let open_keywords = required.iter().any(|slot| slot.kind == ParamKind::RestKeyword);
    let mut bound = vec![false; supplied.len()];
    let mut projection = Vec::with_capacity(required.len());
    for expected in required {
        let slot = match expected.kind {
            ParamKind::Normal | ParamKind::PositionalOnly => {
                fixed_positions.next().map(|(index, _)| index).or(rest_positional)?
            }
            ParamKind::KeywordOnly => supplied.iter().position(|actual| {
                actual.kind.accepts_keyword() && actual.name().is_some() && actual.name() == expected.name()
            })?,
            ParamKind::RestPositional if fixed_positions.next().is_none() => rest_positional?,
            ParamKind::RestPositional => return None,
            ParamKind::RestKeyword => rest_keyword?,
        };
        let actual = &supplied[slot];
        if expected.kind.is_fixed() {
            let keyword = expected.name().filter(|_| expected.kind.accepts_keyword());
            if let Some(name) = keyword {
                if !actual.kind.accepts_keyword() || actual.name() != Some(name) {
                    return None;
                }
            } else if open_keywords && actual.kind.accepts_keyword() && actual.name().is_some() {
                return None;
            }
            if expected.has_default && !actual.has_default {
                return None;
            }
        }
        if actual.kind.is_fixed() && bound[slot] {
            return None;
        }
        bound[slot] = true;
        projection.push(slot);
    }
    if supplied
        .iter()
        .zip(bound)
        .any(|(param, bound)| !bound && param.kind.is_fixed() && !param.has_default)
    {
        return None;
    }
    Some(projection)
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
