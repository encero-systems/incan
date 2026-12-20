//! Declare exact reads of checked list, slice, and dictionary storage.

use incan_lang::lang::types::collections::CollectionTypeId;
use incan_mir_plan_native::{
    Callee as NativeCallee, EnumDeclaration, ExternalFunction, ListLeaf, PlanType, SourceSpan,
};
use incan_semantics_core::body_ir::{
    AggregateKind, ArgumentElement, AssertionKind, Body, BodyIrModule, CallableTarget, Callee, Constant, FormatPart,
    FormatStyle, HelperOp, LocalId, Operand, OwnershipFact, PlaceElem, Rvalue, Statement, StatementKind,
};
use incan_semantics_core::{IncanPrimitiveType, IncanType};
use internal_models_native::namespace_nominal_records::{
    CheckedSequenceRead, CheckedTextInput, CollectionCallFacts, CollectionCallKind, FrameFieldRead,
};
use internal_models_native::namespace_operation_sites::OperationInput;

use crate::collections::{collection_arguments, collection_declaration, collection_reference};
use crate::frame_collection_uses::{
    checked_collection_fields_in, checked_text_input, declare_text_input, selected_field_type,
};
use crate::function_frames::FrameSelection;
use crate::hashed_collections::CollectionPoll;
use crate::lists::{list_element, list_shape};
use crate::nominal_frames::DeclaredFrameInput;
use crate::operand_borrows::list_slice_declaration;
use crate::program_context::ProgramContext;
use crate::slice_inputs::{slice_element, slice_element_declaration, viewed_list_shape};

/// Visit operands that materialize an indexed element or slice before the statement's own operation.
pub(crate) fn visit_sequence_reads(
    body: &Body,
    statement: &Statement,
    mut retain: impl FnMut(DeclaredFrameInput<'static>),
) {
    if let StatementKind::Assign {
        rvalue: Rvalue::Match { scrutinee, arms },
        ..
    } = &statement.kind
    {
        if let Some(read) = selected_match_read(body, scrutinee, arms, statement.span.start) {
            retain(DeclaredFrameInput::Collection(read));
        }
        return;
    }
    let start = statement.span.start;
    if let StatementKind::Call {
        callee: Callee::Function(CallableTarget::Local(target)),
        ..
    } = &statement.kind
        && let Some(selected) = crate::frame_projected_aliases::checked_borrow_element(
            &target.operand,
            target.operand.fact == OwnershipFact::MutBorrow,
            start,
        )
    {
        retain(DeclaredFrameInput::Collection(selected));
    }
    let mut visit = |operand, text_input, input: Option<OperationInput>| {
        if let Some(read) = selected_read(body, operand, statement.span.start, text_input) {
            let input = input.filter(|_| {
                matches!(
                    checked_scalar_list_index(operand, |local| {
                        body.locals
                            .get(local.index())
                            .is_some_and(|local| scalar_list_type(&local.ty))
                    }),
                    Some((_, OwnershipFact::Copy))
                )
            });
            if let Some(input) = input {
                retain(DeclaredFrameInput::IndexedValue(read, input));
            } else {
                retain(DeclaredFrameInput::Collection(read));
            }
        } else if let Some(index) = indexed_text_slice(body, operand, start) {
            retain(DeclaredFrameInput::Collection(index));
            retain(DeclaredFrameInput::Runtime(crate::frame_text_reads::STRING_SLICE));
        }
    };
    match &statement.kind {
        StatementKind::Assign {
            place,
            rvalue: Rvalue::Use(value),
        } => visit(
            value,
            false,
            crate::nominal_frames::whole_slot(place).map(|_| OperationInput::WrittenArgument(0)),
        ),
        StatementKind::Assign {
            rvalue: Rvalue::UnaryOp(_, value),
            ..
        }
        | StatementKind::TryPropagate { operand: value, .. }
        | StatementKind::If { cond: value, .. } => visit(value, false, None),
        StatementKind::Assert {
            kind: AssertionKind::Condition { cond },
            message,
            ..
        } => {
            visit(cond, false, None);
            if let Some(message) = message
                && !matches!(cond, Operand::Constant(Constant::Bool(true)))
                && crate::frame_format_uses::checked_shared_format_path(body, message).is_none()
            {
                visit(message, false, None);
            }
        }
        StatementKind::Assign {
            rvalue: Rvalue::ResultVariant(variant),
            ..
        } => visit(&variant.payload, false, None),
        StatementKind::Assign {
            rvalue: Rvalue::Aggregate(AggregateKind::List | AggregateKind::OptionSome, elements),
            ..
        } => {
            for value in elements.iter().filter_map(|element| element.as_one()) {
                visit(value, false, None);
            }
        }
        StatementKind::Assign {
            rvalue: Rvalue::BinaryOp(_, left, right),
            ..
        } => {
            visit(left, false, None);
            visit(right, false, None);
        }
        StatementKind::Assign {
            rvalue: Rvalue::Format(parts),
            ..
        } => {
            for part in parts {
                if let FormatPart::Expr {
                    operand,
                    style: FormatStyle::Display,
                } = part
                {
                    if crate::frame_format_uses::checked_shared_format_path(body, operand).is_none() {
                        visit(operand, false, None);
                    }
                }
            }
        }
        StatementKind::Return { value: Some(value) } if body.returned_view.is_none() => {
            visit(value, false, Some(OperationInput::Result))
        }
        StatementKind::Call {
            callee: Callee::Helper(HelperOp::ListConcat),
            args,
            ..
        } => {
            for value in args.iter().filter_map(|argument| argument.as_one()) {
                // Concatenation borrows a temporary when a selected list must first be materialized.
                visit(value, false, None);
            }
        }
        StatementKind::Call {
            callee: Callee::Helper(HelperOp::StrJoin),
            args,
            ..
        } => {
            if let [separator, values] = args.as_slice() {
                if let Some(separator) = separator.as_one() {
                    visit(separator, true, None);
                }
                if let Some(values) = values.as_one() {
                    visit(values, false, None);
                }
            }
        }
        StatementKind::Call { callee, args, .. } => {
            if let Some((arguments, text_input)) = in_place_arguments(callee, args) {
                for value in arguments.iter().filter_map(|argument| argument.as_one()) {
                    visit(value, text_input, None);
                }
            } else {
                let numeric = crate::frame_resize::checked_numeric_operands(callee, args);
                if numeric.is_empty() {
                    for value in args.iter().filter_map(|argument| argument.as_one()) {
                        if let Some(index) = indexed_text_slice(body, value, start) {
                            retain(DeclaredFrameInput::Collection(index));
                            retain(DeclaredFrameInput::Runtime(crate::frame_text_reads::STRING_SLICE));
                        }
                    }
                } else {
                    for value in numeric.iter().filter_map(|argument| argument.as_one()) {
                        visit(value, false, None);
                    }
                }
            }
        }
        _ => {}
    }
}

/// The leading arguments a checked call reads in place before its own operation, and whether it reads them as text:
/// a text helper's inputs, a checked text slice's receiver, a sorted or reduced written range, and an encoded text.
fn in_place_arguments<'a>(callee: &Callee, args: &'a [ArgumentElement]) -> Option<(&'a [ArgumentElement], bool)> {
    if let Some(helper) = crate::strings::CheckedTextHelper::for_call(callee, args) {
        return Some((&args[..helper.arity().min(args.len())], true));
    }
    let first = args.first().and_then(ArgumentElement::as_one).is_some();
    if first && crate::frame_text_reads::is_checked_slice(callee, args) {
        return Some((&args[..1], true));
    }
    if crate::frame_sequence_builtins::sliced_sequence_argument(callee, args).is_some() {
        return Some((args, false));
    }
    // The codec reads its receiver text through a loan, as a text helper does.
    let encodes = matches!(callee, Callee::Method(target)
        if target.builtin_str() == Some(incan_lang::lang::surface::string_methods::StringMethodId::Encode));
    (first && encodes).then(|| (&args[..1], true))
}

/// Recognize a copied or shared scalar at one checked index of a directly bound vector.
pub(crate) fn checked_scalar_list_index(
    operand: &Operand,
    scalar_list: impl FnOnce(LocalId) -> bool,
) -> Option<(LocalId, OwnershipFact)> {
    let Operand::Place(read) = operand else { return None };
    if !matches!(read.fact, OwnershipFact::Copy | OwnershipFact::Borrow)
        || !matches!(read.place.projection.as_slice(), [PlaceElem::Index(_)])
    {
        return None;
    }
    let local = read.place.local_id()?;
    scalar_list(local).then_some((local, read.fact))
}

/// Locals the frame's declaration read as whole scalar lists. A closed instance shares its template's declaration, so
/// the template's local types decide, not the closed ones; an index of such a local requires its declared recipe.
pub(crate) fn declared_scalar_lists(module: &BodyIrModule, program: &ProgramContext, body: &Body) -> Vec<LocalId> {
    let template = body.canonical.as_ref().and_then(|identity| {
        program
            .body_indices
            .positions(identity)
            .iter()
            .filter_map(|position| module.bodies.get(*position))
            .find(|template| {
                template.direct_call_id == body.direct_call_id
                    && template.nominal_instantiation.is_empty()
                    && template.locals.len() == body.locals.len()
            })
    });
    template
        .unwrap_or(body)
        .locals
        .iter()
        .filter(|local| scalar_list_type(&local.ty))
        .map(|local| local.id)
        .collect()
}

/// Whether one whole list index has a scalar carrier that does not need an element clone.
pub(crate) fn scalar_list_type(ty: &IncanType) -> bool {
    matches!(
        ty.collection_arguments(CollectionTypeId::List),
        Some([IncanType::Primitive(
            IncanPrimitiveType::Bool | IncanPrimitiveType::Int | IncanPrimitiveType::Float
        )])
    )
}

/// A checked `list[str]` entry is copied before a slice borrows the resulting owned text.
fn indexed_text_slice(body: &Body, operand: &Operand, start: usize) -> Option<CollectionCallFacts> {
    let Operand::Place(read) = operand else { return None };
    let [PlaceElem::Index(key), PlaceElem::Slice { .. }] = read.place.projection.as_slice() else {
        return None;
    };
    let local = read.place.local_id()?.index();
    let ty = &body.locals.get(local)?.ty;
    let ty = match ty {
        IncanType::Ref(inner) | IncanType::RefMut(inner) => inner,
        other => other,
    };
    let elements = ty.collection_arguments(CollectionTypeId::List)?;
    if elements != [IncanType::Primitive(IncanPrimitiveType::Str)] {
        return None;
    }
    Some(CollectionCallFacts {
        local,
        kind: CollectionCallKind::Read {
            fields: Vec::new(),
            operation: CheckedSequenceRead::Index(checked_text_input(key)),
        },
        text_literal: None,
        start,
    })
}

/// Select the access used by an indexed match before declaring its arm-local bindings.
fn selected_match_read(
    body: &Body,
    scrutinee: &Operand,
    arms: &[incan_semantics_core::body_ir::MatchArm],
    start: usize,
) -> Option<CollectionCallFacts> {
    let Operand::Place(read) = scrutinee else { return None };
    let (PlaceElem::Index(key), prefix) = read.place.projection.split_last()? else {
        return None;
    };
    let operation = if arms.iter().any(|arm| crate::patterns::binds_in_place(&arm.pattern)) {
        CheckedSequenceRead::BorrowElement {
            key: checked_text_input(key),
            mutable: true,
        }
    } else if read.fact == OwnershipFact::Clone {
        return selected_read(body, scrutinee, start, false);
    } else {
        CheckedSequenceRead::MatchIndex(checked_text_input(key))
    };
    Some(CollectionCallFacts {
        local: read.place.local_id()?.index(),
        kind: CollectionCallKind::Read {
            fields: checked_collection_fields_in(prefix)?,
            operation,
        },
        start,
        text_literal: None,
    })
}

/// Retain a value read with one final index or slice and a canonical nominal prefix.
fn selected_read(body: &Body, operand: &Operand, start: usize, text_input: bool) -> Option<CollectionCallFacts> {
    let Operand::Place(read) = operand else {
        return None;
    };
    if matches!(read.fact, OwnershipFact::MutBorrow | OwnershipFact::Unknown) {
        return None;
    }
    let local = read.place.local_id()?.index();
    let (last, prefix) = read.place.projection.split_last()?;
    if let PlaceElem::Index(_) = last
        && let Some((PlaceElem::Slice { .. }, fields)) = prefix.split_last()
    {
        return Some(CollectionCallFacts {
            local,
            kind: CollectionCallKind::Read {
                fields: checked_collection_fields_in(fields)?,
                operation: CheckedSequenceRead::IndexAfterSlice,
            },
            text_literal: None,
            start,
        });
    }
    let operation = match last {
        PlaceElem::Index(key) => {
            // An owned vector's last-use move can swap and pop rather than copy.
            if prefix.is_empty()
                && read.fact == OwnershipFact::Move
                && read.last_use
                && body.locals.get(local).is_some_and(|local| {
                    local.ty.collection_arguments(CollectionTypeId::List).is_some()
                        || matches!(
                            &local.ty,
                            IncanType::Primitive(IncanPrimitiveType::Bytes)
                                | IncanType::TypeVar(_)
                                | IncanType::SelfType
                        )
                })
            {
                return None;
            }
            let key = checked_text_input(key);
            if text_input && matches!(read.fact, OwnershipFact::Borrow | OwnershipFact::Copy) {
                CheckedSequenceRead::BorrowText(key)
            } else {
                CheckedSequenceRead::Index(key)
            }
        }
        PlaceElem::Slice { .. } => {
            if let Some(path) = crate::frame_indexed_fields::checked_sliced_path(0, read) {
                return Some(CollectionCallFacts {
                    local,
                    kind: CollectionCallKind::IndexedOperand(path),
                    text_literal: None,
                    start,
                });
            }
            CheckedSequenceRead::Slice
        }
        _ => return None,
    };
    // A shared text dereference still reads the root whose loop checkpoints the emitter lends.
    let fields = if matches!(prefix, [PlaceElem::Deref]) && crate::frame_text_reads::checked_string_root(body, local) {
        Vec::new()
    } else {
        checked_collection_fields_in(prefix)?
    };
    Some(CollectionCallFacts {
        local,
        kind: CollectionCallKind::Read { fields, operation },
        text_literal: None,
        start,
    })
}

/// Declare the selected read through the closed carrier of its checked receiver.
pub(crate) fn declare_sequence_read(
    frame: &FrameSelection<'_>,
    local: usize,
    fields: &[FrameFieldRead],
    operation: CheckedSequenceRead,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<NativeCallee>,
) -> Result<(), String> {
    let storage = selected_field_type(frame, local, fields, intrinsics)?;
    declare_sequence_storage(frame, storage, operation, intrinsics, span, externals, effects)
}

/// Prepare the ABI for a copied vector item or a slice loan from the selected storage.
pub(crate) fn scalar_list_index_declaration(
    storage: &PlanType,
    borrows_element: bool,
    span: &SourceSpan,
) -> Result<Option<ExternalFunction>, String> {
    if let Some(element) = slice_element(storage).filter(scalar_index_result) {
        return slice_element_declaration(&element, span).map(Some);
    }
    if !borrows_element && let Some((leaf, depth)) = list_shape(storage) {
        let element = list_element(&leaf, depth);
        if scalar_index_result(&element) {
            return CollectionPoll::Item(element).declare(storage, span).map(Some);
        }
    }
    Ok(None)
}

/// Whether closing this index can copy the element without selecting a clone, conversion or owned drop.
pub(crate) fn scalar_index_result(ty: &PlanType) -> bool {
    matches!(ty, PlanType::Bool | PlanType::Float | PlanType::Int)
}

/// Declare the selected sequence operation after resolving its field and root storage.
pub(crate) fn declare_sequence_storage(
    frame: &FrameSelection<'_>,
    storage: PlanType,
    operation: CheckedSequenceRead,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<NativeCallee>,
) -> Result<(), String> {
    let storage = if matches!(operation, CheckedSequenceRead::BorrowElement { .. }) {
        storage
    } else {
        sequence_value_storage(storage, span, externals)
    };
    if matches!(storage, PlanType::String | PlanType::StringRef | PlanType::StringMutRef) {
        let read = match operation {
            CheckedSequenceRead::Index(_) | CheckedSequenceRead::BorrowText(_) | CheckedSequenceRead::MatchIndex(_) => {
                crate::frame_text_reads::TextRead::Index
            }
            CheckedSequenceRead::Slice => crate::frame_text_reads::TextRead::Slice,
            CheckedSequenceRead::IndexAfterSlice => {
                externals.push(crate::frame_text_reads::TextRead::Slice.declare(false, span));
                crate::frame_text_reads::TextRead::Index
            }
            CheckedSequenceRead::BorrowElement { .. } => return Ok(()),
        };
        externals.push(read.declare(false, span));
        return Ok(());
    }
    match operation {
        CheckedSequenceRead::BorrowElement { key, mutable } => {
            if mutable {
                crate::frame_projected_aliases::declare_exclusive_index(
                    frame, &storage, key, intrinsics, span, externals,
                )?;
            } else {
                crate::frame_projected_aliases::declare_shared_index(
                    frame, &storage, key, intrinsics, span, externals,
                )?;
            }
        }
        CheckedSequenceRead::Slice => {
            declare_list_range(&storage, span, externals)?;
        }
        CheckedSequenceRead::IndexAfterSlice => {
            if let Some((leaf, depth)) = viewed_list_shape(&storage) {
                declare_list_range(&storage, span, externals)?;
                let element = list_element(&leaf, depth);
                externals.push(CollectionPoll::Item(element).declare(&PlanType::List(leaf, depth), span)?);
            }
        }
        CheckedSequenceRead::Index(key)
        | CheckedSequenceRead::BorrowText(key)
        | CheckedSequenceRead::MatchIndex(key) => {
            if matches!(operation, CheckedSequenceRead::MatchIndex(_))
                && (slice_element(&storage).is_some() || list_shape(&storage).is_some())
            {
                crate::frame_projected_aliases::declare_shared_index(
                    frame, &storage, key, intrinsics, span, externals,
                )?;
                return Ok(());
            }
            let borrows_text = matches!(operation, CheckedSequenceRead::BorrowText(_));
            let frozen_text = borrows_text
                && crate::frame_indexed_fields::indexed_element_type(&storage) == Some(PlanType::FrozenStr);
            if frozen_text {
                externals.extend(
                    crate::frame_runtime::ScalarFormatter::for_type(&PlanType::FrozenStr)
                        .map(|formatter| formatter.declare(span)),
                );
            }
            if let Some(element) = slice_element(&storage) {
                if borrows_text {
                    externals.push(slice_element_declaration(&element, span)?);
                } else {
                    declare_owned_slice_element(frame, &element, span, externals, effects)?;
                }
            } else if let Some((leaf, depth)) = list_shape(&storage) {
                let element = list_element(&leaf, depth);
                if borrows_text && element == PlanType::String {
                    externals.push(list_slice_declaration(
                        PlanType::ListRef(leaf, depth),
                        std::slice::from_ref(&element),
                        false,
                        span,
                    )?);
                    externals.push(slice_element_declaration(&element, span)?);
                } else {
                    externals.push(CollectionPoll::Item(element).declare(&storage, span)?);
                }
            } else if matches!(&storage, PlanType::FrozenCollection(name, _) if name == "FrozenList") {
                declare_frozen_list_index(storage, span, externals, effects)?;
            } else if matches!(&storage, PlanType::FrozenCollection(name, _) if name == "FrozenDict") {
                declare_frozen_dictionary_index(frame, &storage, key, intrinsics, span, externals, effects)?;
            } else if !borrows_text {
                declare_dictionary_read(frame, storage, key, intrinsics, span, externals)?;
            } else {
                // A text operation reads the stored value through the same loan an indexed comparison takes.
                crate::frame_projected_aliases::declare_shared_index(
                    frame, &storage, key, intrinsics, span, externals,
                )?;
            }
        }
    }
    Ok(())
}

/// Declare the view and owned range selected from a closed list carrier.
pub(crate) fn declare_list_range(
    storage: &PlanType,
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<(), String> {
    if let Some((leaf, depth)) = viewed_list_shape(storage) {
        let element = list_element(&leaf, depth);
        if slice_element(storage).is_none() {
            externals.push(list_slice_declaration(
                PlanType::ListRef(leaf.clone(), depth),
                std::slice::from_ref(&element),
                false,
                span,
            )?);
        }
        externals.push(crate::list_values::list_range_declaration(leaf, depth, span));
    }
    Ok(())
}

/// Prepare the checked key, select its immutable entry ABI, and declare the entry's owned read conversion.
pub(crate) fn declare_frozen_dictionary_index(
    frame: &FrameSelection<'_>,
    storage: &PlanType,
    key: CheckedTextInput,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<NativeCallee>,
) -> Result<Option<PlanType>, String> {
    use crate::frozen_key_probes::{
        FrozenDictionaryProbe, frozen_dictionary_declaration, frozen_dictionary_predicate_declaration,
    };

    if let Some(declaration) = frozen_dictionary_predicate_declaration(storage, FrozenDictionaryProbe::Entry, span)? {
        let (stored, _) = crate::explicit_arguments::reference_contract(&declaration.return_type)?;
        let observed = crate::frozen_plan::frozen_read_type(&stored);
        externals.push(declaration);
        if matches!(stored, PlanType::Tuple(_)) {
            crate::frame_carrier_methods::declare_payload_copy(&stored, span, externals)?;
        } else {
            crate::frame_clone_receiver::declare_copy(frame, &stored, span, externals, effects)?;
        }
        crate::frozen_plan::declare_frozen_read(&stored, &observed, span, externals, effects);
        return Ok(Some(observed));
    }

    let Some(declaration) = frozen_dictionary_declaration(storage, FrozenDictionaryProbe::Entry, span) else {
        return Ok(None);
    };
    let [_, parameter] = declaration.parameters.as_slice() else {
        return Err("checked frozen dictionary entry lost its key ABI".into());
    };
    if *parameter == PlanType::StrRef {
        crate::frame_argument_reads::declare_string_probe(frame, key, intrinsics, span, externals)?;
    } else {
        externals.extend(declare_text_input(frame, key, parameter, intrinsics, span)?);
    }
    let observed = crate::frozen_plan::frozen_read_type(&declaration.return_type);
    crate::frozen_plan::declare_frozen_read(&declaration.return_type, &observed, span, externals, effects);
    externals.push(declaration);
    Ok(Some(observed))
}

/// Declare the slice loan and the copy made when the consumer needs an owned indexed element.
pub(crate) fn declare_owned_slice_element(
    frame: &FrameSelection<'_>,
    element: &PlanType,
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<NativeCallee>,
) -> Result<(), String> {
    externals.push(slice_element_declaration(element, span)?);
    if matches!(element, PlanType::Tuple(_)) {
        crate::frame_carrier_methods::declare_payload_copy(element, span, externals)
    } else {
        crate::frame_clone_receiver::declare_copy(frame, element, span, externals, effects)
    }
}

/// Prepare the exact snapshot and indexed item of a checked frozen list, then declare its source read conversion.
pub(crate) fn declare_frozen_list_index(
    storage: PlanType,
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<NativeCallee>,
) -> Result<PlanType, String> {
    let storage = match storage {
        PlanType::FrozenCollectionRef(name, elements) => PlanType::FrozenCollection(name, elements),
        owned => owned,
    };
    let snapshot = crate::list_iteration::frozen_list_snapshot_declaration(storage, span)?;
    let vector = snapshot.return_type.clone();
    externals.push(snapshot);
    let (leaf, depth) = list_shape(&vector).ok_or("checked frozen sequence lost its vector snapshot")?;
    let element = list_element(&leaf, depth);
    let result = crate::frozen_plan::frozen_read_type(&element);
    externals.push(CollectionPoll::Item(element.clone()).declare(&vector, span)?);
    crate::frozen_plan::declare_frozen_read(&element, &result, span, externals, effects);
    Ok(result)
}

/// Match the owned scalar or byte vector materialized before the sequence's native read.
pub(crate) fn sequence_value_storage(
    storage: PlanType,
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> PlanType {
    match storage {
        PlanType::FrozenStr => {
            externals.extend(
                crate::frame_runtime::ScalarFormatter::for_type(&storage).map(|formatter| formatter.declare(span)),
            );
            PlanType::String
        }
        PlanType::FrozenBytes => {
            externals.push(crate::frame_text_reads::copy_frozen_bytes_declaration(span));
            PlanType::List(ListLeaf::U8, 1)
        }
        PlanType::FrozenCollectionRef(name, arguments) => PlanType::FrozenCollection(name, arguments),
        other => other,
    }
}

/// Close the dictionary accessor's owned key and result after selecting the checked receiver fields.
pub(crate) fn declare_dictionary_read(
    frame: &FrameSelection<'_>,
    storage: PlanType,
    key: CheckedTextInput,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<(), String> {
    let Ok([key_type, value]) = <[PlanType; 2]>::try_from(collection_arguments(&storage)) else {
        return Ok(());
    };
    if key_type == PlanType::Unit {
        return Ok(());
    }
    externals.extend(declare_text_input(frame, key, &key_type, intrinsics, span)?);
    externals.push(collection_declaration(
        &storage,
        "get",
        vec![collection_reference(&storage, false), key_type],
        value,
        span,
    )?);
    Ok(())
}
