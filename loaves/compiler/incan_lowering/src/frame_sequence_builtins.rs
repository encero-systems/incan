//! Declare the native operations of checked sequence builtins and frozen iteration.

use incan_lang::lang::types::collections::CollectionTypeId;
use incan_mir_plan_native::{EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{
    Body, BuiltinFnId, CallableTarget, Callee, Operand, Rvalue, Statement, StatementKind,
};
use internal_models_native::namespace_nominal_records::{
    CheckedSequenceBuiltin, CollectionCallFacts, CollectionCallKind, FrameFieldRead,
};

use crate::frame_collection_uses::{checked_collection_fields, selected_field_type};
use crate::function_frames::FrameSelection;
use crate::list_iteration::frozen_list_snapshot_declaration;
use crate::nominal_frames::whole_slot;
use crate::plan_indices::plan_index;
use crate::slice_inputs::{slice_copy_declaration, slice_element, viewed_list_shape};

/// Retain a length-preserving sorted read or a supported numeric reduction on a checked sequence.
pub(crate) fn checked_sequence_builtin(statement: &Statement) -> Option<CollectionCallFacts> {
    let StatementKind::Call {
        callee: Callee::Function(CallableTarget::Named(target)),
        args,
        ..
    } = &statement.kind
    else {
        return None;
    };
    let builtin = match target.builtin? {
        BuiltinFnId::Sorted => CheckedSequenceBuiltin::Sorted,
        BuiltinFnId::Sum => CheckedSequenceBuiltin::Sum,
        _ => return None,
    };
    let [argument] = args.as_slice() else { return None };
    let Operand::Place(read) = argument.as_one()? else {
        return None;
    };
    Some(CollectionCallFacts {
        local: read.place.local_id()?.index(),
        kind: CollectionCallKind::SequenceBuiltin {
            fields: checked_collection_fields(&read.place)?,
            builtin,
        },
        start: statement.span.start,
        text_literal: None,
    })
}

/// Select the copy operation only for a frozen source's polled iterator slot.
pub(crate) fn checked_frozen_cursor(body: &Body, statement: &Statement, polls: &[i64]) -> Option<CollectionCallFacts> {
    let StatementKind::Assign {
        place,
        rvalue: Rvalue::Use(_),
        ..
    } = &statement.kind
    else {
        return None;
    };
    let local = whole_slot(place)?;
    if !polls.contains(&(plan_index(local) + 1)) || !is_frozen_cursor(body, local) {
        return None;
    }
    Some(CollectionCallFacts {
        local,
        kind: CollectionCallKind::FrozenSnapshot,
        start: statement.span.start,
        text_literal: None,
    })
}

/// Whether the checked iterator starts from frozen storage and then polls its owned snapshot.
pub(crate) fn is_frozen_cursor(body: &Body, local: usize) -> bool {
    body.locals.get(local).is_some_and(|local| {
        [
            CollectionTypeId::FrozenList,
            CollectionTypeId::FrozenSet,
            CollectionTypeId::FrozenDict,
        ]
        .into_iter()
        .any(|kind| local.ty.collection_arguments(kind).is_some())
    })
}

/// Capture a frozen snapshot before declaring its selected list operation.
pub(crate) fn declare_sequence_builtin(
    frame: &FrameSelection<'_>,
    local: usize,
    fields: &[FrameFieldRead],
    builtin: BuiltinFnId,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<(), String> {
    let storage = selected_field_type(frame, local, fields, intrinsics)?;
    let argument_type = match storage {
        PlanType::FrozenCollection(name, elements) | PlanType::FrozenCollectionRef(name, elements) => {
            let declaration = frozen_list_snapshot_declaration(PlanType::FrozenCollection(name, elements), span)?;
            let result = declaration.return_type.clone();
            externals.push(declaration);
            result
        }
        other => other,
    };
    if let Some(element) = slice_element(&argument_type) {
        externals.push(slice_copy_declaration(&element, span)?);
    }
    if let Some((leaf, depth)) = viewed_list_shape(&argument_type) {
        externals.push(crate::sequence_builtins::sequence_builtin_declaration(
            builtin, leaf, depth, span,
        )?);
    }
    Ok(())
}

/// Copy the frozen cursor's checked static storage into the vector it will poll.
pub(crate) fn declare_frozen_cursor(
    frame: &FrameSelection<'_>,
    local: usize,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<(), String> {
    let storage = selected_field_type(frame, local, &[], intrinsics)?;
    externals.push(frozen_list_snapshot_declaration(storage, span)?);
    Ok(())
}
