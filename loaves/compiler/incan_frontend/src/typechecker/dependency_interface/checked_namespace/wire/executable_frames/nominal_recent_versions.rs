//! Select recent nominal wire versions only when a checked demand needs them.

use internal_models_native::namespace_nominal_records::{
    CheckedSequenceRead, CloneReceiverStep, CollectionCallKind, FrameCarrierRead, NominalFrameFacts,
    NominalFrameVersion,
};

/// Choose the version required by typed writes, carrier fallbacks, or guarded observations.
pub(super) fn additional_read_version(frames: &[NominalFrameFacts]) -> Option<NominalFrameVersion> {
    use internal_models_native::namespace_nominal_records::{NativeCallFacts, StaticCollectionOperation};

    use internal_models_native::namespace_nominal_records::CheckedLiteralEntry;
    use internal_models_native::namespace_nominal_records::{CallableArgumentFacts, CheckedOperandAccess};
    if frames
        .iter()
        .any(|frame| frame.demands.callable_items.iter().any(|item| item.original))
    {
        return Some(NominalFrameVersion::DecoratedItems);
    }
    if frames.iter().any(|frame| {
        frame.demands.collection_calls.iter().any(|call| {
            matches!(
                &call.kind,
                CollectionCallKind::GeneratorMember(_)
                    | CollectionCallKind::GeneratorExpression(_)
                    | CollectionCallKind::GeneratorZip(_)
            )
        })
    }) {
        return Some(NominalFrameVersion::GeneratorOperations);
    }
    if frames.iter().any(|frame| {
        frame
            .demands
            .collection_calls
            .iter()
            .any(|call| matches!(&call.kind, CollectionCallKind::ListGenerator { .. }))
    }) {
        return Some(NominalFrameVersion::ListGeneratorCalls);
    }
    if frames.iter().any(|frame| {
        frame.demands.formats.iter().any(|format| !format.indexed.is_empty())
            || frame
                .demands
                .closures
                .iter()
                .any(|closure| closure.formats.iter().any(|format| !format.indexed.is_empty()))
            || frame.demands.collection_calls.iter().any(|call| {
                matches!(&call.kind, CollectionCallKind::FrozenGenerator(_))
                    || matches!(&call.kind, CollectionCallKind::SpreadLiteral { entries, .. }
                    if entries.iter().any(|entry| matches!(entry, CheckedLiteralEntry::FrozenSetSpread(_))))
            })
    }) {
        return Some(NominalFrameVersion::FrozenObservations);
    }
    if frames.iter().any(|frame| {
        frame
            .demands
            .static_collections
            .iter()
            .any(|read| read.operation.uses_whole_cell_selection())
            || frame
                .demands
                .static_accesses
                .iter()
                .any(|access| access.is_callable_cell())
            || frame
                .demands
                .native_calls
                .iter()
                .any(|call| call.string_conversion_receiver().is_some())
            || frame.demands.collection_calls.iter().any(|call| {
                matches!(
                    &call.kind,
                    CollectionCallKind::Read {
                        operation: CheckedSequenceRead::IndexAfterSlice,
                        ..
                    }
                )
            })
    }) {
        return Some(NominalFrameVersion::StaticSnapshotsAndConversions);
    }
    if frames.iter().any(|frame| {
        frame
            .demands
            .static_collections
            .iter()
            .any(|read| read.operation == StaticCollectionOperation::PatternMatch)
            || frame.demands.collection_calls.iter().any(|call| {
                matches!(&call.kind, CollectionCallKind::Method(method)
                    if method.method.mutates_indexed_hashed_receiver() && method.receiver_path.is_some())
            })
    }) {
        return Some(NominalFrameVersion::StaticMatches);
    }
    if frames.iter().any(|frame| {
        frame
            .demands
            .native_calls
            .iter()
            .any(NativeCallFacts::uses_ordinary_defaults)
    }) {
        return Some(NominalFrameVersion::OrdinaryDefaults);
    }
    if frames.iter().any(|frame| {
        let demands = &frame.demands;
        !demands.callable_defaults.parameters.is_empty()
            || !demands.callable_defaults.supplies.is_empty()
            || demands
                .carriers
                .iter()
                .any(|read| matches!(read, FrameCarrierRead::StoredWalk(_)))
            || demands
                .native_calls
                .iter()
                .any(|call| call.stored_reconstruction_arguments().is_some() || call.indexed_list_length().is_some())
            || demands.collection_calls.iter().any(|call| {
                matches!(&call.kind, CollectionCallKind::Method(method)
                    if method.method.reads_indexed_hashed_receiver() && method.receiver_path.is_some())
            })
    }) {
        return Some(NominalFrameVersion::CallableDefaults);
    }
    if frames.iter().any(|frame| {
        frame.demands.collection_calls.iter().any(|call| {
            matches!(&call.kind, CollectionCallKind::SpreadLiteral { entries, .. }
            if !entries.iter().any(|entry| matches!(entry, CheckedLiteralEntry::Spread(_))))
        })
    }) {
        return Some(NominalFrameVersion::TypedHashEntries);
    }
    let has_literal_index = |path: &[CloneReceiverStep]| {
        path.iter()
            .any(|step| matches!(step, CloneReceiverStep::LiteralIndex(_)))
    };
    if frames.iter().any(|frame| {
        frame
            .demands
            .native_operands()
            .any(|operand| has_literal_index(&operand.indexed_field))
            || frame
                .demands
                .clone_calls
                .iter()
                .any(|call| has_literal_index(&call.projection))
    }) {
        return Some(NominalFrameVersion::LiteralIndexPaths);
    }
    if frames
        .iter()
        .any(|frame| frame.demands.native_calls.iter().any(|call| call.native_constructor))
    {
        return Some(NominalFrameVersion::NativeRecordConstructors);
    }
    if frames.iter().any(|frame| {
        frame
            .demands
            .collection_calls
            .iter()
            .any(|call| matches!(&call.kind, CollectionCallKind::ProjectedCursor { .. }))
    }) {
        return Some(NominalFrameVersion::ProjectedCursors);
    }
    if frames.iter().any(|frame| {
        frame
            .demands
            .collection_calls
            .iter()
            .any(|call| matches!(&call.kind, CollectionCallKind::Method(method) if method.receiver_path.is_some()))
    }) {
        return Some(NominalFrameVersion::ProjectedVectorMethods);
    }
    if frames.iter().any(|frame| {
        frame
            .demands
            .collection_calls
            .iter()
            .any(|call| matches!(&call.kind, CollectionCallKind::IndexedAssignment(_)))
            || frame.demands.native_calls.iter().any(|call| {
                call.receiver_operand()
                    .is_some_and(|operand| matches!(operand.access, CheckedOperandAccess::IndexedField { .. }))
            })
    }) {
        return Some(NominalFrameVersion::NestedAssignments);
    }
    if frames.iter().any(|frame| {
        frame
            .demands
            .collection_calls
            .iter()
            .any(|call| matches!(&call.kind, CollectionCallKind::Contains(fields) if !fields.is_empty()))
            || frame
                .demands
                .native_calls
                .iter()
                .any(|call| call.nonlocal_sequence_input().is_some())
    }) {
        return Some(NominalFrameVersion::SequenceObservations);
    }
    if frames.iter().any(|frame| {
        frame
            .demands
            .static_collections
            .iter()
            .any(|read| read.operation == StaticCollectionOperation::DictionaryEntry)
    }) {
        return Some(NominalFrameVersion::GuardedEntries);
    }
    if frames.iter().any(|frame| {
        frame
            .demands
            .collection_calls
            .iter()
            .any(|call| matches!(&call.kind, CollectionCallKind::IndexedMatch(_)))
    }) {
        return Some(NominalFrameVersion::IndexedMatches);
    }
    if frames.iter().any(|frame| {
        frame
            .demands
            .closures
            .iter()
            .flat_map(|closure| &closure.capture_sources)
            .any(internal_models_native::namespace_nominal_records::ClosureCaptureSource::is_projected)
    }) {
        return Some(NominalFrameVersion::ProjectedCaptures);
    }
    if frames.iter().any(|frame| {
        frame
            .demands
            .callable_arguments
            .iter()
            .any(CallableArgumentFacts::uses_scoped_argument)
    }) {
        return Some(NominalFrameVersion::ScopedCallableArguments);
    }
    if frames.iter().any(|frame| {
        frame.demands.collection_calls.iter().any(|call| {
            matches!(&call.kind, CollectionCallKind::IndexedCompare { operands, .. }
            if operands.iter().any(|operand| matches!(operand.access, CheckedOperandAccess::Index { .. })))
        })
    }) {
        return Some(NominalFrameVersion::ElementComparisons);
    }
    if frames.iter().any(|frame| {
        frame
            .demands
            .native_calls
            .iter()
            .any(NativeCallFacts::uses_associated_application)
    }) {
        return Some(NominalFrameVersion::AssociatedApplications);
    }
    if frames
        .iter()
        .any(|frame| frame.demands.native_calls.iter().any(|call| call.future_site.is_some()))
    {
        return Some(NominalFrameVersion::FutureSites);
    }
    if frames.iter().any(|frame| {
        frame
            .demands
            .native_calls
            .iter()
            .any(NativeCallFacts::has_method_selection)
    }) {
        return Some(NominalFrameVersion::SelectedMethods);
    }

    if frames.iter().any(|frame| {
        frame.demands.collection_calls.iter().any(|call| {
            matches!(
                &call.kind,
                CollectionCallKind::IndexedOperand(_) | CollectionCallKind::IndexedCompare { .. }
            )
        }) || frame
            .demands
            .native_operands()
            .any(|operand| matches!(operand.indexed_field.last(), Some(CloneReceiverStep::Index(_))))
    }) {
        return Some(NominalFrameVersion::IndexedOperands);
    }
    let has_tuple =
        |path: &[CloneReceiverStep]| path.iter().any(|step| matches!(step, CloneReceiverStep::TupleField(_)));
    if frames.iter().any(|frame| {
        frame
            .demands
            .native_operands()
            .any(|operand| has_tuple(&operand.indexed_field))
            || frame.demands.clone_calls.iter().any(|call| has_tuple(&call.projection))
            || frame.demands.collection_calls.iter().any(|call| {
                matches!(
                    call.kind,
                    CollectionCallKind::Read {
                        operation: CheckedSequenceRead::MatchIndex(_),
                        ..
                    }
                )
            })
    }) {
        return Some(NominalFrameVersion::IndexedMatchAndTuple);
    }
    if frames.iter().any(|frame| !frame.demands.callable_items.is_empty()) {
        return Some(NominalFrameVersion::CallableItems);
    }
    if frames.iter().any(|frame| {
        frame
            .demands
            .collection_calls
            .iter()
            .any(|call| matches!(&call.kind, CollectionCallKind::CarrierRead(read) if read.fallback_operand.is_some()))
    }) {
        return Some(NominalFrameVersion::CarrierFallbackOperands);
    }
    if frames.iter().any(|frame| {
        frame.demands.static_collections.iter().any(|read| {
            matches!(
                read.operation,
                StaticCollectionOperation::TextComparison(_)
                    | StaticCollectionOperation::FieldCopy
                    | StaticCollectionOperation::Format(_)
                    | StaticCollectionOperation::DictionaryWrite(_)
            )
        })
    }) {
        return Some(NominalFrameVersion::StaticObservations);
    }
    frames
        .iter()
        .any(|frame| {
            frame.demands.collection_calls.iter().any(|call| {
                matches!(&call.kind, CollectionCallKind::WriteIndex { operands, .. } if !operands.is_empty())
                    || matches!(&call.kind, CollectionCallKind::StoreField { operand: Some(_), .. })
            })
        })
        .then_some(NominalFrameVersion::IndexedWriteOperands)
}
