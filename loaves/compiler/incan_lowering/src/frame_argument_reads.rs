//! Declare collection element preparation at the typed boundary that consumes or lends it.

use incan_mir_plan_native::{Callee, EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use internal_models_native::namespace_nominal_records::{
    CheckedOperandAccess, CheckedSequenceRead, CheckedTextInput, NativeOperandFacts, OwnedCloneKind,
};

use crate::collections::{collection_arguments, collection_reference};
use crate::frame_collection_uses::selected_field_type;
use crate::frame_runtime::FrameRuntimeCall;
use crate::frame_sequence_reads::declare_sequence_read;
use crate::function_frames::FrameSelection;
use crate::layout_types::shared_receiver_type;
use crate::lists::{list_element, list_shape};
use crate::operand_borrows::list_slice_declaration;
use crate::slice_inputs::{slice_element, slice_element_declaration, viewed_list_shape};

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
    let Some((leaf, depth)) = viewed_list_shape(&storage) else {
        return declare_argument_dictionary(
            frame, slot, input, access, storage, expected, intrinsics, span, externals,
        );
    };
    let lent_slice = slice_element(&storage).is_some();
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
            )?;
            return Ok(ArgumentRead::Owned(PlanType::List(leaf, depth)));
        }
        CheckedOperandAccess::Index { key, borrowed, .. } => {
            if borrowed && accepts_element_loan(expected, &element) {
                if !lent_slice {
                    externals.push(list_slice_declaration(
                        PlanType::ListRef(leaf, depth),
                        std::slice::from_ref(&element),
                        false,
                        span,
                    )?);
                }
                externals.push(slice_element_declaration(&element, span)?);
                return Ok(ArgumentRead::Shared(element));
            }
            CheckedSequenceRead::Index(key)
        }
        CheckedOperandAccess::Direct | CheckedOperandAccess::BytesLiteral { .. } => {
            return Ok(ArgumentRead::Unselected);
        }
    };
    declare_sequence_read(frame, slot, &input.fields, read, intrinsics, span, externals)?;
    if lent_slice
        && matches!(element, PlanType::Model(..) | PlanType::Enum(..))
        && let Some(kind) = crate::frame_clone_uses::declare_copy_carrier(
            frame,
            element.clone(),
            OwnedCloneKind::Value,
            span,
            externals,
        )
    {
        effects.push(Callee {
            kind,
            span: span.clone(),
        });
    }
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
) -> Result<ArgumentRead, String> {
    let (CheckedOperandAccess::Index { key, borrowed }, Ok([key_type, value])) =
        (access, <[PlanType; 2]>::try_from(collection_arguments(&storage)))
    else {
        return Ok(ArgumentRead::Unselected);
    };
    if borrowed && accepts_element_loan(expected, &value) {
        let (probe_type, probe) = if key_type == PlanType::String {
            declare_string_probe(frame, key, intrinsics, span, externals)?;
            (PlanType::NativeStr, PlanType::StrRef)
        } else {
            let probe = shared_receiver_type(key_type.clone())?;
            (key_type.clone(), probe)
        };
        externals.push(crate::display_projections::dictionary_element_declaration(
            collection_reference(&storage, false),
            key_type,
            probe_type,
            probe,
            value.clone(),
            false,
            span,
        )?);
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
    )?;
    Ok(ArgumentRead::Owned(value))
}

/// Select the String-to-str probe conversion only for text that is not already a literal or a native slice.
fn declare_string_probe(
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
