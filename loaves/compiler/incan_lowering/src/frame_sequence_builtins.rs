//! Declare native effects for sequence builtins, indexed observations, and frozen iteration.

use incan_lang::lang::types::collections::{self, CollectionTypeId};
use incan_mir_plan_native::{Callee as NativeCallee, EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::IncanType;
use incan_semantics_core::body_ir::{
    ArgumentElement, Body, BuiltinFnId, CallableTarget, Callee, Constant, Operand, OwnershipFact, Place, PlaceElem,
    Statement, StatementKind,
};
use internal_models_native::namespace_nominal_records::{
    CheckedOperandAccess, CheckedSequenceBuiltin, CheckedSequenceRead, CheckedTextInput, CollectionCallFacts,
    CollectionCallKind, FrameFieldRead, NativeCallFacts, NativeOperandFacts, is_carrier_predicate,
    is_frozen_length_method,
};

use crate::enumeration::Enumeration;
use crate::frame_collection_uses::{checked_collection_fields, selected_field_type};
use crate::frame_native_operands::{checked_operand, declare_retained_operand};
use crate::frame_runtime::ScalarFormatter;
use crate::frame_sequence_reads::declare_sequence_read;
use crate::function_frames::FrameSelection;
use crate::list_iteration::frozen_list_snapshot_declaration;
use crate::nominal_frames::whole_slot;
use crate::slice_inputs::{slice_copy_declaration, slice_element, viewed_list_shape};

/// Retain the checked source of a sequence operation or an indexed length or tag observation.
pub(crate) fn checked_sequence_call(
    body: &Body,
    callee: &Callee,
    arguments: &[ArgumentElement],
    destination: Option<&Place>,
    start: usize,
) -> Option<NativeCallFacts> {
    let [argument] = arguments else { return None };
    if let Some(target) = match callee {
        Callee::Function(CallableTarget::Named(target))
            if target.builtin.is_some_and(|builtin| builtin == BuiltinFnId::Len || sequence_builtin(builtin).is_some()) =>
        {
            target.canonical.as_ref()
        }
        Callee::Method(target) if target.builtin_operation().is_some_and(is_carrier_predicate) => {
            target.canonical.as_ref()
        }
        _ => None,
    }
        && let Some(place) = indexed_observation_source(argument)
        // The existing one-index length route owns a plain nested list's element. A dictionary value has no other
        // route: it is measured through the same shared path the emitter lends.
        && !(matches!(callee, Callee::Function(CallableTarget::Named(target)) if target.builtin == Some(BuiltinFnId::Len))
            && matches!(place.projection.as_slice(), [PlaceElem::Index(_)])
            && !indexes_dictionary(body, place))
        && let Some(input) = crate::frame_indexed_fields::checked_indexed_method_receiver(argument.as_one()?)
    {
        let facts = sequence_fact(target, destination, Vec::new(), vec![input], start);
        return facts.indexed_observation().is_some().then_some(facts);
    }
    let (builtin, target) = match callee {
        Callee::Function(CallableTarget::Named(target)) => (target.builtin?, target.canonical.as_ref()?),
        Callee::Method(target) if target.builtin_operation().is_some_and(is_frozen_length_method) => {
            (BuiltinFnId::Len, target.canonical.as_ref()?)
        }
        _ => return None,
    };
    if builtin != BuiltinFnId::Len && sequence_builtin(builtin).is_none() {
        return None;
    }
    let input = argument.as_one()?;
    let (arguments, operands) = match input {
        Operand::Place(read) if read.place.projection.is_empty() => (vec![read.place.global()?.ty.clone()], Vec::new()),
        Operand::Constant(Constant::FrozenAggregate(ty, _)) => (vec![ty.clone()], Vec::new()),
        Operand::Place(read)
            if builtin == BuiltinFnId::Len && matches!(read.place.projection.as_slice(), [PlaceElem::Index(_)]) =>
        {
            let local = body.locals.get(read.place.local_id()?.index())?;
            let ty = match &local.ty {
                IncanType::Ref(inner) | IncanType::RefMut(inner) => inner.as_ref(),
                ty => ty,
            };
            let nested_list = ty.collection_arguments(CollectionTypeId::List)
                .is_some_and(|elements| matches!(elements, [element] if element.collection_arguments(CollectionTypeId::List).is_some()));
            let frozen_bytes = ty
                .collection_arguments(CollectionTypeId::FrozenList)
                .is_some_and(|elements| {
                    elements
                        == [IncanType::Primitive(
                            incan_semantics_core::IncanPrimitiveType::FrozenBytes,
                        )]
                });
            if !nested_list && !frozen_bytes {
                return None;
            }
            (Vec::new(), vec![checked_operand(0, input)?])
        }
        _ => return None,
    };
    let facts = sequence_fact(target, destination, arguments, operands, start);
    (facts.nonlocal_sequence_input().is_some() || facts.indexed_list_length().is_some()).then_some(facts)
}

/// Whether a one-index place reads a dictionary's stored value.
fn indexes_dictionary(body: &Body, place: &Place) -> bool {
    place
        .local_id()
        .and_then(|local| body.locals.get(local.index()))
        .is_some_and(|local| {
            match &local.ty {
                IncanType::Ref(inner) | IncanType::RefMut(inner) => inner.collection_arguments(CollectionTypeId::Dict),
                ty => ty.collection_arguments(CollectionTypeId::Dict),
            }
            .is_some()
        })
}

/// Identify the checked receiver whose indexed storage an observation can lend through the ordinary shared route.
pub(crate) fn indexed_observation_source(argument: &ArgumentElement) -> Option<&Place> {
    let Operand::Place(read) = argument.as_one()? else {
        return None;
    };
    (read.fact == OwnershipFact::Borrow
        && read.place.local_id().is_some()
        && read
            .place
            .projection
            .iter()
            .any(|step| matches!(step, PlaceElem::Index(_))))
    .then_some(&read.place)
}

/// Retain the checked boundary of a builtin observation without admitting a source callable.
fn sequence_fact(
    target: &incan_semantics_core::CanonicalSymbolId,
    destination: Option<&Place>,
    arguments: Vec<IncanType>,
    operands: Vec<NativeOperandFacts>,
    start: usize,
) -> NativeCallFacts {
    NativeCallFacts {
        target: target.clone(),
        arguments,
        receiver: None,
        trait_arguments: None,
        future_site: None,
        result: destination.and_then(whole_slot),
        operands,
        defaults: Vec::new(),
        native_constructor: false,
        start,
    }
}

/// Declare the receiver access and the exact operation selected on the resulting storage.
pub(crate) fn declare_indexed_observation(
    frame: &FrameSelection<'_>,
    (slot, operand, builtin): (usize, &NativeOperandFacts, Option<BuiltinFnId>),
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<NativeCallee>,
) -> Result<(), String> {
    let Some(storage) = crate::frame_indexed_fields::declare_indexed_shared_collection_receiver(
        frame, slot, operand, intrinsics, span, externals, effects,
    )?
    else {
        return Ok(());
    };
    match builtin {
        Some(BuiltinFnId::Len) => declare_length(&storage, span, externals),
        Some(builtin) => declare_sequence_operation(storage, builtin, span, externals),
        None => Ok(()),
    }
}

/// Declare a length observation at the same native ABI that executable lowering uses.
pub(crate) fn declare_length(
    storage: &PlanType,
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<(), String> {
    if let Some(declaration) = crate::list_methods::frozen_length_declaration(storage, span)? {
        externals.push(declaration);
    } else if let Some(element) = slice_element(storage) {
        externals.push(crate::slice_inputs::slice_length_declaration(&element, span));
    } else if let Some(declaration) = crate::list_methods::collection_length_declaration(storage, span)? {
        externals.push(declaration);
    } else if matches!(
        storage,
        PlanType::String | PlanType::StringRef | PlanType::StringMutRef | PlanType::FrozenStr
    ) {
        if *storage == PlanType::FrozenStr
            && let Some(formatter) = ScalarFormatter::for_type(storage)
        {
            externals.push(formatter.declare(span));
        }
        let length = crate::strings::CheckedTextHelper::for_operation(incan_semantics_core::body_ir::HelperOp::StrLen)
            .ok_or("checked text length is absent from the borrowed text registry")?;
        externals.push(length.declare(span));
    }
    Ok(())
}

/// Declare the selected owned index read and the length of the resulting sequence.
pub(crate) fn declare_indexed_list_length(
    frame: &FrameSelection<'_>,
    (slot, key): (usize, CheckedTextInput),
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<NativeCallee>,
) -> Result<(), String> {
    let storage = selected_field_type(frame, slot, &[], intrinsics)?;
    if matches!(&storage, PlanType::FrozenCollection(name, _) | PlanType::FrozenCollectionRef(name, _)
        if collections::from_str(name) == Some(CollectionTypeId::FrozenList))
    {
        let element = crate::frame_sequence_reads::declare_frozen_list_index(storage, span, externals, effects)?;
        let length = crate::list_methods::frozen_length_declaration(&element, span)?
            .ok_or("checked indexed length lost its frozen element storage")?;
        externals.push(length);
        return Ok(());
    }
    let (leaf, depth) = viewed_list_shape(&storage)
        .filter(|(_, depth)| *depth > 1)
        .ok_or("checked indexed length lost its nested-list storage")?;
    declare_sequence_read(
        frame,
        slot,
        &[],
        CheckedSequenceRead::Index(key),
        intrinsics,
        span,
        externals,
        effects,
    )?;
    externals.push(crate::list_methods::list_length_declaration(leaf, depth - 1, span));
    Ok(())
}

/// Declare the selected sequence operation while leaving its contents in the checked body.
pub(crate) fn declare_nonlocal_sequence(
    frame: &FrameSelection<'_>,
    (builtin, source): (BuiltinFnId, &IncanType),
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<(), String> {
    let source = crate::frame_call_types::close_arguments(frame, std::slice::from_ref(source))?;
    let [source] = source.as_slice() else {
        return Err("checked nonlocal sequence lost its carrier".into());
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
    if builtin == BuiltinFnId::Len {
        return declare_length(&native, span, externals);
    }
    declare_sequence_operation(native, builtin, span, externals)
}

/// Recognize the checked operations that take an owned snapshot of an immutable sequence.
fn sequence_builtin(builtin: BuiltinFnId) -> Option<CheckedSequenceBuiltin> {
    Some(match builtin {
        BuiltinFnId::Sorted => CheckedSequenceBuiltin::Sorted,
        BuiltinFnId::Sum => CheckedSequenceBuiltin::Sum,
        BuiltinFnId::Min => CheckedSequenceBuiltin::Minimum,
        BuiltinFnId::Max => CheckedSequenceBuiltin::Maximum,
        _ => return None,
    })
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
    let builtin = sequence_builtin(target.builtin?)?;
    let [argument] = args.as_slice() else { return None };
    let Operand::Place(read) = argument.as_one()? else {
        return None;
    };
    // A written range is copied into a list of the same element storage first; `sliced_sequence_argument` retains
    // that copy's read, and the operation runs on the copy at the storage the canonical fields select.
    let projection = match read.place.projection.split_last() {
        Some((PlaceElem::Slice { .. }, prefix)) => prefix,
        _ => read.place.projection.as_slice(),
    };
    Some(CollectionCallFacts {
        local: read.place.local_id()?.index(),
        kind: CollectionCallKind::SequenceBuiltin {
            fields: crate::frame_collection_uses::checked_collection_fields_in(projection)?,
            builtin,
        },
        start: statement.span.start,
        text_literal: None,
    })
}

/// The written range a sorting, reduction or extremum reads, which the emitter copies before the operation.
pub(crate) fn sliced_sequence_argument<'a>(callee: &Callee, args: &'a [ArgumentElement]) -> Option<&'a Operand> {
    let Callee::Function(CallableTarget::Named(target)) = callee else {
        return None;
    };
    sequence_builtin(target.builtin?)?;
    let [argument] = args else { return None };
    let value = argument.as_one()?;
    let Operand::Place(read) = value else { return None };
    matches!(read.place.projection.last(), Some(PlaceElem::Slice { .. })).then_some(value)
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

/// Retain the list iterator's checked place and whether it is permitted to move.
pub(crate) fn checked_list_generator(statement: &Statement) -> Option<CollectionCallFacts> {
    let StatementKind::Call {
        callee: Callee::Method(target),
        args,
        ..
    } = &statement.kind
    else {
        return None;
    };
    if !target.is_builtin_list_iter() {
        return None;
    }
    let [argument] = args.as_slice() else { return None };
    let Operand::Place(read) = argument.as_one()? else {
        return None;
    };
    let path = match read.place.projection.as_slice() {
        [PlaceElem::Deref, path @ ..] => path,
        path => path,
    };
    Some(CollectionCallFacts {
        local: read.place.local_id()?.index(),
        kind: CollectionCallKind::ListGenerator {
            fields: crate::frame_collection_uses::checked_collection_fields_in(path)?,
            may_move: read.fact == OwnershipFact::Move,
        },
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
        CheckedTextInput::Other | CheckedTextInput::Static => {
            return Err("unsupported Body IR checked enumeration operand".into());
        }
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

/// Whether the checked iterator borrows immutable collection storage directly.
pub(crate) fn is_frozen_cursor(body: &Body, local: usize) -> bool {
    body.locals.get(local).is_some_and(|local| {
        let carrier = match &local.ty {
            IncanType::Ref(inner) | IncanType::RefMut(inner) => inner.as_ref(),
            own => own,
        };
        matches!(
            carrier.collection(),
            Some((
                CollectionTypeId::FrozenList | CollectionTypeId::FrozenSet | CollectionTypeId::FrozenDict,
                _
            ))
        )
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
    declare_sequence_operation(storage, builtin, span, externals)
}

/// Keep the same snapshot and runtime ABI for a local sequence and a frozen constant.
fn declare_sequence_operation(
    storage: PlanType,
    builtin: BuiltinFnId,
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<(), String> {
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
