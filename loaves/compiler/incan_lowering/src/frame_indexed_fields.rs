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

/// Retain the indexed storage selected by a computation or its match scrutinee.
pub(crate) fn visit_materialized_operands(statement: &Statement, mut retain: impl FnMut(CollectionCallFacts)) {
    let mut visit = |operand, matched| {
        let Some(input) = crate::frame_native_operands::checked_operand(0, operand) else {
            return;
        };
        let CheckedTextInput::Local { slot, .. } = input.value else {
            return;
        };
        if !matches!(input.access, CheckedOperandAccess::IndexedField { .. }) {
            return;
        }
        retain(CollectionCallFacts {
            local: slot,
            kind: if matched {
                CollectionCallKind::IndexedMatch(input)
            } else {
                CollectionCallKind::IndexedOperand(input)
            },
            start: statement.span.start,
            text_literal: None,
        });
    };
    if let StatementKind::Assign { rvalue, .. } = &statement.kind {
        match rvalue {
            Rvalue::BinaryOp(_, left, right) => {
                visit(left, false);
                visit(right, false);
            }
            Rvalue::Match { scrutinee, arms, .. }
                if !arms.iter().any(|arm| crate::patterns::binds_in_place(&arm.pattern)) =>
            {
                visit(scrutinee, true);
            }
            _ => {}
        }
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

/// Follow the checked borrow or copy route for an indexed projection used at a typed boundary.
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
    declare_indexed_access(
        frame,
        slot,
        operand,
        if borrowed {
            IndexedUse::Argument(expected)
        } else {
            IndexedUse::Value
        },
        intrinsics,
        span,
        externals,
        effects,
    )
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
    declare_indexed_access(
        frame,
        slot,
        operand,
        IndexedUse::Value,
        intrinsics,
        span,
        externals,
        effects,
    )
}

/// A match lends a list path where possible and otherwise observes the same owned value as native lowering.
pub(crate) fn declare_indexed_match(
    frame: &FrameSelection<'_>,
    slot: usize,
    operand: &NativeOperandFacts,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<(), String> {
    let copies = matches!(operand.value, CheckedTextInput::Local { clone: true, .. })
        && matches!(operand.access, CheckedOperandAccess::IndexedField { borrowed: false });
    let usage = if copies { IndexedUse::Value } else { IndexedUse::Match };
    declare_indexed_access(frame, slot, operand, usage, intrinsics, span, externals, effects)?;
    Ok(())
}

/// The native consumer chooses whether an indexed path can keep its source loan.
enum IndexedUse<'a> {
    Value,
    Argument(&'a PlanType),
    Match,
}

/// Match the emitter's shared field projection, explicit loan, or stepwise owned element read.
#[allow(clippy::too_many_arguments)] // A single path grants both its ABI and its injected copy requirements.
fn declare_indexed_access(
    frame: &FrameSelection<'_>,
    slot: usize,
    operand: &NativeOperandFacts,
    usage: IndexedUse<'_>,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<Option<PlanType>, String> {
    let Some((field, steps)) = resolve(frame, slot, &operand.indexed_field, intrinsics)? else {
        return Ok(None);
    };
    let lends = match usage {
        IndexedUse::Value => false,
        IndexedUse::Argument(expected) => lends_field(&field, expected),
        IndexedUse::Match => steps.iter().all(|step| match step {
            IndexedStep::Index(receiver, _) => viewed_list_shape(receiver).is_some(),
            IndexedStep::Field(_) => true,
        }),
    };
    let viewed_field = matches!(
        operand.indexed_field.last(),
        Some(CloneReceiverStep::Field(_) | CloneReceiverStep::TupleField(_))
    );
    let shared = lends || viewed_field;
    for step in steps {
        match step {
            IndexedStep::Index(receiver, key) if shared => {
                crate::frame_projected_aliases::declare_shared_index(
                    frame, &receiver, key, intrinsics, span, externals,
                )?;
            }
            IndexedStep::Index(receiver, key) => {
                declare_owned_index(frame, receiver, key, intrinsics, span, externals, effects)?;
            }
            IndexedStep::Field(ty) if !shared => {
                crate::frame_clone_receiver::declare_copy(frame, &ty, span, externals, effects)?;
            }
            IndexedStep::Field(_) => {}
        }
    }
    if viewed_field && !lends {
        crate::frame_clone_receiver::declare_copy(frame, &field, span, externals, effects)?;
    }
    Ok(Some(field))
}

/// Declare the ordinary value read from a list, a slice, or a dictionary without borrowing an intermediate owner.
fn declare_owned_index(
    frame: &FrameSelection<'_>,
    receiver: PlanType,
    key: CheckedTextInput,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<(), String> {
    if let Some(element) = crate::slice_inputs::slice_element(&receiver) {
        crate::frame_sequence_reads::declare_owned_slice_element(frame, &element, span, externals, effects)?;
    } else if let Some((leaf, depth)) = crate::lists::list_shape(&receiver) {
        let element = list_element(&leaf, depth);
        externals.push(crate::hashed_collections::CollectionPoll::Item(element).declare(&receiver, span)?);
    } else {
        crate::frame_sequence_reads::declare_dictionary_read(frame, receiver, key, intrinsics, span, externals)?;
    }
    Ok(())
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

/// Physical storage traversed by an indexed value read.
enum IndexedStep {
    /// One container and its written index.
    Index(PlanType, CheckedTextInput),
    /// The closed storage reached by a structural field.
    Field(PlanType),
}

/// Determine the full layout first so no producer claims an unsupported prefix.
fn resolve(
    frame: &FrameSelection<'_>,
    slot: usize,
    path: &[CloneReceiverStep],
    intrinsics: &[EnumDeclaration],
) -> Result<Option<(PlanType, Vec<IndexedStep>)>, String> {
    let mut storage = selected_field_type(frame, slot, &[], intrinsics)?;
    let mut steps = Vec::new();
    let mut indexed = false;
    for step in path {
        let selected = match step {
            CloneReceiverStep::Index(key) => {
                let Some(element) = indexed_element_type(&storage) else {
                    return Ok(None);
                };
                steps.push(IndexedStep::Index(storage, *key));
                storage = element;
                indexed = true;
                continue;
            }
            CloneReceiverStep::Field(field) => {
                close_field_path(frame, storage, std::slice::from_ref(field), intrinsics)?
            }
            CloneReceiverStep::TupleField(slot) => crate::frame_clone_receiver::tuple_field_type(&storage, *slot)?,
        };
        steps.push(IndexedStep::Field(selected.clone()));
        storage = selected;
    }
    Ok(indexed.then_some((storage, steps)))
}

/// Select the immediate stored element of a supported shared list or dictionary index.
pub(crate) fn indexed_element_type(storage: &PlanType) -> Option<PlanType> {
    if let Some((leaf, depth)) = viewed_list_shape(storage) {
        return Some(list_element(&leaf, depth));
    }
    let [key, value] = <[PlanType; 2]>::try_from(collection_arguments(storage)).ok()?;
    (!matches!(key, PlanType::Tuple(_) | PlanType::Unit)).then_some(value)
}
