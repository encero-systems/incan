//! Close checked fields read from shared list, slice, and dictionary elements.

use incan_mir_plan_native::{Callee, EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{
    Body, FormatStyle, Operand, OwnershipFact, Place, PlaceElem, PlaceOperand, Rvalue, Statement, StatementKind,
};
use internal_models_native::namespace_nominal_records::{
    CheckedOperandAccess, CheckedSequenceRead, CheckedTextInput, CloneReceiverStep, CollectionCallFacts,
    CollectionCallKind, FrameFormatFacts, NativeOperandFacts,
};

use crate::collections::collection_arguments;
use crate::frame_collection_uses::{close_field_path, selected_field_type};
use crate::function_frames::FrameSelection;
use crate::lists::list_element;
use crate::slice_inputs::viewed_list_shape;

/// Retain the ordered storage steps for a field after an index or a nested index.
pub(crate) fn checked_indexed_field(operand: &Operand) -> Option<Vec<CloneReceiverStep>> {
    let Operand::Place(read) = operand else { return None };
    checked_indexed_path(&read.place)
}

/// Retain a method receiver's element path even when checked ownership requires an exclusive loan.
pub(crate) fn checked_indexed_method_receiver(operand: &Operand) -> Option<NativeOperandFacts> {
    let Operand::Place(read) = operand else { return None };
    if !matches!(
        read.fact,
        incan_semantics_core::body_ir::OwnershipFact::Borrow | incan_semantics_core::body_ir::OwnershipFact::MutBorrow
    ) {
        return None;
    }
    let local = read.place.local_id()?.index();
    let steps = crate::frame_clone_receiver::checked_projection(&read.place)?;
    if !steps.iter().any(|step| step.index_input().is_some()) {
        return None;
    }
    Some(NativeOperandFacts {
        parameter: 0,
        value: CheckedTextInput::Local {
            slot: local,
            clone: false,
        },
        fields: Vec::new(),
        access: CheckedOperandAccess::IndexedField { borrowed: true },
        indexed_field: steps,
        payload_steps: Vec::new(),
    })
}

/// Retain canonical fields and the evaluated keys of a path beyond one ordinary index.
fn checked_indexed_path(place: &Place) -> Option<Vec<CloneReceiverStep>> {
    let index_depth = place
        .projection
        .iter()
        .filter(|step| matches!(step, PlaceElem::Index(_)))
        .count();
    let supported = match place.projection.last() {
        Some(PlaceElem::Field { .. }) => index_depth > 0,
        Some(PlaceElem::Index(_)) => index_depth > 1,
        _ => false,
    };
    if !supported {
        return None;
    }
    crate::frame_clone_receiver::checked_projection(place)
}

/// Retain a checked replacement and the indexed destination whose owner is reborrowed after it.
pub(crate) fn checked_indexed_assignment(statement: &Statement) -> Option<CollectionCallFacts> {
    let StatementKind::Assign { place, rvalue } = &statement.kind else {
        return None;
    };
    let local = place.local_id()?.index();
    let path = checked_indexed_path(place)?;
    let target = NativeOperandFacts {
        parameter: 0,
        value: CheckedTextInput::Local {
            slot: local,
            clone: false,
        },
        fields: Vec::new(),
        access: CheckedOperandAccess::IndexedField { borrowed: false },
        indexed_field: path,
        payload_steps: Vec::new(),
    };
    let value = match rvalue {
        Rvalue::Use(input) => crate::frame_native_operands::checked_operand(1, input),
        _ => None,
    };
    Some(CollectionCallFacts {
        local,
        kind: CollectionCallKind::IndexedAssignment(std::iter::once(target).chain(value).collect()),
        start: statement.span.start,
        text_literal: None,
    })
}

/// Declare the replacement before the mutable path, matching the checked indexed assignment order.
pub(crate) fn declare_indexed_assignment(
    frame: &FrameSelection<'_>,
    slot: usize,
    inputs: &[NativeOperandFacts],
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<(), String> {
    let (target, replacement) = match inputs {
        [target] => (target, None),
        [target, replacement] => (target, Some(replacement)),
        _ => return Err("checked indexed assignment lost its destination".into()),
    };
    let Some((selected, mut steps)) = resolve(frame, slot, &target.indexed_field, intrinsics)? else {
        return Ok(());
    };
    if let Some(replacement) = replacement {
        crate::frame_native_operands::declare_retained_operand(
            frame,
            replacement,
            &selected,
            intrinsics,
            span,
            externals,
            effects,
        )?;
    }
    let store = if matches!(steps.last(), Some(IndexedStep::Index(..))) {
        steps.pop()
    } else {
        None
    };
    if let Some(IndexedStep::Index(storage, key)) = &store
        && let Ok([key_type, _]) = <[PlanType; 2]>::try_from(collection_arguments(storage))
    {
        externals.extend(crate::frame_collection_uses::declare_text_input(
            frame, *key, &key_type, intrinsics, span,
        )?);
    }
    declare_exclusive_path(frame, steps, intrinsics, span, externals)?;
    if let Some(IndexedStep::Index(storage, _)) = store {
        if let Some((leaf, depth)) = crate::lists::list_shape(&storage) {
            externals.push(crate::list_methods::set_list_declaration(leaf, depth, span));
        } else {
            externals.push(crate::collections::collection_insert_declaration(&storage, span)?);
        }
    }
    Ok(())
}

/// Close the receiver carrier before selecting an indexed method's exact checked declaration.
pub(crate) fn indexed_method_owner(
    frame: &FrameSelection<'_>,
    slot: usize,
    operand: &NativeOperandFacts,
    intrinsics: &[EnumDeclaration],
) -> Result<PlanType, String> {
    resolve(frame, slot, &operand.indexed_field, intrinsics)?
        .map(|(owner, _)| owner)
        .ok_or_else(|| "checked indexed method receiver lost its element type".into())
}

/// Declare the mutable access chosen by the selected receiver, or its checked shared access.
#[allow(clippy::too_many_arguments)] // The selected source method determines both loan permissions.
pub(crate) fn declare_indexed_method_receiver(
    frame: &FrameSelection<'_>,
    slot: usize,
    operand: &NativeOperandFacts,
    writable: bool,
    compiled: bool,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<(), String> {
    if writable {
        if let Some((_, steps)) = resolve(frame, slot, &operand.indexed_field, intrinsics)? {
            declare_exclusive_path(frame, steps, intrinsics, span, externals)?;
        }
    } else {
        let usage = if compiled {
            IndexedUse::Value
        } else {
            IndexedUse::Method
        };
        declare_indexed_access(frame, slot, operand, usage, intrinsics, span, externals, effects)?;
    }
    Ok(())
}

/// Reborrow each indexed owner before projecting its field or proceeding to the next index.
fn declare_exclusive_path(
    frame: &FrameSelection<'_>,
    steps: Vec<IndexedStep>,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<(), String> {
    for step in steps {
        if let IndexedStep::Index(storage, key) = step {
            crate::frame_projected_aliases::declare_exclusive_index(frame, &storage, key, intrinsics, span, externals)?;
        }
    }
    Ok(())
}

/// Retain the path that a slice of a stored entry reads, such as `rows[key][1:]`. A slice reached through fields alone
/// keeps its ordinary sequence read.
pub(crate) fn checked_sliced_path(parameter: usize, read: &PlaceOperand) -> Option<NativeOperandFacts> {
    if matches!(read.fact, OwnershipFact::MutBorrow | OwnershipFact::Unknown) {
        return None;
    }
    let (PlaceElem::Slice { .. }, prefix) = read.place.projection.split_last()? else {
        return None;
    };
    let path = crate::frame_clone_receiver::checked_steps(prefix)?;
    if !path.iter().any(|step| step.index_input().is_some()) {
        return None;
    }
    Some(NativeOperandFacts {
        parameter,
        value: CheckedTextInput::Local {
            slot: read.place.local_id()?.index(),
            clone: false,
        },
        fields: Vec::new(),
        access: CheckedOperandAccess::Slice,
        indexed_field: path,
        payload_steps: Vec::new(),
    })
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
    match &statement.kind {
        StatementKind::Assign {
            rvalue: Rvalue::BinaryOp(_, left, right),
            ..
        } => {
            visit(left, false);
            visit(right, false);
        }
        StatementKind::Assign {
            rvalue: Rvalue::Match { scrutinee, arms, .. },
            ..
        } if !arms.iter().any(|arm| crate::patterns::binds_in_place(&arm.pattern)) => {
            visit(scrutinee, true);
        }
        StatementKind::TryPropagate { operand, .. } => visit(operand, false),
        StatementKind::Call {
            callee: incan_semantics_core::body_ir::Callee::Helper(incan_semantics_core::body_ir::HelperOp::ListConcat),
            args,
            ..
        } => {
            for value in args.iter().filter_map(|argument| argument.as_one()) {
                visit(value, false);
            }
        }
        StatementKind::Call { callee, args, .. } => {
            for value in crate::frame_resize::checked_numeric_operands(callee, args)
                .iter()
                .filter_map(|arg| arg.as_one())
            {
                visit(value, false);
            }
        }
        _ => {}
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

/// Declare one indexed comparison operand: a shared read lends text and stored collections in place, as the emitter's
/// comparison does, and any other read takes the field's value.
#[allow(clippy::too_many_arguments)] // A single path grants both its ABI and its injected copy requirements.
pub(crate) fn declare_compared_field(
    frame: &FrameSelection<'_>,
    slot: usize,
    operand: &NativeOperandFacts,
    borrowed: bool,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<Option<PlanType>, String> {
    let usage = if borrowed {
        IndexedUse::Compared
    } else {
        IndexedUse::Value
    };
    declare_indexed_access(frame, slot, operand, usage, intrinsics, span, externals, effects)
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
    if operand.access == CheckedOperandAccess::Slice {
        return declare_sliced_path(frame, slot, operand, intrinsics, span, externals, effects);
    }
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

/// Declare a slice copied out of an indexed path. When every index reads stored list, slice or dictionary storage, the
/// slice copies its selection through a loan of the stored entry, as native lowering does; otherwise each index first
/// reads an owned element. Returns the copied sequence's carrier.
#[allow(clippy::too_many_arguments)] // One retained path yields both its carrier and acquisition effects.
fn declare_sliced_path(
    frame: &FrameSelection<'_>,
    slot: usize,
    operand: &NativeOperandFacts,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<Option<PlanType>, String> {
    let Some((storage, steps)) = resolve(frame, slot, &operand.indexed_field, intrinsics)? else {
        return Ok(None);
    };
    let lent = steps.iter().all(|step| match step {
        IndexedStep::Index(receiver, _) => crate::element_borrows::shares_index_storage(receiver, true),
        IndexedStep::Field(_) => true,
    });
    let mut through_index = false;
    for step in steps {
        match step {
            IndexedStep::Index(receiver, key) if lent => {
                crate::frame_projected_aliases::declare_shared_index(
                    frame, &receiver, key, intrinsics, span, externals,
                )?;
            }
            IndexedStep::Index(receiver, key) => {
                declare_owned_index(frame, receiver, key, intrinsics, span, externals, effects)?;
                through_index = true;
            }
            IndexedStep::Field(ty) if through_index => {
                crate::frame_clone_receiver::declare_copy(frame, &ty, span, externals, effects)?;
            }
            IndexedStep::Field(_) => {}
        }
    }
    let copied = crate::element_places::slice_result_type(&storage)?;
    crate::frame_sequence_reads::declare_sequence_storage(
        frame,
        storage,
        CheckedSequenceRead::Slice,
        intrinsics,
        span,
        externals,
        effects,
    )?;
    Ok(Some(copied))
}

/// The carrier a slice of an indexed path copies, for a consumer whose operand read declares the path itself.
pub(crate) fn sliced_path_type(
    frame: &FrameSelection<'_>,
    slot: usize,
    operand: &NativeOperandFacts,
    intrinsics: &[EnumDeclaration],
) -> Result<Option<PlanType>, String> {
    let Some((storage, _)) = resolve(frame, slot, &operand.indexed_field, intrinsics)? else {
        return Ok(None);
    };
    crate::element_places::slice_result_type(&storage).map(Some)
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
    let usage = if copies {
        IndexedUse::Value
    } else {
        IndexedUse::SharedListPath
    };
    declare_indexed_access(frame, slot, operand, usage, intrinsics, span, externals, effects)?;
    Ok(())
}

/// The native consumer chooses whether an indexed path can keep its source loan.
enum IndexedUse<'a> {
    Value,
    Argument(&'a PlanType),
    /// A comparison operand: text and stored collections compare through the shared element path.
    Compared,
    SharedListPath,
    Method,
    HashedMethod,
}

/// Declare the shared indexed receiver used by a membership probe or a hashed collection method.
pub(crate) fn declare_indexed_shared_collection_receiver(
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
        IndexedUse::HashedMethod,
        intrinsics,
        span,
        externals,
        effects,
    )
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
        IndexedUse::Compared if field == PlanType::String => true,
        IndexedUse::Compared => {
            (crate::lists::is_owned_list(&field) || crate::collections::is_owned_collection(&field))
                && steps.iter().all(|step| match step {
                    IndexedStep::Index(receiver, _) => crate::element_borrows::shares_index_storage(receiver, true),
                    IndexedStep::Field(_) => true,
                })
        }
        IndexedUse::Method | IndexedUse::HashedMethod => {
            let independent_frozen_value = matches!(usage, IndexedUse::HashedMethod)
                && matches!(
                    &field,
                    PlanType::FrozenCollection(..) | PlanType::FrozenCollectionRef(..)
                );
            !independent_frozen_value
                && steps.iter().all(|step| match step {
                    IndexedStep::Index(receiver, _) => crate::element_borrows::shares_index_storage(receiver, true),
                    IndexedStep::Field(_) => true,
                })
        }
        IndexedUse::SharedListPath => steps.iter().all(|step| match step {
            IndexedStep::Index(receiver, _) => viewed_list_shape(receiver).is_some(),
            IndexedStep::Field(_) => true,
        }),
    };
    let viewed_field = matches!(
        operand.indexed_field.last(),
        Some(CloneReceiverStep::Field(_) | CloneReceiverStep::TupleField(_))
    );
    // Frozen and text indexes materialize their values before a subsequent projection can borrow them.
    let shared = (lends || viewed_field)
        && steps.iter().all(|step| {
            !matches!(
                step,
                IndexedStep::Index(
                    PlanType::FrozenCollection(..) | PlanType::FrozenBytes | PlanType::FrozenStr | PlanType::String,
                    _
                )
            )
        });
    let mut through_index = false;
    for step in steps {
        match step {
            IndexedStep::Index(receiver, key) if shared => {
                crate::frame_projected_aliases::declare_shared_index(
                    frame, &receiver, key, intrinsics, span, externals,
                )?;
            }
            IndexedStep::Index(receiver, key) => {
                declare_owned_index(frame, receiver, key, intrinsics, span, externals, effects)?;
                through_index = true;
            }
            IndexedStep::Field(ty) if !shared && through_index => {
                crate::frame_clone_receiver::declare_copy(frame, &ty, span, externals, effects)?;
            }
            IndexedStep::Field(_) => {}
        }
    }
    if shared && viewed_field && !lends {
        crate::frame_clone_receiver::declare_copy(frame, &field, span, externals, effects)?;
    }
    Ok(Some(field))
}

/// Borrow an indexed cursor in place through a list or copy the dictionary's selected iterable.
#[allow(clippy::too_many_arguments)] // A cursor prepares its exact storage before the ordinary poll.
pub(crate) fn declare_indexed_cursor(
    frame: &FrameSelection<'_>,
    slot: usize,
    source: &NativeOperandFacts,
    writable: bool,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<Option<PlanType>, String> {
    if !writable {
        return declare_indexed_access(
            frame,
            slot,
            source,
            IndexedUse::SharedListPath,
            intrinsics,
            span,
            externals,
            effects,
        );
    }
    declare_indexed_list_input(frame, slot, source, true, intrinsics, span, externals, effects)
}

/// Reborrow a stored vector in place or materialize the value an ordinary vector loan refers to.
#[allow(clippy::too_many_arguments)] // One retained path yields both its carrier and acquisition effects.
pub(crate) fn declare_indexed_list_input(
    frame: &FrameSelection<'_>,
    slot: usize,
    source: &NativeOperandFacts,
    writable: bool,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<Option<PlanType>, String> {
    if !writable {
        return declare_indexed_access(
            frame,
            slot,
            source,
            IndexedUse::Value,
            intrinsics,
            span,
            externals,
            effects,
        );
    }
    let Some((storage, steps)) = resolve(frame, slot, &source.indexed_field, intrinsics)? else {
        return Ok(None);
    };
    declare_exclusive_path(frame, steps, intrinsics, span, externals)?;
    Ok(Some(storage))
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
    let receiver = crate::frame_sequence_reads::sequence_value_storage(receiver, span, externals);
    if matches!(&receiver, PlanType::FrozenCollection(name, _) if name == "FrozenList") {
        crate::frame_sequence_reads::declare_frozen_list_index(receiver, span, externals, effects)?;
    } else if matches!(&receiver, PlanType::FrozenCollection(name, _) if name == "FrozenDict") {
        crate::frame_sequence_reads::declare_frozen_dictionary_index(
            frame, &receiver, key, intrinsics, span, externals, effects,
        )?;
    } else if receiver == PlanType::String {
        externals.push(crate::frame_text_reads::TextRead::Index.declare(false, span));
    } else if let Some(element) = crate::slice_inputs::slice_element(&receiver) {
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

/// Declare the same accessors as formatting before the selected element reaches the formatter.
pub(crate) fn declare_indexed_format(
    frame: &FrameSelection<'_>,
    usage: &FrameFormatFacts,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<PlanType, String> {
    let shared = resolve_with(
        frame,
        usage.local,
        &usage.indexed,
        intrinsics,
        crate::display_projections::shared_index_type,
    )?;
    if let Some((ty, steps)) = shared
        && if usage.style == FormatStyle::Debug {
            crate::formatting::structural_debug_type(&ty)
        } else {
            crate::display_projections::structured_display_type(&ty)
        }
    {
        for step in steps {
            if let IndexedStep::Index(storage, key) = step {
                crate::frame_projected_aliases::declare_shared_index(
                    frame, &storage, key, intrinsics, span, externals,
                )?
                .ok_or("checked format path has no shared index ABI")?;
            }
        }
        return Ok(ty);
    }
    let (ty, steps) =
        resolve(frame, usage.local, &usage.indexed, intrinsics)?.ok_or("checked format path has no value read")?;
    for step in steps {
        if let IndexedStep::Index(storage, key) = step {
            declare_owned_index(frame, storage, key, intrinsics, span, externals, effects)?;
        }
    }
    Ok(ty)
}

/// Determine the full layout first so no producer claims an unsupported prefix.
fn resolve(
    frame: &FrameSelection<'_>,
    slot: usize,
    path: &[CloneReceiverStep],
    intrinsics: &[EnumDeclaration],
) -> Result<Option<(PlanType, Vec<IndexedStep>)>, String> {
    resolve_with(frame, slot, path, intrinsics, indexed_element_type)
}

/// Close the recorded projections using the storage interpretation selected by the consumer.
fn resolve_with(
    frame: &FrameSelection<'_>,
    slot: usize,
    path: &[CloneReceiverStep],
    intrinsics: &[EnumDeclaration],
    index: fn(&PlanType) -> Option<PlanType>,
) -> Result<Option<(PlanType, Vec<IndexedStep>)>, String> {
    let mut storage = selected_field_type(frame, slot, &[], intrinsics)?;
    let mut steps = Vec::new();
    for step in path {
        let selected = match step {
            CloneReceiverStep::LiteralIndex(slot) if crate::frame_clone_receiver::tuple_storage(&storage) => {
                crate::frame_clone_receiver::tuple_field_type(&storage, *slot)?
            }
            CloneReceiverStep::Index(_) | CloneReceiverStep::LiteralIndex(_) => {
                let key = step.index_input().ok_or("checked projection lost its index")?;
                let Some(element) = index(&storage) else {
                    return Ok(None);
                };
                steps.push(IndexedStep::Index(storage, key));
                storage = element;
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
    Ok(Some((storage, steps)))
}

/// Select the value a checked index produces, including frozen materialization before a subsequent index.
pub(crate) fn indexed_element_type(storage: &PlanType) -> Option<PlanType> {
    match storage {
        PlanType::FrozenCollection(name, fields) | PlanType::FrozenCollectionRef(name, fields)
            if name == "FrozenList" =>
        {
            let snapshot = crate::list_iteration::frozen_list_snapshot_type(&PlanType::FrozenCollection(
                name.clone(),
                fields.clone(),
            ))
            .ok()?;
            let (leaf, depth) = crate::lists::list_shape(&snapshot)?;
            return Some(crate::frozen_plan::frozen_read_type(&list_element(&leaf, depth)));
        }
        PlanType::FrozenCollection(name, fields) | PlanType::FrozenCollectionRef(name, fields)
            if name == "FrozenDict" =>
        {
            return fields.get(1).map(crate::frozen_plan::frozen_read_type);
        }
        PlanType::FrozenBytes => return Some(PlanType::U8),
        PlanType::FrozenStr | PlanType::String => return Some(PlanType::String),
        _ => {}
    }
    if let Some((leaf, depth)) = viewed_list_shape(storage) {
        return Some(list_element(&leaf, depth));
    }
    let [key, value] = <[PlanType; 2]>::try_from(collection_arguments(storage)).ok()?;
    (!matches!(key, PlanType::Tuple(_) | PlanType::Unit)).then_some(value)
}
