//! Declare the native operations of checked sequence builtins and frozen iteration.

use incan_lang::lang::types::collections::CollectionTypeId;
use incan_mir_plan_native::{Callee as NativeCallee, EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{
    ArgumentElement, Body, BuiltinFnId, CallableTarget, Callee, Constant, Operand, Place, Rvalue, Statement,
    StatementKind,
};
use internal_models_native::namespace_nominal_records::{
    CheckedOperandAccess, CheckedSequenceBuiltin, CheckedTextInput, CollectionCallFacts, CollectionCallKind,
    FrameFieldRead, NativeCallFacts, NativeOperandFacts,
};

use crate::enumeration::Enumeration;
use crate::frame_collection_uses::{checked_collection_fields, selected_field_type};
use crate::frame_native_operands::{checked_operand, declare_retained_operand};
use crate::frame_runtime::ScalarFormatter;
use crate::function_frames::FrameSelection;
use crate::list_iteration::frozen_list_snapshot_declaration;
use crate::nominal_frames::whole_slot;
use crate::plan_indices::plan_index;
use crate::slice_inputs::{slice_copy_declaration, slice_element, viewed_list_shape};

/// Keep a frozen constant's checked carrier when a length observation has no local slot.
pub(crate) fn checked_frozen_length(
    callee: &Callee,
    arguments: &[ArgumentElement],
    destination: Option<&Place>,
    start: usize,
) -> Option<NativeCallFacts> {
    let (Callee::Function(CallableTarget::Named(target)), [argument]) = (callee, arguments) else {
        return None;
    };
    if target.builtin != Some(BuiltinFnId::Len) {
        return None;
    }
    let source = match argument.as_one()? {
        Operand::Place(read) if read.place.projection.is_empty() => &read.place.global()?.ty,
        Operand::Constant(Constant::FrozenAggregate(ty, _)) => ty,
        _ => return None,
    };
    let facts = NativeCallFacts {
        target: target.canonical.as_ref()?.clone(),
        arguments: vec![source.clone()],
        receiver: None,
        trait_arguments: None,
        future_site: None,
        result: destination.and_then(whole_slot),
        operands: Vec::new(),
        defaults: Vec::new(),
        native_constructor: false,
        start,
    };
    facts.frozen_length_source()?;
    Some(facts)
}

/// Declare the selected length without opening or materializing the frozen constant's contents.
pub(crate) fn declare_frozen_length(
    frame: &FrameSelection<'_>,
    source: &incan_semantics_core::IncanType,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
) -> Result<ExternalFunction, String> {
    let source = crate::frame_call_types::close_arguments(frame, std::slice::from_ref(source))?;
    let [source] = source.as_slice() else {
        return Err("checked frozen length lost its carrier".into());
    };
    let native = crate::layout_types::native_source_type(
        &frame.program.constructors,
        &frame.program.nominals,
        &frame.program.enums,
        frame.unions,
        source,
        intrinsics,
        frame.file,
    )?;
    crate::list_methods::frozen_length_declaration(&native, span)?
        .ok_or_else(|| "checked frozen length has no immutable carrier".into())
}

/// Retain sorting, reduction or an extremum on a checked sequence.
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
        BuiltinFnId::Min => CheckedSequenceBuiltin::Minimum,
        BuiltinFnId::Max => CheckedSequenceBuiltin::Maximum,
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

/// Retain the checked enumeration's source and its result slot without selecting executable values.
pub(crate) fn checked_enumeration(statement: &Statement) -> Option<CollectionCallFacts> {
    let StatementKind::Call {
        callee: Callee::Function(CallableTarget::Named(target)),
        args,
        destination: Some(destination),
        ..
    } = &statement.kind
    else {
        return None;
    };
    if target.builtin != Some(BuiltinFnId::Enumerate) {
        return None;
    }
    let [argument] = args.as_slice() else { return None };
    let written = argument.as_one()?;
    let source = checked_operand(0, written).or_else(|| {
        let Operand::Place(read) = written else { return None };
        if read.fact != incan_semantics_core::body_ir::OwnershipFact::Copy {
            return None;
        }
        let slot = read.place.local_id()?.index();
        Some(NativeOperandFacts {
            parameter: 0,
            value: CheckedTextInput::Local { slot, clone: false },
            fields: checked_collection_fields(&read.place)?,
            access: CheckedOperandAccess::Direct,
            indexed_field: Vec::new(),
            payload_steps: Vec::new(),
        })
    })?;
    if matches!(
        source.access,
        CheckedOperandAccess::Index { .. }
            | CheckedOperandAccess::Slice
            | CheckedOperandAccess::IndexedField { .. }
            | CheckedOperandAccess::Payload
    ) {
        return None;
    }
    Some(CollectionCallFacts {
        local: whole_slot(destination)?,
        kind: CollectionCallKind::Enumerate { source },
        start: statement.span.start,
        text_literal: None,
    })
}

/// Prepare the native view selected by the exact checked enumeration input.
pub(crate) fn declare_enumeration(
    frame: &FrameSelection<'_>,
    source: &NativeOperandFacts,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<NativeCallee>,
) -> Result<(), String> {
    let source_type = match source.value {
        CheckedTextInput::Literal => PlanType::String,
        CheckedTextInput::Frozen => PlanType::FrozenStr,
        CheckedTextInput::Local { slot, .. } => selected_field_type(frame, slot, &source.fields, intrinsics)?,
        CheckedTextInput::Other if matches!(source.access, CheckedOperandAccess::BytesLiteral { .. }) => {
            PlanType::List(incan_mir_plan_native::ListLeaf::U8, 1)
        }
        CheckedTextInput::Other => return Err("unsupported Body IR checked enumeration operand".into()),
    };
    let selected = Enumeration::for_source(&source_type)?;
    let declaration = selected.declare(span)?;
    declare_retained_operand(
        frame,
        source,
        &declaration.parameters[0],
        intrinsics,
        span,
        externals,
        effects,
    )?;
    match source_type {
        PlanType::FrozenStr if matches!(source.value, CheckedTextInput::Local { .. }) => {
            if let Some(formatter) = ScalarFormatter::for_type(&source_type) {
                externals.push(formatter.declare(span));
            }
        }
        PlanType::FrozenBytes => externals.push(crate::frame_text_reads::copy_frozen_bytes_declaration(span)),
        _ => {
            if let Some(element) = slice_element(&source_type) {
                externals.push(slice_copy_declaration(&element, span)?);
            }
        }
    }
    externals.push(declaration);
    Ok(())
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
