//! Project authored nominal-frame inputs through the same typed dictionary as checked Body IR.

use incan_semantics_core::body_ir::{CheckedForeignCall, TypeMetadataOperation, TypeMetadataTarget};
use incan_semantics_core::{CanonicalSymbolId, IncanType, decode_incan_symbol_identity, encode_incan_symbol_identity};
use internal_models_native::namespace_nominal_records::{
    CallableArgumentFacts, CheckedSequenceRead, CheckedTextInput, CloneCallFacts, CloneReceiverStep, ClosureFrameFacts,
    CollectionCallKind, FrameCarrierRead, FrameDemandFacts, FrameMemberRead, FrameMemberReceiver, FrameStorageFacts,
    GenericCallFacts, NativeCallFacts, NominalFrameFacts, NominalFrameVersion, decode_nominal_frame_atoms,
    encode_nominal_frame_atoms,
};

use super::super::{Cell, Project, read_fields, to_atom, to_cell};
use super::field;

#[path = "nominal_closure_sites.rs"]
mod closure_sites;
use closure_sites::{project_closure, restore_closure};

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
use static_methods::{project_static_access, project_static_method, restore_static_access, restore_static_method};

#[path = "nominal_clone_calls.rs"]
mod clone_calls;
use clone_calls::{project_clone_call, restore_clone_call};

#[path = "nominal_runtime_facts.rs"]
mod runtime_facts;

const FRAMES: u64 = field(b"frames");

/// Publish checked type and member facts without serializing an executable body.
pub fn encode_nominal_frames(frames: &[NominalFrameFacts]) -> Result<Vec<u8>, String> {
    let version = if frames.iter().any(|frame| {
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
            Cell::Text(encode_incan_symbol_identity(&frame.canonical)),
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
        call.target.as_ref().map(encode_incan_symbol_identity).project(),
        call.receiver.project(),
        IncanType::project_list(&call.arguments),
        call.rebindable.project(),
    ])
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
    };
    if demands.runtime_calls.iter().any(|call| call.local.is_some_and(invalid))
        || demands
        .receiver_aliases
        .iter()
        .any(|&(local, source)| invalid(local) || invalid(source))
        || demands.carriers.iter().any(|read| match read {
            FrameCarrierRead::Iteration(Some(slot)) | FrameCarrierRead::MatchBinding(slot) => invalid(*slot),
            _ => false,
        })
        || demands.members.iter().any(|read| match &read.receiver {
            FrameMemberReceiver::Local(slot) => invalid(*slot),
            FrameMemberReceiver::Token(_) => false,
        })
        || demands.native_calls.iter().any(|call| {
            call.result.is_some_and(invalid)
                || call.receiver.is_some_and(invalid)
                || call.operands.iter().any(invalid_operand)
        })
        || demands.collection_calls.iter().any(|call| {
            invalid(call.local)
                || matches!(call.kind, CollectionCallKind::SliceCursor { item } | CollectionCallKind::BorrowedCursor { item, .. } if invalid(item))
                || call.kind.uses_iterator()
                    && i64::try_from(call.local)
                        .ok()
                        .and_then(|slot| slot.checked_add(1))
                        .is_none_or(|slot| !demands.storage.taking.contains(&slot))
                || matches!(&call.kind, CollectionCallKind::Method(method) if method.result.is_some_and(invalid)
                    || method.inputs.iter().any(|input| matches!(input, CheckedTextInput::Local { slot, .. } if invalid(*slot))))
                || matches!(call.kind, CollectionCallKind::Read {
                    operation: CheckedSequenceRead::Index(CheckedTextInput::Local { slot, .. })
                        | CheckedSequenceRead::BorrowText(CheckedTextInput::Local { slot, .. })
                        | CheckedSequenceRead::BorrowElement { key: CheckedTextInput::Local { slot, .. }, .. }, ..
                } if invalid(slot))
                || matches!(call.kind, CollectionCallKind::Concatenate { inputs } if
                    inputs.iter().any(|input| matches!(input, CheckedTextInput::Local { slot, .. } if invalid(*slot))))
                || matches!(call.kind, CollectionCallKind::Compare { right, .. } if invalid(right))
                || matches!(&call.kind, CollectionCallKind::SpreadLiteral { entries, .. }
                    if entries.iter().flat_map(|entry| entry.operands()).any(invalid_operand))
                || matches!(&call.kind, CollectionCallKind::Enumerate { source } if invalid_operand(source))
                || matches!(&call.kind, CollectionCallKind::CarrierWrite { payload, .. } if invalid_operand(payload))
                || matches!(&call.kind, CollectionCallKind::CarrierRead(read) if
                    matches!(read.fallback, Some(CheckedTextInput::Local { slot, .. }) if invalid(slot)))
        })
        || demands.formats.iter().any(|format| invalid(format.local))
        || demands.owned_clones.iter().any(|clone| invalid(clone.local))
        || demands.closures.iter().flat_map(|closure| &closure.formats).any(|format| invalid(format.local))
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
        || demands
            .callable_arguments
            .windows(2)
            .any(|pair| pair[0].statement > pair[1].statement)
        || demands.callable_arguments.iter().any(|argument| {
            argument.source >= argument.statement
                || demands
                    .closures
                    .binary_search_by_key(&argument.source, ClosureFrameFacts::root_statement)
                    .ok()
                    .is_none_or(|position| !demands.closures[position].branches.is_empty())
        })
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
    let mut fields = vec![
        demands.generator.project(),
        <(usize, usize)>::project_list(&demands.receiver_aliases),
        Cell::List(demands.carriers.iter().map(project_carrier_read).collect()),
        Cell::List(demands.members.iter().map(project_member_read).collect()),
        runtime_facts::project(&demands.runtime_calls, version),
        Cell::Tuple(vec![
            i64::project_list(&demands.storage.polls),
            i64::project_list(&demands.storage.taking),
            i64::project_list(&demands.storage.pairs),
        ]),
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
                .map(project_callable_argument)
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
        fields.push(collections::project_formats(&demands.formats));
    }
    if version.has_sequence_reads() {
        fields.push(collections::project_owned_clones(&demands.owned_clones));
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
    Ok(Cell::Tuple(fields))
}

/// Bind the resolved argument slot to its earlier literal closure site.
fn project_callable_argument(argument: &CallableArgumentFacts) -> Cell {
    Cell::Tuple(vec![
        argument.statement.project(),
        argument.start.project(),
        encode_incan_symbol_identity(&argument.target).project(),
        argument.slot.project(),
        argument.source.project(),
    ])
}

/// Restore the exact callable site and checked target used to select its argument ABI.
fn restore_callable_argument(value: Cell) -> Result<CallableArgumentFacts, String> {
    let Cell::Tuple(fields) = value else {
        return Err("invalid namespace callable argument".into());
    };
    let [statement, start, target, slot, source] = fields
        .try_into()
        .map_err(|_| "invalid namespace callable argument fields")?;
    Ok(CallableArgumentFacts {
        statement: usize::restore(statement)?,
        start: usize::restore(start)?,
        target: restore_identity(&String::restore(target)?)?,
        slot: usize::restore(slot)?,
        source: usize::restore(source)?,
    })
}

/// Store the selected field-table target. The wire row implies the operation, so other metadata operations
/// cannot be published through it.
fn project_field_table((target, start): &(TypeMetadataTarget, usize)) -> Result<Cell, String> {
    if target.operation != TypeMetadataOperation::Fields {
        return Err("namespace field-table declaration requires the checked fields operation".into());
    }
    Ok(Cell::Tuple(vec![
        encode_incan_symbol_identity(&target.member).project(),
        encode_incan_symbol_identity(&target.owner).project(),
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
        encode_incan_symbol_identity(&call.binding).project(),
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
            Some(encode_incan_symbol_identity(target)),
            arguments.as_slice(),
            None,
            *rebindable,
        ),
        FrameCarrierRead::Argument(ty) => (1, None, std::slice::from_ref(ty), None, false),
        FrameCarrierRead::Iteration(item) => (2, None, &[][..], *item, false),
        FrameCarrierRead::MatchBinding(local) => (3, None, &[][..], Some(*local), false),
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
    let static_accesses = if version.has_static_accesses() {
        let Some(Cell::List(accesses)) = fields.pop() else {
            return Err("invalid namespace static access list".into());
        };
        accesses
            .into_iter()
            .map(restore_static_access)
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
        collections::restore_owned_clones(fields.pop().ok_or("missing namespace owned copy list")?)?
    } else {
        Vec::new()
    };
    let formats = if version.has_selected_effects() {
        collections::restore_formats(fields.pop().ok_or("missing namespace format use list")?)?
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
                .map(restore_callable_argument)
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
    let [
        generator,
        aliases,
        Cell::List(carriers),
        Cell::List(members),
        runtime_calls,
        Cell::Tuple(storage),
    ]: [_; 6] = fields.try_into().map_err(|_| "invalid namespace frame demand fields")?
    else {
        return Err("invalid namespace frame demand fields".into());
    };
    let [polls, taking, pairs] = storage
        .try_into()
        .map_err(|_| "invalid namespace frame storage fields")?;
    Ok(FrameDemandFacts {
        generator: bool::restore(generator)?,
        receiver_aliases: Vec::<(usize, usize)>::restore(aliases)?,
        carriers: carriers
            .into_iter()
            .map(restore_carrier_read)
            .collect::<Result<_, _>>()?,
        members: members.into_iter().map(restore_member_read).collect::<Result<_, _>>()?,
        runtime_calls: runtime_facts::restore(runtime_calls, version)?,
        foreign_calls,
        field_tables,
        closures,
        callable_arguments,
        native_calls,
        collection_calls,
        clone_calls,
        external_order,
        formats,
        owned_clones,
        static_methods,
        static_accesses,
        rust_items,
        storage: FrameStorageFacts {
            polls: i64::restore_list(polls)?,
            taking: i64::restore_list(taking)?,
            pairs: i64::restore_list(pairs)?,
        },
    })
}

/// Project the checked target and exactly one supplier of its receiver type.
fn project_member_read(read: &FrameMemberRead) -> Cell {
    let (local, token) = match &read.receiver {
        FrameMemberReceiver::Local(local) => (Some(*local), Cell::None),
        FrameMemberReceiver::Token(ty) => (None, Cell::Some(Box::new(ty.project()))),
    };
    Cell::Tuple(vec![
        encode_incan_symbol_identity(&read.target).project(),
        local.project(),
        token,
    ])
}

/// Restore a selected method receiver while refusing a missing or ambiguous supplier.
fn restore_member_read(value: Cell) -> Result<FrameMemberRead, String> {
    let Cell::Tuple(fields) = value else {
        return Err("invalid namespace member demand".into());
    };
    let [target, local, token] = fields
        .try_into()
        .map_err(|_| "invalid namespace member demand fields")?;
    let receiver = match (Option::<usize>::restore(local)?, Option::<IncanType>::restore(token)?) {
        (Some(local), None) => FrameMemberReceiver::Local(local),
        (None, Some(token)) => FrameMemberReceiver::Token(token),
        _ => return Err("namespace member demand has no unique receiver".into()),
    };
    Ok(FrameMemberRead {
        target: restore_identity(&String::restore(target)?)?,
        receiver,
    })
}

/// Validate the exact fields of a typed carrier demand before planning applies it.
fn restore_carrier_read(value: Cell) -> Result<FrameCarrierRead, String> {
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
    decode_incan_symbol_identity(token)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "namespace nominal selection has no canonical identity".to_owned())
}

#[cfg(test)]
use internal_models_native::namespace_nominal_records::{CollectionCallFacts, ExternalUseOrder, FrameFieldRead};

#[cfg(test)]
mod tests {
    use super::{GenericCallFacts, NominalFrameFacts, decode_nominal_frames, encode_nominal_frames};
    use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, IncanType, SemanticSourceTargetKind, generic};

    /// Preserve checked frame storage and a named member selection without any executable frame.
    #[test]
    fn nominal_frames_preserve_checked_types_and_members() -> Result<(), String> {
        let canonical = CanonicalSymbolId::module_declaration(
            vec!["frame".into()],
            "read",
            SemanticSourceTargetKind::Function,
            HirSourceSpan::new(1, 21),
        );
        let receiver = generic("View".to_owned(), vec![IncanType::TypeVar("T".to_owned())]);
        let mut frame = NominalFrameFacts {
            owner: "frame::read@1..21".to_owned(),
            canonical: canonical.clone(),
            local_count: 2,
            generic_calls: vec![GenericCallFacts {
                target: Some(canonical.clone()),
                receiver: None,
                arguments: vec![IncanType::TypeVar("T".to_owned())],
                rebindable: true,
            }],
            demands: super::FrameDemandFacts {
                generator: true,
                receiver_aliases: vec![(1, 0)],
                carriers: vec![
                    super::FrameCarrierRead::MatchBinding(1),
                    super::FrameCarrierRead::Argument(IncanType::SelfType),
                ],
                runtime_calls: vec![internal_models_native::namespace_nominal_records::RuntimeCallFacts {
                    path: "incan_stdlib_primitives::decode_utf8".into(),
                    start: 5,
                    local: None,
                }],
                foreign_calls: Vec::new(),
                field_tables: Vec::new(),
                closures: Vec::new(),
                callable_arguments: Vec::new(),
                native_calls: Vec::new(),
                collection_calls: Vec::new(),
                clone_calls: Vec::new(),
                external_order: Vec::new(),
                formats: Vec::new(),
                owned_clones: Vec::new(),
                static_methods: Vec::new(),
                static_accesses: Vec::new(),
                rust_items: Vec::new(),
                storage: super::FrameStorageFacts {
                    polls: vec![1],
                    taking: vec![1],
                    pairs: vec![2],
                },
                members: vec![super::FrameMemberRead {
                    target: canonical.generated_member("borrow", SemanticSourceTargetKind::Method),
                    receiver: super::FrameMemberReceiver::Token(receiver),
                }],
            },
        };
        let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
        assert!(encoded.starts_with(b"CRMB"));
        assert_eq!(
            decode_nominal_frames(&encoded)?.as_slice(),
            std::slice::from_ref(&frame)
        );

        frame.demands.foreign_calls.push((
            super::CheckedForeignCall {
                binding: canonical.clone(),
                member: "fabs".into(),
                symbol: "fabs".into(),
                library: "m".into(),
                clove: String::new(),
                configuration: String::new(),
                framework: false,
                header: "math.h".into(),
                parameters: vec![IncanType::TypeVar("T".into())],
                return_type: IncanType::TypeVar("T".into()),
            },
            12,
        ));
        let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
        assert!(encoded.starts_with(b"NSNT\x05"));
        assert_eq!(
            decode_nominal_frames(&encoded)?.as_slice(),
            std::slice::from_ref(&frame)
        );

        frame.demands.field_tables.push((
            super::TypeMetadataTarget {
                member: canonical.generated_member("__fields__", SemanticSourceTargetKind::Method),
                owner: canonical.clone(),
                receiver_type: IncanType::TypeVar("T".into()),
                operation: super::TypeMetadataOperation::Fields,
            },
            23,
        ));
        let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
        assert!(encoded.starts_with(b"NSNT\x06"));
        assert_eq!(
            decode_nominal_frames(&encoded)?.as_slice(),
            std::slice::from_ref(&frame)
        );
        frame.demands.closures.push(super::ClosureFrameFacts {
            branches: Vec::new(),
            statement: 2,
            start: 17,
            destination: 1,
            captures: vec![0],
            shared_text: Vec::new(),
            capture_sources: Vec::new(),
            defaults: vec![false],
            consumes: false,
            send: true,
            sync: false,
            formats: Vec::new(),
        });
        frame.demands.callable_arguments.push(super::CallableArgumentFacts {
            statement: 4,
            start: 19,
            target: canonical,
            slot: 2,
            source: 2,
        });
        let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
        assert!(encoded.starts_with(b"NSNT\x07"));
        assert_eq!(
            decode_nominal_frames(&encoded)?.as_slice(),
            std::slice::from_ref(&frame)
        );
        let target = CanonicalSymbolId {
            kind: SemanticSourceTargetKind::Function,
            ..incan_semantics_core::body_ir::rust_item_identity("std::env::current_exe")
                .ok_or("test fixture has no native identity")?
        };
        frame.demands.native_calls.push(super::NativeCallFacts {
            target,
            arguments: vec![IncanType::TypeVar("T".into())],
            receiver: None,
            result: Some(1),
            operands: Vec::new(),
            start: 20,
        });
        let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
        assert!(encoded.starts_with(b"NSNT\x08"));
        assert_eq!(
            decode_nominal_frames(&encoded)?.as_slice(),
            std::slice::from_ref(&frame)
        );
        frame.demands.native_calls[0].result = Some(frame.local_count);
        let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
        assert_eq!(
            decode_nominal_frames(&encoded).err().as_deref(),
            Some("namespace demand names a local outside its authored frame")
        );
        frame.demands.native_calls[0].result = Some(1);
        frame.demands.native_calls.push(super::NativeCallFacts {
            target: CanonicalSymbolId {
                origin: incan_semantics_core::SymbolOrigin::Package {
                    library: "fixture".into(),
                    module_path: vec!["helpers".into()],
                },
                ..frame.canonical.clone()
            },
            arguments: Vec::new(),
            receiver: None,
            result: Some(0),
            operands: Vec::new(),
            start: 22,
        });
        let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
        assert!(encoded.starts_with(b"NSNT\x09"));
        assert_eq!(
            decode_nominal_frames(&encoded)?.as_slice(),
            std::slice::from_ref(&frame)
        );
        frame.demands.native_calls[1].receiver = Some(0);
        frame.demands.native_calls[1].target.kind = SemanticSourceTargetKind::Method;
        let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
        assert!(encoded.starts_with(b"NSNT\x0a"));
        assert_eq!(
            decode_nominal_frames(&encoded)?.as_slice(),
            std::slice::from_ref(&frame)
        );
        frame.demands.collection_calls.push(super::CollectionCallFacts {
            kind: super::CollectionCallKind::Elements,
            local: 1,
            start: 17,
            text_literal: Some(0),
        });
        frame.demands.external_order = vec![
            super::ExternalUseOrder::Runtime,
            super::ExternalUseOrder::Collection,
            super::ExternalUseOrder::Native,
            super::ExternalUseOrder::Native,
        ];
        let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
        assert!(encoded.starts_with(b"NSNT\x0b"));
        assert_eq!(
            decode_nominal_frames(&encoded)?.as_slice(),
            std::slice::from_ref(&frame)
        );
        frame.demands.collection_calls[0].local = frame.local_count;
        let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
        assert_eq!(
            decode_nominal_frames(&encoded).err().as_deref(),
            Some("namespace demand names a local outside its authored frame")
        );
        frame.demands.collection_calls[0].local = 1;
        frame.demands.clone_calls.push(super::CloneCallFacts {
            local: 1,
            projection: Vec::new(),
            trait_slot: None,
            checked_slot: false,
            start: 19,
        });
        let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
        assert!(encoded.starts_with(b"NSNT\x0c"));
        assert_eq!(
            decode_nominal_frames(&encoded)?.as_slice(),
            std::slice::from_ref(&frame)
        );
        frame.demands.collection_calls.push(super::CollectionCallFacts {
            kind: super::CollectionCallKind::IteratorStart,
            local: 0,
            start: 18,
            text_literal: None,
        });
        frame.demands.external_order.push(super::ExternalUseOrder::Collection);
        let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
        assert!(encoded.starts_with(b"NSNT\x0d"));
        assert_eq!(
            decode_nominal_frames(&encoded)?.as_slice(),
            std::slice::from_ref(&frame)
        );
        frame.demands.collection_calls.push(super::CollectionCallFacts {
            kind: super::CollectionCallKind::Length(vec![super::FrameFieldRead {
                name: "items".into(),
                identity: CanonicalSymbolId {
                    kind: SemanticSourceTargetKind::Field,
                    ..frame.canonical.clone()
                },
            }]),
            local: 1,
            start: 20,
            text_literal: None,
        });
        frame.demands.external_order.push(super::ExternalUseOrder::Collection);
        let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
        assert!(encoded.starts_with(b"NSNT\x0e"));
        assert_eq!(
            decode_nominal_frames(&encoded)?.as_slice(),
            std::slice::from_ref(&frame)
        );
        frame.demands.closures[0].shared_text.push(0);
        frame.demands.closures[0].send = false;
        let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
        assert!(encoded.starts_with(b"NSNT\x0f"));
        assert_eq!(
            decode_nominal_frames(&encoded)?.as_slice(),
            std::slice::from_ref(&frame)
        );
        frame.demands.closures[0].shared_text.push(0);
        let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
        assert_eq!(
            decode_nominal_frames(&encoded).err().as_deref(),
            Some("invalid namespace closure capture loans")
        );
        frame.demands.closures[0].shared_text.pop();
        frame.demands.callable_arguments.clear();
        frame.demands.closures[0].branches.push(super::ClosureBranch {
            statement: 1,
            is_else: false,
        });
        let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
        assert!(encoded.starts_with(b"NSNT\x10"));
        assert_eq!(
            decode_nominal_frames(&encoded)?.as_slice(),
            std::slice::from_ref(&frame)
        );
        frame.demands.collection_calls.push(super::CollectionCallFacts {
            kind: super::CollectionCallKind::DictionaryDefault(Vec::new()),
            local: 1,
            start: 17,
            text_literal: Some(1),
        });
        frame.demands.external_order.push(super::ExternalUseOrder::Collection);
        let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
        assert!(encoded.starts_with(b"NSNT\x11"));
        assert_eq!(
            decode_nominal_frames(&encoded)?.as_slice(),
            std::slice::from_ref(&frame)
        );
        for kind in [
            super::CollectionCallKind::Length(Vec::new()),
            super::CollectionCallKind::WriteIndex {
                fields: Vec::new(),
                value: super::CheckedTextInput::Literal,
                index: super::CheckedTextInput::Local { slot: 2, clone: false },
            },
            super::CollectionCallKind::SliceCursor { item: 2 },
        ] {
            frame.demands.collection_calls.push(super::CollectionCallFacts {
                kind,
                local: 1,
                start: 21,
                text_literal: None,
            });
            frame.demands.external_order.push(super::ExternalUseOrder::Collection);
        }
        let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
        assert!(encoded.starts_with(b"NSNT\x12"));
        assert_eq!(
            decode_nominal_frames(&encoded)?.as_slice(),
            std::slice::from_ref(&frame)
        );
        frame.demands.native_calls[0].operands.push(
            internal_models_native::namespace_nominal_records::NativeOperandFacts {
                parameter: 0,
                value: super::CheckedTextInput::Local { slot: 1, clone: true },
                access: Default::default(),
                fields: vec![super::FrameFieldRead {
                    name: "items".into(),
                    identity: CanonicalSymbolId {
                        kind: SemanticSourceTargetKind::Field,
                        ..frame.canonical.clone()
                    },
                }],
            },
        );
        let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
        assert!(encoded.starts_with(b"NSNT\x13"));
        assert_eq!(
            decode_nominal_frames(&encoded)?.as_slice(),
            std::slice::from_ref(&frame)
        );
        frame.demands.field_tables[0].0.operation = super::TypeMetadataOperation::FieldCount;
        assert_eq!(
            encode_nominal_frames(&[frame]).err().as_deref(),
            Some("namespace field-table declaration requires the checked fields operation")
        );
        Ok(())
    }
}
