//! Close checked fields read from shared list, slice, and dictionary elements.

use incan_mir_plan_native::{Callee, EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{Body, Operand, PlaceElem, Rvalue, Statement, StatementKind};
use internal_models_native::namespace_nominal_records::{
    CheckedOperandAccess, CheckedTextInput, CloneReceiverStep, CollectionCallFacts, CollectionCallKind,
    NativeOperandFacts,
};

use crate::collections::collection_arguments;
use crate::frame_collection_uses::{close_field_path, selected_field_type};
use crate::function_frames::FrameSelection;
use crate::lists::list_element;
use crate::slice_inputs::viewed_list_shape;

/// Retain the ordered storage steps for a field after an index or a nested index.
pub(crate) fn checked_indexed_field(operand: &Operand) -> Option<Vec<CloneReceiverStep>> {
    let Operand::Place(read) = operand else { return None };
    let index_depth = read
        .place
        .projection
        .iter()
        .filter(|step| matches!(step, PlaceElem::Index(_)))
        .count();
    let supported = match read.place.projection.last() {
        Some(PlaceElem::Field { .. }) => index_depth > 0,
        Some(PlaceElem::Index(_)) => index_depth > 1,
        _ => false,
    };
    if !supported {
        return None;
    }
    crate::frame_clone_receiver::checked_projection(&read.place)
}

/// Retain a value read that has no enclosing call or constructor to carry its indexed field facts.
pub(crate) fn checked_indexed_value(body: &Body, statement: &Statement, polls: &[i64]) -> Option<CollectionCallFacts> {
    let (source, local, returned) = match &statement.kind {
        StatementKind::Assign {
            place,
            rvalue: Rvalue::Use(source),
        } => {
            let local = crate::nominal_frames::whole_slot(place)?;
            if polls.contains(&(crate::plan_indices::plan_index(local) + 1)) {
                return None;
            }
            (source, local, false)
        }
        StatementKind::Return {
            value: Some(source @ Operand::Place(read)),
        } if body.returned_view.is_none() => (source, read.place.local_id()?.index(), true),
        _ => return None,
    };
    let source = crate::frame_native_operands::checked_operand(0, source)?;
    if !matches!(source.access, CheckedOperandAccess::IndexedField { .. }) {
        return None;
    }
    Some(CollectionCallFacts {
        local,
        kind: CollectionCallKind::IndexedFieldValue { source, returned },
        start: statement.span.start,
        text_literal: None,
    })
}

/// Retain indexed fields materialized by a binary computation before its operator receives them.
pub(crate) fn visit_materialized_operands(statement: &Statement, mut retain: impl FnMut(CollectionCallFacts)) {
    let StatementKind::Assign {
        rvalue: Rvalue::BinaryOp(_, left, right),
        ..
    } = &statement.kind
    else {
        return;
    };
    for operand in [left, right] {
        let Some(input) = crate::frame_native_operands::checked_operand(0, operand) else {
            continue;
        };
        let CheckedTextInput::Local { slot, .. } = input.value else {
            continue;
        };
        if !matches!(input.access, CheckedOperandAccess::IndexedField { .. }) {
            continue;
        }
        retain(CollectionCallFacts {
            local: slot,
            kind: CollectionCallKind::IndexedOperand(input),
            start: statement.span.start,
            text_literal: None,
        });
    }
}

/// Close an ordinary assignment or return before selecting its shared lookups and final value materialization.
pub(crate) fn declare_indexed_value(
    frame: &FrameSelection<'_>,
    local: usize,
    operand: &NativeOperandFacts,
    returned: bool,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<(), String> {
    let expected = if returned {
        let ty = crate::type_parameters::substitute(
            &frame.body.return_type,
            &frame.body.type_parameters,
            frame.type_arguments,
        )?;
        let native = crate::layout_types::native_source_type(
            &frame.program.constructors,
            &frame.program.nominals,
            &frame.program.enums,
            frame.unions,
            &ty,
            intrinsics,
            frame.file,
        )?;
        crate::closures::return_representation(frame.body, native)?
    } else {
        selected_field_type(frame, local, &[], intrinsics)?
    };
    crate::frame_native_operands::declare_retained_operand(
        frame, operand, &expected, intrinsics, span, externals, effects,
    )
}

/// Borrow each indexed owner once, then declare the independent value taken from the final field, if any.
pub(crate) fn declare_indexed_field(
    frame: &FrameSelection<'_>,
    slot: usize,
    operand: &NativeOperandFacts,
    expected: &PlanType,
    borrowed: bool,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<Option<PlanType>, String> {
    let Some(field) = declare_indexed_access(frame, slot, operand, intrinsics, span, externals)? else {
        return Ok(None);
    };
    if !borrowed || !lends_field(&field, expected) {
        crate::frame_clone_receiver::declare_copy(frame, &field, span, externals, effects)?;
    }
    Ok(Some(field))
}

/// Declare an independent indexed value for an operation that needs the field's own storage.
pub(crate) fn declare_materialized_operand(
    frame: &FrameSelection<'_>,
    slot: usize,
    operand: &NativeOperandFacts,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<Option<PlanType>, String> {
    let field = declare_indexed_access(frame, slot, operand, intrinsics, span, externals)?;
    if let Some(field) = &field {
        crate::frame_clone_receiver::declare_copy(frame, field, span, externals, effects)?;
    }
    Ok(field)
}

/// Declare the shared index path once and lend the closed field or element type to its consumer.
fn declare_indexed_access(
    frame: &FrameSelection<'_>,
    slot: usize,
    operand: &NativeOperandFacts,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<Option<PlanType>, String> {
    let Some((field, indexes)) = resolve(frame, slot, &operand.indexed_field, intrinsics)? else {
        return Ok(None);
    };
    for (receiver, key) in indexes {
        crate::frame_projected_aliases::declare_shared_index(frame, &receiver, key, intrinsics, span, externals)?;
    }
    Ok(Some(field))
}

/// Whether the requested carrier can preserve the indexed field's shared loan.
fn lends_field(field: &PlanType, expected: &PlanType) -> bool {
    if *field == PlanType::String && *expected == PlanType::StrRef {
        return true;
    }
    if let PlanType::SliceRef(items) = expected {
        return crate::lists::list_shape(field)
            .is_some_and(|(leaf, depth)| items.as_slice() == [list_element(&leaf, depth)]);
    }
    crate::explicit_arguments::reference_contract(expected)
        .is_ok_and(|(referent, writable)| !writable && referent == *field)
}

/// Determine the final layout before publishing any lookups, as a value read selects its complete shared path.
fn resolve(
    frame: &FrameSelection<'_>,
    slot: usize,
    path: &[CloneReceiverStep],
    intrinsics: &[EnumDeclaration],
) -> Result<Option<(PlanType, Vec<(PlanType, CheckedTextInput)>)>, String> {
    let mut storage = selected_field_type(frame, slot, &[], intrinsics)?;
    let mut indexes = Vec::new();
    for step in path {
        storage = match step {
            CloneReceiverStep::Field(field) => {
                close_field_path(frame, storage, std::slice::from_ref(field), intrinsics)?
            }
            CloneReceiverStep::TupleField(slot) => crate::frame_clone_receiver::tuple_field_type(&storage, *slot)?,
            CloneReceiverStep::Index(key) => {
                let Some(element) = shared_index_type(&storage) else {
                    return Ok(None);
                };
                indexes.push((storage, *key));
                element
            }
        };
    }
    Ok((!indexes.is_empty()).then_some((storage, indexes)))
}

/// Select the immediate stored element of a supported shared list or dictionary index.
fn shared_index_type(storage: &PlanType) -> Option<PlanType> {
    if let Some((leaf, depth)) = viewed_list_shape(storage) {
        return Some(list_element(&leaf, depth));
    }
    let [key, value] = <[PlanType; 2]>::try_from(collection_arguments(storage)).ok()?;
    (!matches!(key, PlanType::Tuple(_) | PlanType::Unit)).then_some(value)
}
