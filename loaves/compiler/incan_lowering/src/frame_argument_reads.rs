//! Declare collection element preparation at the typed boundary that consumes or lends it.

use incan_mir_plan_native::{Callee, EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use internal_models_native::namespace_nominal_records::{
    CheckedOperandAccess, CheckedSequenceRead, CheckedTextInput, NativeOperandFacts,
};

use crate::collections::collection_arguments;
use crate::frame_collection_uses::selected_field_type;
use crate::frame_runtime::FrameRuntimeCall;
use crate::frame_sequence_reads::declare_sequence_read;
use crate::function_frames::FrameSelection;
use crate::layout_types::shared_receiver_type;
use crate::lists::{list_element, list_shape};
use crate::slice_inputs::viewed_list_shape;

/// The carrier the projected argument gives to its boundary after preparing its storage.
pub(crate) enum ArgumentRead {
    /// A newly materialized value still follows the destination's ordinary conversion.
    Owned(PlanType),
    /// The accessor already lends the selected value without creating an owner.
    Shared(PlanType),
    /// This projection is not a vector or dictionary read.
    Unselected,
}

/// Close the receiver ABI before selecting the checked argument's owned read or indexed loan.
pub(crate) fn declare_argument_read(
    frame: &FrameSelection<'_>,
    slot: usize,
    input: &NativeOperandFacts,
    access: CheckedOperandAccess,
    expected: &PlanType,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<ArgumentRead, String> {
    let storage = selected_field_type(frame, slot, &input.fields, intrinsics)?;
    if matches!(access, CheckedOperandAccess::Index { .. })
        && matches!(&storage, PlanType::FrozenCollection(name, _) if name == "FrozenList")
    {
        let selection = crate::frame_sequence_reads::declare_frozen_list_index(storage, span, externals, effects)?;
        return Ok(ArgumentRead::Owned(selection));
    }
    if let CheckedOperandAccess::Index { key, .. } = access
        && matches!(&storage, PlanType::FrozenCollection(name, _) if name == "FrozenDict")
    {
        let selection = crate::frame_sequence_reads::declare_frozen_dictionary_index(
            frame, &storage, key, intrinsics, span, externals, effects,
        )?;
        return Ok(selection.map_or(ArgumentRead::Unselected, ArgumentRead::Owned));
    }
    let Some((leaf, depth)) = viewed_list_shape(&storage) else {
        return declare_argument_dictionary(
            frame, slot, input, access, storage, expected, intrinsics, span, externals, effects,
        );
    };
    let element = list_element(&leaf, depth);
    let read = match access {
        CheckedOperandAccess::Slice => {
            declare_sequence_read(
                frame,
                slot,
                &input.fields,
                CheckedSequenceRead::Slice,
                intrinsics,
                span,
                externals,
                effects,
            )?;
            return Ok(ArgumentRead::Owned(PlanType::List(leaf, depth)));
        }
        CheckedOperandAccess::Index { key, borrowed, .. } => {
            if borrowed && accepts_element_loan(expected, &element) {
                crate::frame_projected_aliases::declare_shared_index(
                    frame, &storage, key, intrinsics, span, externals,
                )?;
                return Ok(ArgumentRead::Shared(element));
            }
            CheckedSequenceRead::Index(key)
        }
        CheckedOperandAccess::Direct
        | CheckedOperandAccess::BytesLiteral { .. }
        | CheckedOperandAccess::Payload
        | CheckedOperandAccess::IndexedField { .. } => {
            return Ok(ArgumentRead::Unselected);
        }
    };
    declare_sequence_read(frame, slot, &input.fields, read, intrinsics, span, externals, effects)?;
    Ok(ArgumentRead::Owned(element))
}

/// Whether the boundary can use the same element's shared carrier after a bounds-checked lookup.
fn accepts_element_loan(expected: &PlanType, element: &PlanType) -> bool {
    if *element == PlanType::String && matches!(expected, PlanType::StringRef | PlanType::StrRef) {
        return true;
    }
    if let PlanType::SliceRef(items) = expected
        && let Some((leaf, depth)) = list_shape(element)
    {
        return items.as_slice() == [list_element(&leaf, depth)];
    }
    if matches!(expected, PlanType::ListRef(..)) {
        return crate::explicit_arguments::reference_contract(expected).is_ok_and(|(referent, _)| referent == *element);
    }
    matches!(
        expected,
        PlanType::ModelRef(..) | PlanType::EnumRef(..) | PlanType::TupleRef(_)
    ) && shared_receiver_type(element.clone()).is_ok_and(|carrier| carrier == *expected)
}

/// Retain a selected dictionary value or the runtime's owned lookup through the checked key carrier.
fn declare_argument_dictionary(
    frame: &FrameSelection<'_>,
    slot: usize,
    input: &NativeOperandFacts,
    access: CheckedOperandAccess,
    storage: PlanType,
    expected: &PlanType,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<ArgumentRead, String> {
    let (CheckedOperandAccess::Index { key, borrowed }, Ok([_, value])) =
        (access, <[PlanType; 2]>::try_from(collection_arguments(&storage)))
    else {
        return Ok(ArgumentRead::Unselected);
    };
    if borrowed && accepts_element_loan(expected, &value) {
        crate::frame_projected_aliases::declare_shared_index(frame, &storage, key, intrinsics, span, externals)?;
        return Ok(ArgumentRead::Shared(value));
    }
    declare_sequence_read(
        frame,
        slot,
        &input.fields,
        CheckedSequenceRead::Index(key),
        intrinsics,
        span,
        externals,
        effects,
    )?;
    Ok(ArgumentRead::Owned(value))
}

/// Select the String-to-str probe conversion only for text that is not already a literal or a native slice.
pub(crate) fn declare_string_probe(
    frame: &FrameSelection<'_>,
    key: CheckedTextInput,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<(), String> {
    match key {
        CheckedTextInput::Literal => return Ok(()),
        CheckedTextInput::Frozen => externals.push(FrameRuntimeCall::ConcatText.declare(span)),
        CheckedTextInput::Local { slot, .. } => {
            let source = selected_field_type(frame, slot, &[], intrinsics)?;
            if source == PlanType::StrRef {
                return Ok(());
            }
            if source == PlanType::FrozenStr
                && let Some(formatter) = crate::frame_runtime::ScalarFormatter::for_type(&source)
            {
                externals.push(formatter.declare(span));
            }
        }
        CheckedTextInput::Other => return Ok(()),
    }
    externals.push(crate::operand_borrows::string_slice_declaration(span));
    Ok(())
}
