//! Project authored nominal-frame inputs through the same typed dictionary as checked Body IR.

use incan_semantics_core::body_ir::{CheckedForeignCall, TypeMetadataOperation, TypeMetadataTarget};
use incan_semantics_core::{
    CanonicalSymbolId, IncanType, decode_checked_declaration_identity, encode_checked_declaration_identity,
};
use internal_models_native::namespace_nominal_records::{
    CallableArgumentSource, CheckedSequenceRead, CheckedTextInput, CloneCallFacts, CloneReceiverStep,
    ClosureFrameFacts, CollectionCallKind, FrameCarrierRead, FrameDemandFacts, FrameMemberRead, FrameMemberReceiver,
    FrameStorageFacts, GenericCallFacts, NativeCallFacts, NominalFrameFacts, NominalFrameVersion, TextLoopFacts,
    decode_nominal_frame_atoms, encode_nominal_frame_atoms,
};

use super::super::{Cell, Project, read_fields, to_atom, to_cell};
use super::field;

#[path = "nominal_closure_sites.rs"]
mod closure_sites;
use closure_sites::{project_callable_argument, project_closure, restore_callable_argument, restore_closure};

#[path = "nominal_collections.rs"]
mod collections;
use collections::{project_collection_call, project_external_order, restore_collection_call, restore_external_order};

#[path = "nominal_native_calls.rs"]
mod native_calls;
use native_calls::{project_native_call, restore_native_call};

#[path = "nominal_spread_entries.rs"]
mod spread_entries;

#[path = "nominal_static_methods.rs"]
mod static_methods;
use static_methods::{
    project_static_access, project_static_collection_read, project_static_method, project_static_write,
    restore_static_access, restore_static_collection_read, restore_static_method, restore_static_write,
};

#[path = "nominal_clone_calls.rs"]
mod clone_calls;
use clone_calls::{project_clone_call, restore_clone_call};

#[path = "nominal_runtime_facts.rs"]
mod runtime_facts;

#[path = "nominal_recent_versions.rs"]
mod recent_versions;
use recent_versions::additional_read_version;

const FRAMES: u64 = field(b"frames");

/// Publish checked type and member facts without serializing an executable body.
pub fn encode_nominal_frames(frames: &[NominalFrameFacts]) -> Result<Vec<u8>, String> {
    let version = if let Some(version) = additional_read_version(frames) {
        version
    } else if frames.iter().any(|frame| {
        frame.demands.owned_clones.iter().any(|copy| copy.tuple_slot.is_some())
            || frame.demands.collection_calls.iter().any(
                |call| matches!(&call.kind, CollectionCallKind::Method(method) if !method.projected_inputs.is_empty()),
            )
    }) {
        NominalFrameVersion::CollectionOperands
    } else if frames.iter().any(|frame| {
        frame.demands.native_calls.iter().any(|call| {
            call.receiver_operand().is_some_and(|operand| {
                matches!(
                    operand.access,
                    internal_models_native::namespace_nominal_records::CheckedOperandAccess::Index { .. }
                )
            })
        })
    }) {
        NominalFrameVersion::IndexedReceivers
    } else if frames.iter().any(|frame| frame.demands.storage.text_loops.is_some()) {
        NominalFrameVersion::TextCheckpoints
    } else if frames.iter().any(|frame| {
        frame.demands.collection_calls.iter().any(|call| {
            matches!(&call.kind,
                CollectionCallKind::Method(method) if method.receiver_index.is_some()
            )
        })
    }) {
        NominalFrameVersion::IndexedMethods
    } else if frames.iter().any(|frame| {
        frame
            .demands
            .native_calls
            .iter()
            .any(NativeCallFacts::uses_callable_parameter)
            || frame
                .demands
                .callable_arguments
                .iter()
                .any(|argument| matches!(argument.source, CallableArgumentSource::Local(_)))
    }) {
        NominalFrameVersion::CallableInputs
    } else if frames.iter().any(|frame| {
        frame
            .demands
            .native_calls
            .iter()
            .any(|call| call.uses_variant_operands() || call.uses_associated_call())
            || frame.demands.collection_calls.iter().any(|call| {
                matches!(
                    call.kind,
                    CollectionCallKind::TupleOperand(_)
                        | CollectionCallKind::BytesAsSlice(_)
                        | CollectionCallKind::ProjectedReturn(_)
                )
            })
    }) {
        NominalFrameVersion::OwnedBoundaries
    } else if frames.iter().any(|frame| has_payload_steps(&frame.demands)) {
        NominalFrameVersion::CheckedPayloads
    } else if frames.iter().any(|frame| {
        frame
            .demands
            .native_calls
            .iter()
            .any(NativeCallFacts::uses_constructor_defaults)
    }) {
        NominalFrameVersion::ConstructorDefaults
    } else if frames.iter().any(|frame| {
        !frame.demands.static_collections.is_empty()
            || frame
                .demands
                .collection_calls
                .iter()
                .any(|call| matches!(call.kind, CollectionCallKind::Repeat(_)))
    }) {
        NominalFrameVersion::StaticCollectionReads
    } else if frames.iter().any(|frame| {
        use internal_models_native::namespace_nominal_records::CheckedSequenceBuiltin;
        frame
            .demands
            .native_calls
            .iter()
            .any(|call| call.numeric_resize().is_some())
            || frame.demands.collection_calls.iter().any(|call| {
                matches!(
                    call.kind,
                    CollectionCallKind::SequenceBuiltin {
                        builtin: CheckedSequenceBuiltin::Minimum | CheckedSequenceBuiltin::Maximum,
                        ..
                    }
                )
            })
    }) {
        NominalFrameVersion::ScalarSelections
    } else if frames.iter().any(|frame| {
        frame
            .demands
            .collection_calls
            .iter()
            .any(|call| matches!(call.kind, CollectionCallKind::ProjectedCompare { .. }))
    }) {
        NominalFrameVersion::ProjectedComparisons
    } else if frames.iter().any(|frame| !frame.demands.static_writes.is_empty()) {
        NominalFrameVersion::StaticFieldWrites
    } else if frames.iter().any(|frame| has_indexed_fields(&frame.demands)) {
        NominalFrameVersion::IndexedFields
    } else if frames.iter().any(|frame| {
        !frame.demands.static_accesses.is_empty()
            || frame
                .demands
                .collection_calls
                .iter()
                .any(|call| matches!(call.kind, CollectionCallKind::Enumerate { .. }))
    }) {
        NominalFrameVersion::EnumerationAndSnapshot
    } else if frames.iter().any(|frame| {
        frame.demands.collection_calls.iter().any(|call| {
            matches!(call.kind, CollectionCallKind::SpreadLiteral { .. })
                || matches!(&call.kind, CollectionCallKind::StoreField { fields, .. } if fields.is_empty())
        })
    }) {
        NominalFrameVersion::AggregateSpread
    } else if frames.iter().any(|frame| {
        frame
            .demands
            .static_methods
            .iter()
            .any(|call| call.projection.is_some())
    }) {
        NominalFrameVersion::StaticProjection
    } else if frames
        .iter()
        .any(|frame| frame.demands.clone_calls.iter().any(|call| !call.projection.is_empty()))
    {
        NominalFrameVersion::ProjectedClone
    } else if frames.iter().any(|frame| {
        frame
            .demands
            .collection_calls
            .iter()
            .any(|call| matches!(call.kind, CollectionCallKind::CarrierWrite { .. }))
    }) {
        NominalFrameVersion::CarrierWrite
    } else if frames
        .iter()
        .any(|frame| frame.demands.runtime_calls.iter().any(|call| call.local.is_some()))
    {
        NominalFrameVersion::TypedRuntime
    } else if frames.iter().any(|frame| {
        frame
            .demands
            .native_calls
            .iter()
            .any(NativeCallFacts::uses_method_arguments)
    }) {
        NominalFrameVersion::MethodArguments
    } else if frames.iter().any(|frame| {
        frame.demands.collection_calls.iter().any(|call| {
            matches!(
                call.kind,
                CollectionCallKind::Read {
                    operation: CheckedSequenceRead::BorrowElement { .. },
                    ..
                }
            )
        })
    }) {
        NominalFrameVersion::ProjectedReads
    } else if frames.iter().any(|frame| {
        frame
            .demands
            .closures
            .iter()
            .any(ClosureFrameFacts::uses_capture_sources)
    }) {
        NominalFrameVersion::ClosureCaptures
    } else if frames.iter().any(|frame| {
        frame
            .demands
            .native_calls
            .iter()
            .any(NativeCallFacts::uses_operand_projection)
    }) {
        NominalFrameVersion::OperandProjections
    } else if frames.iter().any(|frame| {
        frame.demands.collection_calls.iter().any(|call| {
            matches!(
                call.kind,
                CollectionCallKind::Compare { .. }
                    | CollectionCallKind::SequenceBuiltin { .. }
                    | CollectionCallKind::FrozenSnapshot
            )
        })
    }) {
        NominalFrameVersion::SequenceOperations
    } else if frames.iter().any(|frame| {
        !frame.demands.rust_items.is_empty()
            || frame
                .demands
                .collection_calls
                .iter()
                .any(|call| matches!(call.kind, CollectionCallKind::CarrierRead(_)))
    }) {
        NominalFrameVersion::OperandReads
    } else if frames.iter().any(|frame| !frame.demands.static_methods.is_empty()) {
        NominalFrameVersion::StaticMethods
    } else if frames.iter().any(|frame| {
        frame
            .demands
            .native_calls
            .iter()
            .any(NativeCallFacts::uses_source_boundary)
            || frame.demands.collection_calls.iter().any(|call| {
                matches!(
                    call.kind,
                    CollectionCallKind::Read {
                        operation: CheckedSequenceRead::BorrowText(_),
                        ..
                    }
                )
            })
    }) {
        NominalFrameVersion::SourceBoundaries
    } else if frames.iter().any(|frame| {
        !frame.demands.owned_clones.is_empty()
            || frame.demands.collection_calls.iter().any(|call| {
                matches!(
                    call.kind,
                    CollectionCallKind::Read { .. } | CollectionCallKind::Concatenate { .. }
                )
            })
    }) {
        NominalFrameVersion::SequenceReads
    } else if frames.iter().any(|frame| {
        !frame.demands.formats.is_empty()
            || frame.demands.closures.iter().any(|closure| !closure.formats.is_empty())
            || frame
                .demands
                .collection_calls
                .iter()
                .any(|call| matches!(call.kind, CollectionCallKind::Method(_)))
    }) {
        NominalFrameVersion::SelectedEffects
    } else if frames.iter().any(|frame| {
        frame.demands.native_calls.iter().any(|call| !call.operands.is_empty())
            || frame
                .demands
                .collection_calls
                .iter()
                .any(|call| matches!(call.kind, CollectionCallKind::BorrowedCursor { .. }))
    }) {
        NominalFrameVersion::NativeOperands
    } else if frames.iter().any(|frame| {
        frame.demands.collection_calls.iter().any(|call| match &call.kind {
            CollectionCallKind::Length(fields) => fields.is_empty(),
            CollectionCallKind::WriteIndex { .. }
            | CollectionCallKind::SliceCursor { .. }
            | CollectionCallKind::ClonePlace(_)
            | CollectionCallKind::HashLiteral { .. }
            | CollectionCallKind::StoreField { .. } => true,
            _ => false,
        })
    }) {
        NominalFrameVersion::CollectionAccess
    } else if frames.iter().any(|frame| {
        frame
            .demands
            .collection_calls
            .iter()
            .any(|call| matches!(call.kind, CollectionCallKind::DictionaryDefault(_)))
    }) {
        NominalFrameVersion::DictionaryDefault
    } else if frames.iter().any(|frame| {
        frame
            .demands
            .closures
            .iter()
            .any(|closure| !closure.branches.is_empty())
    }) {
        NominalFrameVersion::ConditionalClosure
    } else if frames.iter().any(|frame| {
        frame
            .demands
            .closures
            .iter()
            .any(|closure| !closure.shared_text.is_empty())
    }) {
        NominalFrameVersion::SharedClosure
    } else if frames.iter().any(|frame| {
        frame
            .demands
            .collection_calls
            .iter()
            .any(|call| matches!(call.kind, CollectionCallKind::Length(_)))
    }) {
        NominalFrameVersion::ListField
    } else if frames.iter().any(|frame| {
        frame
            .demands
            .collection_calls
            .iter()
            .any(|call| call.kind.uses_iterator())
    }) {
        NominalFrameVersion::ListIterator
    } else if frames.iter().any(|frame| !frame.demands.clone_calls.is_empty()) {
        NominalFrameVersion::Clone
    } else if frames
        .iter()
        .any(|frame| !frame.demands.collection_calls.is_empty() || !frame.demands.external_order.is_empty())
    {
        NominalFrameVersion::List
    } else if frames
        .iter()
        .any(|frame| frame.demands.native_calls.iter().any(|call| call.receiver.is_some()))
    {
        NominalFrameVersion::CompiledMethod
    } else if frames.iter().any(|frame| {
        frame
            .demands
            .native_calls
            .iter()
            .any(|call| matches!(call.target.origin, incan_semantics_core::SymbolOrigin::Package { .. }))
    }) {
        NominalFrameVersion::CompiledCall
    } else if frames.iter().any(|frame| !frame.demands.native_calls.is_empty()) {
        NominalFrameVersion::NativeCall
    } else if frames
        .iter()
        .any(|frame| !frame.demands.closures.is_empty() || !frame.demands.callable_arguments.is_empty())
    {
        NominalFrameVersion::Closure
    } else if frames.iter().any(|frame| !frame.demands.field_tables.is_empty()) {
        NominalFrameVersion::Metadata
    } else if frames.iter().any(|frame| !frame.demands.foreign_calls.is_empty()) {
        NominalFrameVersion::Foreign
    } else {
        NominalFrameVersion::Storage
    };
    let rows = frames.iter().map(|frame| {
        Ok::<_, String>(Cell::Tuple(vec![
            frame.owner.project(),
            Cell::Text(encode_checked_declaration_identity(&frame.canonical)),
            frame.local_count.project(),
            Cell::List(frame.generic_calls.iter().map(project_generic_call).collect()),
            project_demands(&frame.demands, version)?,
        ]))
    });
    encode_nominal_frame_atoms(
        &to_atom(Cell::Record(vec![(
            FRAMES,
            Cell::List(rows.collect::<Result<_, _>>()?),
        )])),
        version,
    )
}

/// Project the checked target locator and open type arguments needed by the generic layout worklist.
fn project_generic_call(call: &GenericCallFacts) -> Cell {
    Cell::Tuple(vec![
        call.target.as_ref().map(encode_checked_declaration_identity).project(),
        call.receiver.project(),
        IncanType::project_list(&call.arguments),
        call.rebindable.project(),
    ])
}

/// Whether a frame reaches an indexed field through any of its checked operand boundaries.
fn has_indexed_fields(demands: &FrameDemandFacts) -> bool {
    demands
        .native_calls
        .iter()
        .flat_map(|call| &call.operands)
        .any(|operand| !operand.indexed_field.is_empty())
        || demands.collection_calls.iter().any(|call| match &call.kind {
            CollectionCallKind::IndexedFieldValue { .. } => true,
            CollectionCallKind::SpreadLiteral { entries, .. } => entries
                .iter()
                .flat_map(|entry| entry.operands())
                .any(|operand| !operand.indexed_field.is_empty()),
            CollectionCallKind::CarrierWrite { payload, .. } => !payload.indexed_field.is_empty(),
            _ => false,
        })
}

/// Whether a typed argument, guarded operation or carrier construction needs its narrowed source.
fn has_payload_steps(demands: &FrameDemandFacts) -> bool {
    let uses_steps =
        |input: &internal_models_native::namespace_nominal_records::NativeOperandFacts| !input.payload_steps.is_empty();
    if demands
        .native_calls
        .iter()
        .any(|call| call.receiver_operand().is_some())
    {
        return true;
    }
    demands
        .native_calls
        .iter()
        .flat_map(|call| &call.operands)
        .any(uses_steps)
        || demands
            .static_writes
            .iter()
            .filter_map(|write| write.operand.as_ref())
            .any(uses_steps)
        || demands
            .static_collections
            .iter()
            .flat_map(|read| &read.operands)
            .any(uses_steps)
        || demands.collection_calls.iter().any(|call| match &call.kind {
            CollectionCallKind::CarrierWrite { payload, .. }
            | CollectionCallKind::Enumerate { source: payload }
            | CollectionCallKind::Repeat(Some(payload))
            | CollectionCallKind::IndexedFieldValue { source: payload, .. } => uses_steps(payload),
            CollectionCallKind::SpreadLiteral { entries, .. } => {
                entries.iter().flat_map(|entry| entry.operands()).any(uses_steps)
            }
            _ => false,
        })
}

/// Decode the exact ordered frame facts of a selected source revision.
pub fn decode_nominal_frames(bytes: &[u8]) -> Result<Vec<NominalFrameFacts>, String> {
    let (value, version) = decode_nominal_frame_atoms(bytes)?;
    let Cell::Record(fields) = to_cell(value)? else {
        return Err("expected the namespace nominal frame record".into());
    };
    let [frames] = read_fields(fields, [FRAMES])?;
    let Cell::List(rows) = frames else {
        return Err("expected a namespace nominal frame list".into());
    };
    let frames = rows
        .into_iter()
        .map(|row| restore_frame(row, version))
        .collect::<Result<Vec<_>, _>>()?;
    if frames.windows(2).any(|pair| pair[0].owner >= pair[1].owner) {
        return Err("invalid or duplicate namespace nominal frame order".into());
    }
    Ok(frames)
}

/// Restore the checked member, carrier and generic demands for this exact frame.
fn restore_frame(row: Cell, version: NominalFrameVersion) -> Result<NominalFrameFacts, String> {
    let Cell::Tuple(fields) = row else {
        return Err("expected a namespace nominal frame tuple".into());
    };
    let [owner, canonical, local_count, calls, demands] =
        fields.try_into().map_err(|_| "invalid namespace nominal frame tuple")?;
    let owner = String::restore(owner)?;
    let local_count = usize::restore(local_count)?;
    if owner.is_empty() {
        return Err("invalid namespace nominal frame owner".into());
    }
    let Cell::List(calls) = calls else {
        return Err("invalid namespace nominal generic calls".into());
    };
    let demands = restore_demands(demands, version)?;
    validate_demand_slots(&demands, local_count)?;
    Ok(NominalFrameFacts {
        owner,
        canonical: restore_identity(&String::restore(canonical)?)?,
        local_count,
        generic_calls: calls.into_iter().map(restore_generic_call).collect::<Result<_, _>>()?,
        demands,
    })
}

/// Nominal specialization can change types at published slots but preserves the authored slot count.
fn validate_demand_slots(demands: &FrameDemandFacts, locals: usize) -> Result<(), String> {
    let invalid = |slot| slot >= locals;
    let invalid_operand = |operand: &internal_models_native::namespace_nominal_records::NativeOperandFacts| {
        matches!(operand.value, CheckedTextInput::Local { slot, .. } if invalid(slot))
            || matches!(operand.access, internal_models_native::namespace_nominal_records::CheckedOperandAccess::Index {
                key: CheckedTextInput::Local { slot, .. }, ..
            } if invalid(slot))
            || operand.indexed_field.iter().any(|step| {
                matches!(
                    step, internal_models_native::namespace_nominal_records::CloneReceiverStep::Index(
                        CheckedTextInput::Local { slot, .. }
                    ) if invalid(*slot)
                )
            })
    };
    if demands
        .storage
        .text_loops
        .as_deref()
        .is_some_and(|loops| loops.iter().any(|facts| facts.roots.iter().copied().any(invalid)))
    {
        return Err("invalid namespace text checkpoint root".into());
    }
    if demands.runtime_calls.iter().any(|call| call.local.is_some_and(invalid))
        || demands.static_writes.iter().any(|write| write.operand.as_ref().is_some_and(invalid_operand))
        || demands.static_collections.iter().any(|read| {
            read.result.is_some_and(invalid)
                || read.operands.iter().any(invalid_operand)
                || read.match_bindings.iter().any(|binding| invalid(binding.local))
        })
        || demands
        .receiver_aliases
        .iter()
        .any(|&(local, source)| invalid(local) || invalid(source))
        || demands.carriers.iter().any(|read| match read {
            FrameCarrierRead::Iteration(Some(slot)) | FrameCarrierRead::MatchBinding(slot) | FrameCarrierRead::StoredWalk(slot) => invalid(*slot),
            _ => false,
        })
        || demands.members.iter().any(|read| match &read.receiver {
            FrameMemberReceiver::Local(slot) | FrameMemberReceiver::Fields { local: slot, .. } => invalid(*slot),
            FrameMemberReceiver::Token(_) => false,
        })
        || demands.native_calls.iter().any(|call| {
            call.result.is_some_and(invalid)
                || call.receiver.is_some_and(invalid)
                || call.operands.iter().any(invalid_operand)
        })
        || demands.collection_calls.iter().any(|call| {
            invalid(call.local)
                || matches!(call.kind, CollectionCallKind::SliceCursor { item } | CollectionCallKind::BorrowedCursor { item, .. }
                    | CollectionCallKind::ProjectedCursor { item, .. } if invalid(item))
                || matches!(&call.kind, CollectionCallKind::ProjectedCursor { source, .. } if invalid_operand(source))
                || matches!(&call.kind, CollectionCallKind::FrozenGenerator(facts) if invalid(facts.item))
                || matches!(&call.kind, CollectionCallKind::GeneratorMember(facts)
                    if facts.result.is_some_and(invalid) || facts.arguments.iter().any(invalid_operand))
                || matches!(&call.kind, CollectionCallKind::GeneratorExpression(facts)
                    if invalid(facts.item) || invalid_operand(&facts.source))
                || matches!(&call.kind, CollectionCallKind::GeneratorZip(inputs) if inputs.iter().any(invalid_operand))
                || call.kind.uses_iterator()
                    && i64::try_from(call.local)
                        .ok()
                        .and_then(|slot| slot.checked_add(1))
                        .is_none_or(|slot| !demands.storage.taking.contains(&slot))
                || matches!(&call.kind, CollectionCallKind::Method(method) if method.result.is_some_and(invalid)
                    || method.receiver_index.iter().chain(&method.inputs).any(|input| matches!(input, CheckedTextInput::Local { slot, .. } if invalid(*slot)))
                    || method.projected_inputs.iter().any(invalid_operand)
                    || method.receiver_path.as_ref().is_some_and(invalid_operand))
                || matches!(&call.kind, CollectionCallKind::WriteIndex { operands, .. } | CollectionCallKind::IndexedAssignment(operands)
                    if operands.iter().any(invalid_operand))
                || matches!(&call.kind, CollectionCallKind::StoreField { operand: Some(operand), .. } if invalid_operand(operand))
                || matches!(call.kind, CollectionCallKind::Read {
                    operation: CheckedSequenceRead::Index(CheckedTextInput::Local { slot, .. })
                        | CheckedSequenceRead::BorrowText(CheckedTextInput::Local { slot, .. })
                        | CheckedSequenceRead::MatchIndex(CheckedTextInput::Local { slot, .. })
                        | CheckedSequenceRead::BorrowElement { key: CheckedTextInput::Local { slot, .. }, .. }, ..
                } if invalid(slot))
                || matches!(call.kind, CollectionCallKind::Concatenate { inputs } if
                    inputs.iter().any(|input| matches!(input, CheckedTextInput::Local { slot, .. } if invalid(*slot))))
                || matches!(call.kind, CollectionCallKind::Compare { right, .. } | CollectionCallKind::ProjectedCompare { right, .. } if invalid(right))
                || matches!(&call.kind, CollectionCallKind::SpreadLiteral { entries, .. }
                    if entries.iter().flat_map(|entry| entry.operands()).any(invalid_operand))
                || matches!(&call.kind, CollectionCallKind::IndexedCompare { operands, .. } if operands.iter().any(invalid_operand))
                || matches!(&call.kind, CollectionCallKind::IndexedFieldValue { source, .. } | CollectionCallKind::IndexedOperand(source) | CollectionCallKind::IndexedMatch(source)
                    if invalid_operand(source))
                || matches!(&call.kind, CollectionCallKind::Enumerate { source } if invalid_operand(source))
                || matches!(&call.kind, CollectionCallKind::CarrierWrite { payload, .. }
                    | CollectionCallKind::Repeat(Some(payload))
                    | CollectionCallKind::TupleOperand(payload)
                    | CollectionCallKind::BytesAsSlice(payload)
                    | CollectionCallKind::ProjectedReturn(payload)
                    if invalid_operand(payload))
                || matches!(&call.kind, CollectionCallKind::CarrierRead(read) if
                    matches!(read.fallback, Some(CheckedTextInput::Local { slot, .. }) if invalid(slot))
                    || read.fallback_operand.iter().any(invalid_operand))
        })
        || demands.callable_items.iter().any(|item| invalid(item.destination))
        || demands.formats.iter().chain(demands.closures.iter().flat_map(|closure| &closure.formats)).any(|format| {
            invalid(format.local) || format.indexed.iter().any(|step| {
                matches!(step.index_input(), Some(CheckedTextInput::Local { slot, .. }) if invalid(slot))
            })
        })
        || demands.owned_clones.iter().any(|clone| invalid(clone.local))
        || demands.clone_calls.iter().any(|call| {
            invalid(call.local)
                || call.projection.iter().any(|step| matches!(
                    step,
                    CloneReceiverStep::Index(CheckedTextInput::Local { slot, .. }) if invalid(*slot)
                ))
        })
        || demands
            .closures
            .iter()
            .any(|closure| {
                invalid(closure.destination)
                    || closure.captures.iter().copied().any(invalid)
                    || closure.capture_sources.iter().any(|source| invalid(source.source))
            })
        || demands.closures.windows(2).any(|pair| {
            pair[0].lexical_address().cmp(pair[1].lexical_address()) != std::cmp::Ordering::Less
                || pair[0].root_statement() == pair[1].root_statement()
                    && (pair[0].branches.is_empty() || pair[1].branches.is_empty())
        })
        || closure_sites::invalid_callable_arguments(&demands.callable_arguments, &demands.closures, invalid)
        || demands
            .storage
            .polls
            .iter()
            .chain(&demands.storage.taking)
            .chain(&demands.storage.pairs)
            .any(|&slot| usize::try_from(slot).map_or(true, |slot| slot == 0 || slot > locals))
        || demands
            .storage
            .taking
            .iter()
            .any(|slot| !demands.storage.polls.contains(slot))
    {
        return Err("namespace demand names a local outside its authored frame".into());
    }
    Ok(())
}

/// Keep frame demands in source traversal order while preserving typed carrier inputs.
fn project_demands(demands: &FrameDemandFacts, version: NominalFrameVersion) -> Result<Cell, String> {
    let mut storage = vec![
        i64::project_list(&demands.storage.polls),
        i64::project_list(&demands.storage.taking),
        i64::project_list(&demands.storage.pairs),
    ];
    if version.has_text_checkpoints() {
        let loops = demands.storage.text_loops.as_deref().map_or(Cell::None, |loops| {
            let rows = loops
                .iter()
                .map(|facts| {
                    Cell::Tuple(vec![
                        facts.scope.project(),
                        facts.start.project(),
                        usize::project_list(&facts.roots),
                    ])
                })
                .collect();
            Cell::Some(Box::new(Cell::List(rows)))
        });
        storage.push(loops);
    }
    let mut fields = vec![
        demands.generator.project(),
        <(usize, usize)>::project_list(&demands.receiver_aliases),
        Cell::List(demands.carriers.iter().map(project_carrier_read).collect()),
        Cell::List(demands.members.iter().map(project_member_read).collect()),
        runtime_facts::project(&demands.runtime_calls, version),
        Cell::Tuple(storage),
    ];
    if version.has_foreign() {
        fields.push(Cell::List(
            demands.foreign_calls.iter().map(project_foreign_call).collect(),
        ));
    }
    if version.has_field_tables() {
        fields.push(Cell::List(
            demands
                .field_tables
                .iter()
                .map(project_field_table)
                .collect::<Result<_, _>>()?,
        ));
    }
    if version.has_closures() {
        fields.push(Cell::List(
            demands
                .closures
                .iter()
                .map(|closure| project_closure(closure, version))
                .collect(),
        ));
        fields.push(Cell::List(
            demands
                .callable_arguments
                .iter()
                .map(|argument| project_callable_argument(argument, version))
                .collect(),
        ));
    }
    if version.has_native_calls() {
        fields.push(Cell::List(
            demands
                .native_calls
                .iter()
                .map(|call| project_native_call(call, version))
                .collect(),
        ));
    }
    if version.has_collection_calls() {
        fields.push(Cell::List(
            demands
                .collection_calls
                .iter()
                .map(|call| project_collection_call(call, version))
                .collect(),
        ));
        fields.push(Cell::List(
            demands.external_order.iter().map(project_external_order).collect(),
        ));
    }
    if version.has_clone_calls() {
        fields.push(Cell::List(
            demands
                .clone_calls
                .iter()
                .map(|call| project_clone_call(call, version))
                .collect(),
        ));
    }
    if version.has_selected_effects() {
        fields.push(collections::project_formats(&demands.formats, version));
    }
    if version.has_sequence_reads() {
        fields.push(collections::project_owned_clones(&demands.owned_clones, version));
    }
    if version.has_static_methods() {
        fields.push(Cell::List(
            demands
                .static_methods
                .iter()
                .map(|call| project_static_method(call, version))
                .collect(),
        ));
    }
    if version.has_operand_reads() {
        fields.push(String::project_list(&demands.rust_items));
    }
    if version.has_static_accesses() {
        fields.push(Cell::List(
            demands.static_accesses.iter().map(project_static_access).collect(),
        ));
    }
    if version.has_static_field_writes() {
        fields.push(Cell::List(
            demands
                .static_writes
                .iter()
                .map(|write| project_static_write(write, version))
                .collect(),
        ));
    }
    if version.has_static_collection_reads() {
        fields.push(Cell::List(
            demands
                .static_collections
                .iter()
                .map(|read| project_static_collection_read(read, version))
                .collect(),
        ));
    }
    if version.has_callable_items() {
        fields.push(Cell::List(
            demands
                .callable_items
                .iter()
                .map(|item| closure_sites::project_item(item, version))
                .collect(),
        ));
    }
    if version.has_callable_defaults() {
        fields.push(Cell::Binary(
            postcard::to_allocvec(&demands.callable_defaults).map_err(|why| why.to_string())?,
        ));
    }
    Ok(Cell::Tuple(fields))
}

/// Store the selected field-table target. The wire row implies the operation, so other metadata operations
/// cannot be published through it.
fn project_field_table((target, start): &(TypeMetadataTarget, usize)) -> Result<Cell, String> {
    if target.operation != TypeMetadataOperation::Fields {
        return Err("namespace field-table declaration requires the checked fields operation".into());
    }
    Ok(Cell::Tuple(vec![
        encode_checked_declaration_identity(&target.member).project(),
        encode_checked_declaration_identity(&target.owner).project(),
        target.receiver_type.project(),
        start.project(),
    ]))
}

/// Restore the checked field-table operation, retaining both sides of its source identity.
fn restore_field_table(cell: Cell) -> Result<(TypeMetadataTarget, usize), String> {
    let Cell::Tuple(fields) = cell else {
        return Err("invalid namespace field-table declaration".into());
    };
    let [member, owner, receiver, start] = fields
        .try_into()
        .map_err(|_| "invalid namespace field-table declaration fields")?;
    Ok((
        TypeMetadataTarget {
            member: restore_identity(&String::restore(member)?)?,
            owner: restore_identity(&String::restore(owner)?)?,
            receiver_type: IncanType::restore(receiver)?,
            operation: TypeMetadataOperation::Fields,
        },
        usize::restore(start)?,
    ))
}

/// Store the exact foreign target and source position without materializing any of its arguments.
fn project_foreign_call((call, start): &(CheckedForeignCall, usize)) -> Cell {
    Cell::Tuple(vec![
        encode_checked_declaration_identity(&call.binding).project(),
        call.member.project(),
        call.symbol.project(),
        call.library.project(),
        call.clove.project(),
        call.configuration.project(),
        call.framework.project(),
        call.header.project(),
        IncanType::project_list(&call.parameters),
        call.return_type.project(),
        start.project(),
    ])
}

/// Restore the checked C ABI from its typed fields in declaration order.
fn restore_foreign_call(cell: Cell) -> Result<(CheckedForeignCall, usize), String> {
    let Cell::Tuple(fields) = cell else {
        return Err("invalid namespace foreign call declaration".into());
    };
    let [
        binding,
        member,
        symbol,
        library,
        clove,
        configuration,
        framework,
        header,
        parameters,
        result,
        start,
    ] = fields
        .try_into()
        .map_err(|_| "invalid namespace foreign call declaration fields")?;
    Ok((
        CheckedForeignCall {
            binding: restore_identity(&String::restore(binding)?)?,
            member: String::restore(member)?,
            symbol: String::restore(symbol)?,
            library: String::restore(library)?,
            clove: String::restore(clove)?,
            configuration: String::restore(configuration)?,
            framework: bool::restore(framework)?,
            header: String::restore(header)?,
            parameters: IncanType::restore_list(parameters)?,
            return_type: IncanType::restore(result)?,
        },
        usize::restore(start)?,
    ))
}

/// Encode one carrier action and only the arguments its checked shape permits.
fn project_carrier_read(read: &FrameCarrierRead) -> Cell {
    let (tag, target, types, local, rebindable) = match read {
        FrameCarrierRead::Call {
            target,
            arguments,
            rebindable,
        } => (
            0i64,
            Some(encode_checked_declaration_identity(target)),
            arguments.as_slice(),
            None,
            *rebindable,
        ),
        FrameCarrierRead::Argument(ty) => (1, None, std::slice::from_ref(ty), None, false),
        FrameCarrierRead::Iteration(item) => (2, None, &[][..], *item, false),
        FrameCarrierRead::MatchBinding(local) => (3, None, &[][..], Some(*local), false),
        FrameCarrierRead::StoredWalk(local) => (4, None, &[][..], Some(*local), false),
    };
    Cell::Tuple(vec![
        tag.project(),
        target.project(),
        IncanType::project_list(types),
        local.project(),
        rebindable.project(),
    ])
}

/// Restore the checked generator flag, alias pairs and ordered carrier actions.
fn restore_demands(value: Cell, version: NominalFrameVersion) -> Result<FrameDemandFacts, String> {
    let Cell::Tuple(mut fields) = value else {
        return Err("invalid namespace frame demands".into());
    };
    let callable_defaults = if version.has_callable_defaults() {
        let Some(Cell::Binary(encoded)) = fields.pop() else {
            return Err("invalid checked callable default inputs".into());
        };
        postcard::from_bytes(&encoded).map_err(|why| why.to_string())?
    } else {
        Default::default()
    };
    let callable_items = if version.has_callable_items() {
        let Some(Cell::List(items)) = fields.pop() else {
            return Err("invalid namespace callable item list".into());
        };
        items
            .into_iter()
            .map(|item| closure_sites::restore_item(item, version))
            .collect::<Result<_, _>>()?
    } else {
        Vec::new()
    };
    let static_collections = if version.has_static_collection_reads() {
        let Some(Cell::List(reads)) = fields.pop() else {
            return Err("invalid namespace guarded collection reads".into());
        };
        reads
            .into_iter()
            .map(|read| restore_static_collection_read(read, version))
            .collect::<Result<_, _>>()?
    } else {
        Vec::new()
    };
    let static_writes = if version.has_static_field_writes() {
        let Some(Cell::List(writes)) = fields.pop() else {
            return Err("invalid namespace guarded static writes".into());
        };
        writes
            .into_iter()
            .map(|write| restore_static_write(write, version))
            .collect::<Result<_, _>>()?
    } else {
        Vec::new()
    };
    let static_accesses = if version.has_static_accesses() {
        let Some(Cell::List(accesses)) = fields.pop() else {
            return Err("invalid namespace static access list".into());
        };
        accesses
            .into_iter()
            .map(|access| restore_static_access(access, version))
            .collect::<Result<_, _>>()?
    } else {
        Vec::new()
    };
    let rust_items = if version.has_operand_reads() {
        let paths = String::restore_list(fields.pop().ok_or("missing namespace Rust item list")?)?;
        if paths
            .iter()
            .any(|path| incan_semantics_core::body_ir::rust_item_identity(path).is_none())
        {
            return Err("invalid namespace Rust item identity".into());
        }
        paths
    } else {
        Vec::new()
    };
    let static_methods = if version.has_static_methods() {
        let Some(Cell::List(calls)) = fields.pop() else {
            return Err("invalid namespace guarded method list".into());
        };
        calls
            .into_iter()
            .map(|row| restore_static_method(row, version))
            .collect::<Result<_, _>>()?
    } else {
        Vec::new()
    };
    let owned_clones = if version.has_sequence_reads() {
        collections::restore_owned_clones(fields.pop().ok_or("missing namespace owned copy list")?, version)?
    } else {
        Vec::new()
    };
    let formats = if version.has_selected_effects() {
        collections::restore_formats(fields.pop().ok_or("missing namespace format use list")?, version)?
    } else {
        Vec::new()
    };
    let clone_calls = if version.has_clone_calls() {
        let Some(Cell::List(rows)) = fields.pop() else {
            return Err("invalid namespace clone operation list".into());
        };
        rows.into_iter()
            .map(|row| restore_clone_call(row, version))
            .collect::<Result<_, _>>()?
    } else {
        Vec::new()
    };
    let (collection_calls, external_order) = if version.has_collection_calls() {
        let Some(Cell::List(order)) = fields.pop() else {
            return Err("invalid namespace external effect order".into());
        };
        let Some(Cell::List(rows)) = fields.pop() else {
            return Err("invalid namespace list operation list".into());
        };
        (
            rows.into_iter()
                .map(|row| restore_collection_call(row, version))
                .collect::<Result<_, _>>()?,
            order
                .into_iter()
                .map(|row| restore_external_order(row, version))
                .collect::<Result<_, _>>()?,
        )
    } else {
        (Vec::new(), Vec::new())
    };
    let native_calls = if version.has_native_calls() {
        let Some(Cell::List(rows)) = fields.pop() else {
            return Err("invalid namespace native call list".into());
        };
        rows.into_iter()
            .map(|row| restore_native_call(row, version))
            .collect::<Result<_, _>>()?
    } else {
        Vec::new()
    };
    let (closures, callable_arguments) = if version.has_closures() {
        let Some(Cell::List(arguments)) = fields.pop() else {
            return Err("invalid namespace callable argument list".into());
        };
        let Some(Cell::List(rows)) = fields.pop() else {
            return Err("invalid namespace closure site list".into());
        };
        (
            rows.into_iter()
                .map(|row| restore_closure(row, version))
                .collect::<Result<_, _>>()?,
            arguments
                .into_iter()
                .map(|argument| restore_callable_argument(argument, version))
                .collect::<Result<_, _>>()?,
        )
    } else {
        (Vec::new(), Vec::new())
    };
    let field_tables = if version.has_field_tables() {
        let Some(Cell::List(rows)) = fields.pop() else {
            return Err("invalid namespace field-table list".into());
        };
        rows.into_iter().map(restore_field_table).collect::<Result<_, _>>()?
    } else {
        Vec::new()
    };
    let foreign_calls = if version.has_foreign() {
        let Some(Cell::List(rows)) = fields.pop() else {
            return Err("invalid namespace foreign call list".into());
        };
        rows.into_iter().map(restore_foreign_call).collect::<Result<_, _>>()?
    } else {
        Vec::new()
    };
    if version == NominalFrameVersion::MemberPaths {
        fields.push(Cell::List(Vec::new()));
        fields.push(Cell::Tuple(vec![Cell::List(Vec::new()); 3]));
    }
    let [
        generator,
        aliases,
        Cell::List(carriers),
        Cell::List(members),
        runtime_calls,
        Cell::Tuple(mut storage),
    ]: [_; 6] = fields.try_into().map_err(|_| "invalid namespace frame demand fields")?
    else {
        return Err("invalid namespace frame demand fields".into());
    };
    let text_loops = if version.has_text_checkpoints() {
        restore_text_loops(storage.pop().ok_or("missing namespace text checkpoint storage")?)?
    } else {
        None
    };
    let [polls, taking, pairs] = storage
        .try_into()
        .map_err(|_| "invalid namespace frame storage fields")?;
    Ok(FrameDemandFacts {
        callable_defaults,
        generator: bool::restore(generator)?,
        receiver_aliases: Vec::<(usize, usize)>::restore(aliases)?,
        carriers: carriers
            .into_iter()
            .map(|read| restore_carrier_read(read, version))
            .collect::<Result<_, _>>()?,
        members: members.into_iter().map(restore_member_read).collect::<Result<_, _>>()?,
        runtime_calls: runtime_facts::restore(runtime_calls, version)?,
        foreign_calls,
        field_tables,
        closures,
        callable_arguments,
        callable_items,
        native_calls,
        collection_calls,
        clone_calls,
        external_order,
        formats,
        owned_clones,
        static_methods,
        static_accesses,
        static_writes,
        static_collections,
        rust_items,
        storage: FrameStorageFacts {
            polls: i64::restore_list(polls)?,
            taking: i64::restore_list(taking)?,
            pairs: i64::restore_list(pairs)?,
            text_loops,
        },
    })
}

/// Project the checked target and exactly one supplier of its receiver type, retaining the field identities in order.
fn project_member_read(read: &FrameMemberRead) -> Cell {
    let (local, path, token) = match &read.receiver {
        FrameMemberReceiver::Local(local) => (Some(*local), &[][..], Cell::None),
        FrameMemberReceiver::Fields { local, path } => (Some(*local), path.as_slice(), Cell::None),
        FrameMemberReceiver::Token(ty) => (None, &[][..], Cell::Some(Box::new(ty.project()))),
    };
    Cell::Tuple(vec![
        encode_checked_declaration_identity(&read.target).project(),
        local.project(),
        Cell::List(
            path.iter()
                .map(|field| encode_checked_declaration_identity(field).project())
                .collect(),
        ),
        token,
    ])
}

/// Restore a selected method receiver while refusing a missing or ambiguous supplier.
fn restore_member_read(value: Cell) -> Result<FrameMemberRead, String> {
    let Cell::Tuple(fields) = value else {
        return Err("invalid namespace member demand".into());
    };
    let [target, local, path, token] = fields
        .try_into()
        .map_err(|_| "invalid namespace member demand fields")?;
    let path = Vec::<String>::restore(path)?;
    let receiver = match (
        Option::<usize>::restore(local)?,
        path.as_slice(),
        Option::<IncanType>::restore(token)?,
    ) {
        (Some(local), [], None) => FrameMemberReceiver::Local(local),
        (Some(local), _, None) => FrameMemberReceiver::Fields {
            local,
            path: path
                .iter()
                .map(|field| restore_identity(field))
                .collect::<Result<_, _>>()?,
        },
        (None, [], Some(token)) => FrameMemberReceiver::Token(token),
        _ => return Err("namespace member demand has no unique receiver".into()),
    };
    Ok(FrameMemberRead {
        target: restore_identity(&String::restore(target)?)?,
        receiver,
    })
}

/// Validate the exact fields of a typed carrier demand before planning applies it.
fn restore_carrier_read(value: Cell, version: NominalFrameVersion) -> Result<FrameCarrierRead, String> {
    let Cell::Tuple(fields) = value else {
        return Err("invalid namespace carrier demand".into());
    };
    let [tag, target, types, local, rebindable] = fields
        .try_into()
        .map_err(|_| "invalid namespace carrier demand fields")?;
    let target = Option::<String>::restore(target)?;
    let mut types = IncanType::restore_list(types)?;
    let local = Option::<usize>::restore(local)?;
    let rebindable = bool::restore(rebindable)?;
    match (i64::restore(tag)?, target, local, rebindable) {
        (0, Some(target), None, rebindable) => Ok(FrameCarrierRead::Call {
            target: restore_identity(&target)?,
            arguments: types,
            rebindable,
        }),
        (1, None, None, false) if types.len() == 1 => Ok(FrameCarrierRead::Argument(
            types.pop().ok_or("missing namespace argument carrier")?,
        )),
        (2, None, local, false) if types.is_empty() => Ok(FrameCarrierRead::Iteration(local)),
        (3, None, Some(local), false) if types.is_empty() => Ok(FrameCarrierRead::MatchBinding(local)),
        (4, None, Some(local), false) if version.has_stored_operations() && types.is_empty() => {
            Ok(FrameCarrierRead::StoredWalk(local))
        }
        _ => Err("invalid namespace carrier demand shape".into()),
    }
}

/// Read a checked generic demand without reconstructing the statement or its executable arguments.
fn restore_generic_call(value: Cell) -> Result<GenericCallFacts, String> {
    let Cell::Tuple(cells) = value else {
        return Err("expected a namespace nominal generic call".into());
    };
    let [target, receiver, arguments, rebindable] =
        cells.try_into().map_err(|_| "invalid nominal generic call tuple")?;
    Ok(GenericCallFacts {
        target: Option::<String>::restore(target)?
            .as_deref()
            .map(restore_identity)
            .transpose()?,
        receiver: Option::<IncanType>::restore(receiver)?,
        arguments: IncanType::restore_list(arguments)?,
        rebindable: bool::restore(rebindable)?,
    })
}

/// Validate the canonical symbol spelling used by this producer's positioned facts.
fn restore_identity(token: &str) -> Result<CanonicalSymbolId, String> {
    decode_checked_declaration_identity(token)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "namespace nominal selection has no canonical identity".to_owned())
}

#[cfg(test)]
use internal_models_native::namespace_nominal_records::{CollectionCallFacts, ExternalUseOrder, FrameFieldRead};

#[cfg(test)]
#[path = "nominal_planning_tests.rs"]
mod tests;

/// Restore text loops in stable lexical order and require each root list to be a sorted set of slots.
fn restore_text_loops(value: Cell) -> Result<Option<std::sync::Arc<[TextLoopFacts]>>, String> {
    let rows = match value {
        Cell::None => return Ok(None),
        Cell::Some(rows) => match *rows {
            Cell::List(rows) => rows,
            _ => return Err("invalid namespace text checkpoint rows".into()),
        },
        _ => return Err("invalid namespace text checkpoint storage".into()),
    };
    let loops = rows
        .into_iter()
        .map(|row| {
            let Cell::Tuple(fields) = row else {
                return Err("invalid namespace text loop");
            };
            let [scope, start, roots] = fields.try_into().map_err(|_| "invalid namespace text loop fields")?;
            let roots = usize::restore_list(roots).map_err(|_| "invalid namespace text checkpoint roots")?;
            if roots.is_empty() || !roots.windows(2).all(|pair| pair[0] < pair[1]) {
                return Err("invalid namespace text checkpoint order");
            }
            Ok(TextLoopFacts {
                scope: usize::restore(scope).map_err(|_| "invalid namespace text loop scope")?,
                start: usize::restore(start).map_err(|_| "invalid namespace text loop start")?,
                roots,
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    if !loops
        .windows(2)
        .all(|pair| (pair[0].scope, pair[0].start) < (pair[1].scope, pair[1].start))
    {
        return Err("invalid namespace text loop order".into());
    }
    Ok(Some(std::sync::Arc::from(loops)))
}
