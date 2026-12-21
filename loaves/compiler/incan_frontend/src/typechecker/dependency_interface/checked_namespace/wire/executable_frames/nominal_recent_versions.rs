//! Select recent nominal wire versions only when a checked demand needs them.

use NominalFrameVersion as Version;
use internal_models_native::namespace_nominal_records::{
    CallableArgumentFacts, CheckedLiteralEntry, CheckedOperandAccess, CheckedSequenceRead, CheckedTextInput,
    CloneReceiverStep, CollectionCallKind, FrameCarrierRead, FrameDemandFacts, NativeCallFacts, NominalFrameFacts,
    NominalFrameVersion, NominalOperationDirectory, StaticCollectionOperation,
};

/// Find the recent demand capabilities and operation directory mode in the same pass.
pub(super) fn additional_read_version(frames: &[NominalFrameFacts]) -> (Option<Version>, NominalOperationDirectory) {
    let mut required = None;
    let mut issued = false;
    let mut absent = false;
    let mut nonempty = false;
    let mut compact = None;
    for frame in frames {
        compact = compact.max(compact_frame_version(&frame.demands));
        if compact.is_some() {
            continue;
        }
        match &frame.demands.operation_sites {
            Some(directory) => {
                issued = true;
                nonempty |= !directory.sites.is_empty() || !directory.operations.is_empty();
            }
            None => absent = true,
        }
        if required < Some(Version::TypedCallableDefaults) {
            required = required.max(recent_frame_version(&frame.demands));
        }
    }
    if compact.is_some() {
        return (compact, NominalOperationDirectory::Compact);
    }
    let directory = if !issued {
        NominalOperationDirectory::Absent
    } else if absent || nonempty {
        NominalOperationDirectory::Compact
    } else {
        NominalOperationDirectory::Empty
    };
    (required, directory)
}

/// Find the profile of a demand that only a frame with a compact operation directory can record.
fn compact_frame_version(demands: &FrameDemandFacts) -> Option<Version> {
    if demands
        .collection_calls
        .iter()
        .any(|call| changes_whole_items(&call.kind))
        || demands.native_calls.iter().any(passes_static_storage)
    {
        return Some(Version::StoragePlaces);
    }
    let reversed = demands.static_collections.iter().any(|read| read.reversed);
    reversed.then_some(Version::CompactOperationSites)
}

/// Whether a loop changes the items of a whole collection or of its field in place.
fn changes_whole_items(call: &CollectionCallKind) -> bool {
    matches!(
        call,
        CollectionCallKind::ProjectedCursor { source, writable: true, .. }
            if source.access == CheckedOperandAccess::Direct
    )
}

/// Whether a call passes an owned copy of static storage.
fn passes_static_storage(call: &NativeCallFacts) -> bool {
    call.operands
        .iter()
        .any(|operand| operand.value == CheckedTextInput::Static)
}

/// Classify each checked demand family once. The version belongs to the newest feature the frame actually uses.
fn recent_frame_version(demands: &FrameDemandFacts) -> Option<Version> {
    if !demands.callable_defaults.parameters.is_empty() || !demands.callable_defaults.supplies.is_empty() {
        return Some(Version::TypedCallableDefaults);
    }
    let mut required = None;
    for item in &demands.callable_items {
        let version = if item.original {
            Version::DecoratedItems
        } else {
            Version::CallableItems
        };
        required = required.max(Some(version));
    }
    for call in &demands.collection_calls {
        required = required.max(collection_version(&call.kind));
    }
    for call in &demands.native_calls {
        required = required.max(native_call_version(call));
    }
    for read in &demands.static_collections {
        required = required.max(static_collection_version(read.operation));
    }
    for closure in &demands.closures {
        if closure.formats.iter().any(|format| !format.indexed.is_empty()) {
            required = required.max(Some(Version::FrozenObservations));
        }
        if closure.capture_sources.iter().any(|source| source.is_projected()) {
            required = required.max(Some(Version::ProjectedCaptures));
        }
    }
    if demands.formats.iter().any(|format| !format.indexed.is_empty()) {
        required = required.max(Some(Version::FrozenObservations));
    }
    if demands.static_accesses.iter().any(|read| read.is_callable_cell()) {
        required = required.max(Some(Version::StaticSnapshotsAndConversions));
    }
    if demands
        .carriers
        .iter()
        .any(|read| matches!(read, FrameCarrierRead::StoredWalk(_)))
    {
        required = required.max(Some(Version::CallableDefaults));
    }
    if demands
        .callable_arguments
        .iter()
        .any(CallableArgumentFacts::uses_scoped_argument)
    {
        required = required.max(Some(Version::ScopedCallableArguments));
    }
    for operand in demands.native_operands() {
        let version = path_version(&operand.indexed_field);
        let final_index = matches!(operand.indexed_field.last(), Some(CloneReceiverStep::Index(_)));
        required = required
            .max(version)
            .max(final_index.then_some(Version::IndexedOperands));
    }
    for clone in &demands.clone_calls {
        required = required.max(path_version(&clone.projection));
    }
    required
}

/// Match the minimum recent version for the checked collection operation, including its selected operands.
fn collection_version(operation: &CollectionCallKind) -> Option<Version> {
    match operation {
        CollectionCallKind::Race(_) => Some(Version::RaceCallbacks),
        CollectionCallKind::GeneratorMember(_)
        | CollectionCallKind::GeneratorExpression(_)
        | CollectionCallKind::GeneratorZip(_) => Some(Version::GeneratorOperations),
        CollectionCallKind::ListGenerator { .. } => Some(Version::ListGeneratorCalls),
        CollectionCallKind::FrozenGenerator(_) => Some(Version::FrozenObservations),
        CollectionCallKind::SpreadLiteral { entries, .. } => {
            let mut plain_spread = false;
            for entry in entries {
                match entry {
                    CheckedLiteralEntry::FrozenSetSpread(_) => return Some(Version::FrozenObservations),
                    CheckedLiteralEntry::Spread(_) => plain_spread = true,
                    _ => {}
                }
            }
            (!plain_spread).then_some(Version::TypedHashEntries)
        }
        CollectionCallKind::Read { operation, .. } => match operation {
            CheckedSequenceRead::IndexAfterSlice => Some(Version::StaticSnapshotsAndConversions),
            CheckedSequenceRead::MatchIndex(_) => Some(Version::IndexedMatchAndTuple),
            _ => None,
        },
        CollectionCallKind::Method(method) if method.receiver_path.is_some() => {
            if method.method.mutates_indexed_hashed_receiver() {
                Some(Version::StaticMatches)
            } else if method.method.reads_indexed_hashed_receiver() {
                Some(Version::CallableDefaults)
            } else {
                Some(Version::ProjectedVectorMethods)
            }
        }
        CollectionCallKind::IndexedCompare { operands, .. } => {
            if operands.iter().any(|operand| {
                matches!(
                    operand.access,
                    CheckedOperandAccess::Index { .. } | CheckedOperandAccess::Slice
                )
            }) {
                Some(Version::ElementComparisons)
            } else {
                Some(Version::IndexedOperands)
            }
        }
        CollectionCallKind::ProjectedCursor { .. } => Some(Version::ProjectedCursors),
        CollectionCallKind::IndexedAssignment(_) => Some(Version::NestedAssignments),
        CollectionCallKind::Contains(fields) | CollectionCallKind::ContainsOperand { fields, .. }
            if !fields.is_empty() =>
        {
            Some(Version::SequenceObservations)
        }
        CollectionCallKind::IndexedMatch(_) => Some(Version::IndexedMatches),
        CollectionCallKind::IndexedOperand(_) => Some(Version::IndexedOperands),
        CollectionCallKind::CarrierRead(read) if read.fallback_operand.is_some() => {
            Some(Version::CarrierFallbackOperands)
        }
        CollectionCallKind::WriteIndex { operands, .. } if !operands.is_empty() => Some(Version::IndexedWriteOperands),
        CollectionCallKind::StoreField { operand: Some(_), .. } => Some(Version::IndexedWriteOperands),
        _ => None,
    }
}

/// Keep native selector, receiver and default requirements in model version order.
fn native_call_version(call: &NativeCallFacts) -> Option<Version> {
    if call.uses_indexed_sequence_operation() {
        Some(Version::IndexedSequenceOperations)
    } else if call.string_conversion_receiver().is_some() {
        Some(Version::StaticSnapshotsAndConversions)
    } else if call.uses_ordinary_defaults() {
        Some(Version::OrdinaryDefaults)
    } else if call.stored_reconstruction_arguments().is_some()
        || call.indexed_list_length().is_some()
        || call.indexed_observation().is_some()
    {
        Some(Version::CallableDefaults)
    } else if call.native_constructor {
        Some(Version::NativeRecordConstructors)
    } else if call
        .receiver_operand()
        .is_some_and(|operand| matches!(operand.access, CheckedOperandAccess::IndexedField { .. }))
    {
        Some(Version::NestedAssignments)
    } else if call.nonlocal_sequence_input().is_some() {
        Some(Version::SequenceObservations)
    } else if call.uses_associated_application() {
        Some(Version::AssociatedApplications)
    } else if call.future_site.is_some() {
        Some(Version::FutureSites)
    } else if call.has_method_selection() || call.static_trait_receiver().is_some() {
        Some(Version::SelectedMethods)
    } else {
        None
    }
}

/// Choose the record family that can describe the static collection guard.
fn static_collection_version(operation: StaticCollectionOperation) -> Option<Version> {
    if operation.uses_whole_cell_selection() {
        return Some(Version::StaticSnapshotsAndConversions);
    }
    match operation {
        StaticCollectionOperation::StructuralComparison(_) => Some(Version::GuardedStructuralComparisons),
        StaticCollectionOperation::SetWrite(_) => Some(Version::GuardedSetWrites),
        StaticCollectionOperation::PatternMatch => Some(Version::StaticMatches),
        StaticCollectionOperation::DictionaryEntry => Some(Version::GuardedEntries),
        StaticCollectionOperation::TextComparison(_)
        | StaticCollectionOperation::FieldCopy
        | StaticCollectionOperation::Format(_)
        | StaticCollectionOperation::DictionaryWrite(_) => Some(Version::StaticObservations),
        _ => None,
    }
}

/// Select the newest extension used by one checked operand or clone projection.
fn path_version(path: &[CloneReceiverStep]) -> Option<Version> {
    let mut required = None;
    for step in path {
        match step {
            CloneReceiverStep::LiteralIndex(_) => return Some(Version::LiteralIndexPaths),
            CloneReceiverStep::TupleField(_) => required = Some(Version::IndexedMatchAndTuple),
            _ => {}
        }
    }
    required
}
