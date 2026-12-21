//! Declare the indexed or sliced storage selected by a checked collection cursor.

use incan_mir_plan_native::{Callee, EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{OwnershipFact, PlaceElem, PlaceOperand};
use internal_models_native::namespace_nominal_records::{
    CheckedOperandAccess, CheckedTextInput, CollectionCallKind, FrameFieldRead, NativeOperandFacts,
};

use crate::frame_collection_uses::{checked_collection_fields_in, selected_field_type};
use crate::function_frames::FrameSelection;

/// Retain the checked cursor's source projection before the item is polled.
pub(crate) fn checked_projected_cursor(read: &PlaceOperand, item: usize) -> Option<CollectionCallKind> {
    let slot = read.place.local_id()?.index();
    let writable = read.fact == OwnershipFact::MutBorrow;
    let (access, fields, indexed_field) = match read.place.projection.split_last()? {
        (PlaceElem::Slice { .. }, prefix) if !writable => match checked_collection_fields_in(prefix) {
            Some(fields) => (CheckedOperandAccess::Slice, fields, Vec::new()),
            None => (
                CheckedOperandAccess::Slice,
                Vec::new(),
                crate::frame_indexed_fields::checked_sliced_path(0, read)?.indexed_field,
            ),
        },
        _ => {
            let path = crate::frame_clone_receiver::checked_projection(&read.place)?;
            if !path.iter().any(|step| step.index_input().is_some()) {
                return None;
            }
            (CheckedOperandAccess::IndexedField { borrowed: true }, Vec::new(), path)
        }
    };
    Some(CollectionCallKind::ProjectedCursor {
        source: NativeOperandFacts {
            parameter: 0,
            value: CheckedTextInput::Local { slot, clone: false },
            fields,
            access,
            indexed_field,
            payload_steps: Vec::new(),
        },
        item,
        writable,
    })
}

/// Retain a cursor that lends a whole collection, or its field, exclusively because the loop changes its items.
pub(crate) fn checked_writable_cursor(slot: usize, fields: Vec<FrameFieldRead>, item: usize) -> CollectionCallKind {
    CollectionCallKind::ProjectedCursor {
        source: NativeOperandFacts {
            parameter: 0,
            value: CheckedTextInput::Local { slot, clone: false },
            fields,
            access: CheckedOperandAccess::Direct,
            indexed_field: Vec::new(),
            payload_steps: Vec::new(),
        },
        item,
        writable: true,
    }
}

/// Declare how a cursor prepares its selected storage, handing its concrete type to the ordinary poll.
#[allow(clippy::too_many_arguments)] // The retained selection supplies both the public ABI and injected requirements.
pub(crate) fn declare_projected_cursor(
    frame: &FrameSelection<'_>,
    slot: usize,
    source: &NativeOperandFacts,
    writable: bool,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<Option<PlanType>, String> {
    if source.access == CheckedOperandAccess::Direct {
        return selected_field_type(frame, slot, &source.fields, intrinsics).map(Some);
    }
    if source.access == CheckedOperandAccess::Slice && !source.indexed_field.is_empty() {
        // The source operand's own read declares the indexed path and the copied slice the cursor polls.
        return crate::frame_indexed_fields::sliced_path_type(frame, slot, source, intrinsics);
    }
    if source.access == CheckedOperandAccess::Slice {
        let container = selected_field_type(frame, slot, &source.fields, intrinsics)?;
        return Ok(crate::slice_inputs::viewed_list_shape(&container).map(|(leaf, depth)| PlanType::List(leaf, depth)));
    }
    crate::frame_indexed_fields::declare_indexed_cursor(
        frame, slot, source, writable, intrinsics, span, externals, effects,
    )
}
