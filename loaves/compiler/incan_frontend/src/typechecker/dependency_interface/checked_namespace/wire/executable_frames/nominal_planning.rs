//! Project authored nominal-frame inputs through the same typed dictionary as checked Body IR.

use incan_semantics_core::body_ir::{CheckedForeignCall, TypeMetadataOperation, TypeMetadataTarget};
use incan_semantics_core::{
    CanonicalSymbolId, IncanType, decode_checked_declaration_identity, encode_checked_declaration_identity,
};
use internal_models_native::namespace_nominal_records::{
    CallableArgumentSource, CheckedOperandAccess, CheckedSequenceRead, CheckedTextInput, CloneCallFacts,
    CloneReceiverStep, ClosureFrameFacts, CollectionCallKind, FrameCarrierRead, FrameDemandFacts, FrameMemberRead,
    FrameMemberReceiver, FrameStorageFacts, GenericCallFacts, NativeCallFacts, NativeOperandFacts, NominalFrameFacts,
    NominalFrameProfile, NominalFrameVersion, NominalOperationDirectory, PositionedOperationDirectory, TextLoopFacts,
    decode_nominal_frame_atoms, encode_nominal_frame_atoms,
};

use super::super::{Cell, Project, read_fields, to_atom, to_cell};
use super::field;

#[path = "nominal_closure_sites.rs"]
mod closure_sites;

#[path = "nominal_collections.rs"]
mod collections;

#[path = "nominal_native_calls.rs"]
mod native_calls;

#[path = "nominal_spread_entries.rs"]
mod spread_entries;

#[path = "nominal_static_methods.rs"]
mod static_methods;

#[path = "nominal_clone_calls.rs"]
mod clone_calls;

#[path = "nominal_callable_defaults.rs"]
mod callable_defaults;

#[path = "nominal_demands.rs"]
mod demands;
use demands::{project_demands, restore_demands};

#[path = "nominal_runtime_facts.rs"]
mod runtime_facts;

#[path = "nominal_operation_sites.rs"]
mod operation_sites;

#[path = "nominal_recent_versions.rs"]
mod recent_versions;
use recent_versions::additional_read_version;

const FRAMES: u64 = field(b"frames");

/// Publish checked type and member facts without serializing an executable body.
pub fn encode_nominal_frames(frames: &[NominalFrameFacts]) -> Result<Vec<u8>, String> {
    encode_frame_profile(frames, frame_profile(frames))
}

/// Exercise a predecessor with its original physical schema.
#[cfg(test)]
fn encode_frame_version(frames: &[NominalFrameFacts], version: NominalFrameVersion) -> Result<Vec<u8>, String> {
    encode_frame_profile(frames, NominalFrameProfile::Historical(version))
}

/// Project the selected demand fields and operation directory in the same checked frame.
fn encode_frame_profile(frames: &[NominalFrameFacts], profile: NominalFrameProfile) -> Result<Vec<u8>, String> {
    let rows = frames.iter().map(|frame| {
        Ok::<_, String>(Cell::Tuple(vec![
            frame.owner.project(),
            Cell::Text(encode_checked_declaration_identity(&frame.canonical)),
            frame.local_count.project(),
            Cell::List(frame.generic_calls.iter().map(project_generic_call).collect()),
            project_demands(&frame.demands, profile, &frame.owner)?,
        ]))
    });
    encode_nominal_frame_atoms(
        &to_atom(Cell::Record(vec![(
            FRAMES,
            Cell::List(rows.collect::<Result<_, _>>()?),
        )])),
        profile,
    )
}

/// Choose the oldest sufficient demand dictionary before adding the independent checked operation directory.
fn frame_profile(frames: &[NominalFrameFacts]) -> NominalFrameProfile {
    let (version, directory) = additional_read_version(frames);
    let demands = version
        .or_else(|| late_legacy_frame_version(frames))
        .or_else(|| projected_legacy_frame_version(frames))
        .or_else(|| sequence_and_closure_frame_version(frames))
        .or_else(|| early_legacy_frame_version(frames))
        .unwrap_or(NominalFrameVersion::Storage);
    if demands == NominalFrameVersion::CompactOperationSites || directory == NominalOperationDirectory::Absent {
        NominalFrameProfile::Historical(demands)
    } else {
        NominalFrameProfile::Positioned {
            demands,
            directory: if directory == NominalOperationDirectory::Empty {
                PositionedOperationDirectory::Empty
            } else {
                PositionedOperationDirectory::Inline
            },
        }
    }
}

/// Later legacy frames add specific source and native operand boundaries.
fn late_legacy_frame_version(frames: &[NominalFrameFacts]) -> Option<NominalFrameVersion> {
    if frames.iter().any(|frame| {
        frame.demands.owned_clones.iter().any(|copy| copy.tuple_slot.is_some())
            || frame.demands.collection_calls.iter().any(
                |call| matches!(&call.kind, CollectionCallKind::Method(method) if !method.projected_inputs.is_empty()),
            )
    }) {
        Some(NominalFrameVersion::CollectionOperands)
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
        Some(NominalFrameVersion::IndexedReceivers)
    } else if frames.iter().any(|frame| frame.demands.storage.text_loops.is_some()) {
        Some(NominalFrameVersion::TextCheckpoints)
    } else if frames.iter().any(|frame| {
        frame.demands.collection_calls.iter().any(|call| {
            matches!(&call.kind,
                CollectionCallKind::Method(method) if method.receiver_index.is_some()
            )
        })
    }) {
        Some(NominalFrameVersion::IndexedMethods)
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
        Some(NominalFrameVersion::CallableInputs)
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
        Some(NominalFrameVersion::OwnedBoundaries)
    } else if frames.iter().any(|frame| has_payload_steps(&frame.demands)) {
        Some(NominalFrameVersion::CheckedPayloads)
    } else if frames.iter().any(|frame| {
        frame
            .demands
            .native_calls
            .iter()
            .any(NativeCallFacts::uses_constructor_defaults)
    }) {
        Some(NominalFrameVersion::ConstructorDefaults)
    } else if frames.iter().any(|frame| {
        !frame.demands.static_collections.is_empty()
            || frame
                .demands
                .collection_calls
                .iter()
                .any(|call| matches!(call.kind, CollectionCallKind::Repeat(_)))
    }) {
        Some(NominalFrameVersion::StaticCollectionReads)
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
        Some(NominalFrameVersion::ScalarSelections)
    } else if frames.iter().any(|frame| {
        frame
            .demands
            .collection_calls
            .iter()
            .any(|call| matches!(call.kind, CollectionCallKind::ProjectedCompare { .. }))
    }) {
        Some(NominalFrameVersion::ProjectedComparisons)
    } else {
        None
    }
}

/// Projected operation frames add typed storage selections for retained effects.
fn projected_legacy_frame_version(frames: &[NominalFrameFacts]) -> Option<NominalFrameVersion> {
    if frames.iter().any(|frame| !frame.demands.static_writes.is_empty()) {
        Some(NominalFrameVersion::StaticFieldWrites)
    } else if frames.iter().any(|frame| has_indexed_fields(&frame.demands)) {
        Some(NominalFrameVersion::IndexedFields)
    } else if frames.iter().any(|frame| {
        !frame.demands.static_accesses.is_empty()
            || frame
                .demands
                .collection_calls
                .iter()
                .any(|call| matches!(call.kind, CollectionCallKind::Enumerate { .. }))
    }) {
        Some(NominalFrameVersion::EnumerationAndSnapshot)
    } else if frames.iter().any(|frame| {
        frame.demands.collection_calls.iter().any(|call| {
            matches!(call.kind, CollectionCallKind::SpreadLiteral { .. })
                || matches!(&call.kind, CollectionCallKind::StoreField { fields, .. } if fields.is_empty())
        })
    }) {
        Some(NominalFrameVersion::AggregateSpread)
    } else if frames.iter().any(|frame| {
        frame
            .demands
            .static_methods
            .iter()
            .any(|call| call.projection.is_some())
    }) {
        Some(NominalFrameVersion::StaticProjection)
    } else if frames
        .iter()
        .any(|frame| frame.demands.clone_calls.iter().any(|call| !call.projection.is_empty()))
    {
        Some(NominalFrameVersion::ProjectedClone)
    } else if frames.iter().any(|frame| {
        frame.demands.collection_calls.iter().any(|call| {
            matches!(
                call.kind,
                CollectionCallKind::CarrierWrite { .. } | CollectionCallKind::ContainsOperand { .. }
            )
        })
    }) {
        Some(NominalFrameVersion::CarrierWrite)
    } else if frames
        .iter()
        .any(|frame| frame.demands.runtime_calls.iter().any(|call| call.local.is_some()))
    {
        Some(NominalFrameVersion::TypedRuntime)
    } else if frames.iter().any(|frame| {
        frame
            .demands
            .native_calls
            .iter()
            .any(NativeCallFacts::uses_method_arguments)
    }) {
        Some(NominalFrameVersion::MethodArguments)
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
        Some(NominalFrameVersion::ProjectedReads)
    } else if frames.iter().any(|frame| {
        frame
            .demands
            .closures
            .iter()
            .any(ClosureFrameFacts::uses_capture_sources)
    }) {
        Some(NominalFrameVersion::ClosureCaptures)
    } else if frames.iter().any(|frame| {
        frame
            .demands
            .native_calls
            .iter()
            .any(NativeCallFacts::uses_operand_projection)
    }) {
        Some(NominalFrameVersion::OperandProjections)
    } else {
        None
    }
}

/// Sequence and closure extensions add checked reads and captured source slots.
fn sequence_and_closure_frame_version(frames: &[NominalFrameFacts]) -> Option<NominalFrameVersion> {
    if frames.iter().any(|frame| {
        frame.demands.collection_calls.iter().any(|call| {
            matches!(
                call.kind,
                CollectionCallKind::Compare { .. }
                    | CollectionCallKind::SequenceBuiltin { .. }
                    | CollectionCallKind::FrozenSnapshot
            )
        })
    }) {
        Some(NominalFrameVersion::SequenceOperations)
    } else if frames.iter().any(|frame| {
        !frame.demands.rust_items.is_empty()
            || frame
                .demands
                .collection_calls
                .iter()
                .any(|call| matches!(call.kind, CollectionCallKind::CarrierRead(_)))
    }) {
        Some(NominalFrameVersion::OperandReads)
    } else if frames.iter().any(|frame| !frame.demands.static_methods.is_empty()) {
        Some(NominalFrameVersion::StaticMethods)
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
        Some(NominalFrameVersion::SourceBoundaries)
    } else if frames.iter().any(|frame| {
        !frame.demands.owned_clones.is_empty()
            || frame.demands.collection_calls.iter().any(|call| {
                matches!(
                    call.kind,
                    CollectionCallKind::Read { .. } | CollectionCallKind::Concatenate { .. }
                )
            })
    }) {
        Some(NominalFrameVersion::SequenceReads)
    } else if frames.iter().any(|frame| {
        !frame.demands.formats.is_empty()
            || frame.demands.closures.iter().any(|closure| !closure.formats.is_empty())
            || frame
                .demands
                .collection_calls
                .iter()
                .any(|call| matches!(call.kind, CollectionCallKind::Method(_)))
    }) {
        Some(NominalFrameVersion::SelectedEffects)
    } else if frames.iter().any(|frame| {
        frame.demands.native_calls.iter().any(|call| !call.operands.is_empty())
            || frame
                .demands
                .collection_calls
                .iter()
                .any(|call| matches!(call.kind, CollectionCallKind::BorrowedCursor { .. }))
    }) {
        Some(NominalFrameVersion::NativeOperands)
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
        Some(NominalFrameVersion::CollectionAccess)
    } else if frames.iter().any(|frame| {
        frame
            .demands
            .collection_calls
            .iter()
            .any(|call| matches!(call.kind, CollectionCallKind::DictionaryDefault(_)))
    }) {
        Some(NominalFrameVersion::DictionaryDefault)
    } else if frames.iter().any(|frame| {
        frame
            .demands
            .closures
            .iter()
            .any(|closure| !closure.branches.is_empty())
    }) {
        Some(NominalFrameVersion::ConditionalClosure)
    } else if frames.iter().any(|frame| {
        frame
            .demands
            .closures
            .iter()
            .any(|closure| !closure.shared_text.is_empty())
    }) {
        Some(NominalFrameVersion::SharedClosure)
    } else if frames.iter().any(|frame| {
        frame
            .demands
            .collection_calls
            .iter()
            .any(|call| matches!(call.kind, CollectionCallKind::Length(_)))
    }) {
        Some(NominalFrameVersion::ListField)
    } else {
        None
    }
}

/// The early schema revisions add the original collection, callable, and foreign demand fields.
fn early_legacy_frame_version(frames: &[NominalFrameFacts]) -> Option<NominalFrameVersion> {
    if frames.iter().any(|frame| {
        frame
            .demands
            .collection_calls
            .iter()
            .any(|call| call.kind.uses_iterator())
    }) {
        Some(NominalFrameVersion::ListIterator)
    } else if frames.iter().any(|frame| !frame.demands.clone_calls.is_empty()) {
        Some(NominalFrameVersion::Clone)
    } else if frames
        .iter()
        .any(|frame| !frame.demands.collection_calls.is_empty() || !frame.demands.external_order.is_empty())
    {
        Some(NominalFrameVersion::List)
    } else if frames
        .iter()
        .any(|frame| frame.demands.native_calls.iter().any(|call| call.receiver.is_some()))
    {
        Some(NominalFrameVersion::CompiledMethod)
    } else if frames.iter().any(|frame| {
        frame
            .demands
            .native_calls
            .iter()
            .any(|call| matches!(call.target.origin, incan_semantics_core::SymbolOrigin::Package { .. }))
    }) {
        Some(NominalFrameVersion::CompiledCall)
    } else if frames.iter().any(|frame| !frame.demands.native_calls.is_empty()) {
        Some(NominalFrameVersion::NativeCall)
    } else if frames
        .iter()
        .any(|frame| !frame.demands.closures.is_empty() || !frame.demands.callable_arguments.is_empty())
    {
        Some(NominalFrameVersion::Closure)
    } else if frames.iter().any(|frame| !frame.demands.field_tables.is_empty()) {
        Some(NominalFrameVersion::Metadata)
    } else if frames.iter().any(|frame| !frame.demands.foreign_calls.is_empty()) {
        Some(NominalFrameVersion::Foreign)
    } else {
        None
    }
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
            CollectionCallKind::CarrierWrite { payload, .. }
            | CollectionCallKind::ContainsOperand { needle: payload, .. } => !payload.indexed_field.is_empty(),
            _ => false,
        })
}

/// Whether a typed argument, guarded operation or carrier construction needs its narrowed source.
fn has_payload_steps(demands: &FrameDemandFacts) -> bool {
    let uses_steps = |input: &NativeOperandFacts| !input.payload_steps.is_empty();
    if demands
        .native_calls
        .iter()
        .any(|call| call.receiver_operand().is_some() && !call.uses_positioned_receiver_abi())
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
            | CollectionCallKind::ContainsOperand { needle: payload, .. }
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
    let (value, profile) = decode_nominal_frame_atoms(bytes)?;
    let Cell::Record(fields) = to_cell(value)? else {
        return Err("expected the namespace nominal frame record".into());
    };
    let [frames] = read_fields(fields, [FRAMES])?;
    let Cell::List(rows) = frames else {
        return Err("expected a namespace nominal frame list".into());
    };
    let frames = rows
        .into_iter()
        .map(|row| restore_frame(row, profile))
        .collect::<Result<Vec<_>, _>>()?;
    if frames.windows(2).any(|pair| pair[0].owner >= pair[1].owner) {
        return Err("invalid or duplicate namespace nominal frame order".into());
    }
    Ok(frames)
}

/// Restore the checked member, carrier and generic demands for this exact frame.
fn restore_frame(row: Cell, profile: NominalFrameProfile) -> Result<NominalFrameFacts, String> {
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
    let demands = restore_demands(demands, profile, &owner)?;
    validate_demand_slots(&owner, &demands, local_count)?;
    Ok(NominalFrameFacts {
        owner,
        canonical: restore_identity(&String::restore(canonical)?)?,
        local_count,
        generic_calls: calls.into_iter().map(restore_generic_call).collect::<Result<_, _>>()?,
        demands,
    })
}

/// Nominal specialization can change types at published slots but preserves the authored slot count.
///
/// A refusal names the frame and the first demand family that fails, so a record that names a slot outside its frame
/// can be traced to the producer of that family.
fn validate_demand_slots(owner: &str, demands: &FrameDemandFacts, locals: usize) -> Result<(), String> {
    if demands.storage.text_loops.as_deref().is_some_and(|loops| {
        loops
            .iter()
            .any(|facts| facts.roots.iter().copied().any(|slot| slot >= locals))
    }) {
        return Err("invalid namespace text checkpoint root".into());
    }
    match invalid_demand_family(demands, locals) {
        Some(family) => Err(format!(
            "namespace demand names a local outside its authored frame: {family} in `{owner}`"
        )),
        None => Ok(()),
    }
}

/// Name the first demand family that refers to a slot outside the frame's `locals`, orders its closures out of
/// lexical order, or takes storage it never polls.
fn invalid_demand_family(demands: &FrameDemandFacts, locals: usize) -> Option<&'static str> {
    let invalid = |slot| slot >= locals;
    let invalid_operand = |operand: &NativeOperandFacts| invalid_operand_slot(operand, invalid);
    let families: [(&'static str, &dyn Fn() -> bool); 17] = [
        ("runtime call", &|| {
            demands.runtime_calls.iter().any(|call| call.local.is_some_and(invalid))
        }),
        ("static write", &|| {
            demands
                .static_writes
                .iter()
                .any(|write| write.operand.as_ref().is_some_and(invalid_operand))
        }),
        ("static collection read", &|| {
            demands.static_collections.iter().any(|read| {
                read.result.is_some_and(invalid)
                    || read.operands.iter().any(invalid_operand)
                    || read.match_bindings.iter().any(|binding| invalid(binding.local))
            })
        }),
        ("receiver alias", &|| {
            demands
                .receiver_aliases
                .iter()
                .any(|&(local, source)| invalid(local) || invalid(source))
        }),
        ("carrier read", &|| {
            demands.carriers.iter().any(|read| match read {
                FrameCarrierRead::Iteration(Some(slot))
                | FrameCarrierRead::MatchBinding(slot)
                | FrameCarrierRead::StoredWalk(slot) => invalid(*slot),
                _ => false,
            })
        }),
        ("member read", &|| {
            demands.members.iter().any(|read| match &read.receiver {
                FrameMemberReceiver::Local(slot) | FrameMemberReceiver::Fields { local: slot, .. } => invalid(*slot),
                FrameMemberReceiver::Token(_) => false,
            })
        }),
        ("native call", &|| {
            demands.native_calls.iter().any(|call| {
                call.result.is_some_and(invalid)
                    || call.receiver.is_some_and(invalid)
                    || call.operands.iter().any(invalid_operand)
            })
        }),
        ("collection call", &|| {
            invalid_collection_slots(demands, invalid, invalid_operand)
        }),
        ("callable item", &|| {
            demands.callable_items.iter().any(|item| invalid(item.destination))
        }),
        ("format", &|| {
            demands
                .formats
                .iter()
                .chain(demands.closures.iter().flat_map(|closure| &closure.formats))
                .any(|format| {
                    invalid(format.local)
                        || format.indexed.iter().any(|step| {
                            matches!(step.index_input(), Some(CheckedTextInput::Local { slot, .. }) if invalid(slot))
                        })
                })
        }),
        ("owned clone", &|| {
            demands.owned_clones.iter().any(|clone| invalid(clone.local))
        }),
        ("clone call", &|| {
            demands.clone_calls.iter().any(|call| {
                invalid(call.local)
                    || call.projection.iter().any(|step| {
                        matches!(step, CloneReceiverStep::Index(CheckedTextInput::Local { slot, .. }) if invalid(*slot))
                    })
            })
        }),
        ("closure", &|| {
            demands.closures.iter().any(|closure| {
                invalid(closure.destination)
                    || closure.captures.iter().copied().any(invalid)
                    || closure.capture_sources.iter().any(|source| invalid(source.source))
            })
        }),
        ("closure order", &|| {
            demands.closures.windows(2).any(|pair| {
                pair[0].lexical_address().cmp(pair[1].lexical_address()) != std::cmp::Ordering::Less
                    || pair[0].root_statement() == pair[1].root_statement()
                        && (pair[0].branches.is_empty() || pair[1].branches.is_empty())
            })
        }),
        ("callable argument", &|| {
            closure_sites::invalid_callable_arguments(&demands.callable_arguments, &demands.closures, invalid)
        }),
        ("storage slot", &|| {
            demands
                .storage
                .polls
                .iter()
                .chain(&demands.storage.taking)
                .chain(&demands.storage.pairs)
                .any(|&slot| usize::try_from(slot).map_or(true, |slot| slot == 0 || slot > locals))
        }),
        ("taken storage without a poll", &|| {
            demands
                .storage
                .taking
                .iter()
                .any(|slot| !demands.storage.polls.contains(slot))
        }),
    ];
    families
        .into_iter()
        .find(|(_, refused)| refused())
        .map(|(family, _)| family)
}

/// Whether a native operand reads a local slot, as its value, its index key or an indexed field step, that `invalid`
/// refuses.
fn invalid_operand_slot(operand: &NativeOperandFacts, invalid: impl Fn(usize) -> bool + Copy) -> bool {
    matches!(operand.value, CheckedTextInput::Local { slot, .. } if invalid(slot))
        || matches!(operand.access, CheckedOperandAccess::Index {
            key: CheckedTextInput::Local { slot, .. }, ..
        } if invalid(slot))
        || operand.indexed_field.iter().any(
            |step| matches!(step, CloneReceiverStep::Index(CheckedTextInput::Local { slot, .. }) if invalid(*slot)),
        )
}

/// Validate local slots carried by collection effects, including checked cursor storage and typed operand paths.
fn invalid_collection_slots(
    demands: &FrameDemandFacts,
    invalid: impl Fn(usize) -> bool + Copy,
    invalid_operand: impl Fn(&NativeOperandFacts) -> bool + Copy,
) -> bool {
    demands.collection_calls.iter().any(|call| {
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
            || matches!(&call.kind, CollectionCallKind::Race(race)
                if race.arms.iter().any(|arm| invalid(arm.future) || invalid(arm.binding)))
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
