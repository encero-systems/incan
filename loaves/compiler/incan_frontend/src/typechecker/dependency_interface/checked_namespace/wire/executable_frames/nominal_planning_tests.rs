use super::{GenericCallFacts, NominalFrameFacts, decode_nominal_frames, encode_nominal_frames};
use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, IncanType, SemanticSourceTargetKind, generic};
use internal_models_native::namespace_nominal_records::PositionedOperationDirectory;
use internal_models_native::namespace_nominal_records::{ClosureBranch, ClosureRegion};
use internal_models_native::namespace_operation_sites::{
    CheckedOperation, CheckedOperationSites, LexicalComponent, OperationAddress, OperationFact, OperationFactKind,
    OperationInput, OperationSiteBuilder, SiteOrdinal,
};

/// Preserve checked frame storage and a named member selection without any executable frame.
#[test]
fn nominal_frames_preserve_checked_types_and_members() -> Result<(), String> {
    let mut frame = base_nominal_frame();
    let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
    assert!(matches!(
        super::decode_nominal_frame_atoms(&encoded)?.1.demands(),
        super::NominalFrameVersion::Storage
    ));
    assert_eq!(
        decode_nominal_frames(&encoded)?.as_slice(),
        std::slice::from_ref(&frame)
    );
    check_foreign_and_closure_fields(&mut frame)?;
    check_native_operands(&mut frame)?;
    check_whole_method_receiver()?;
    check_collection_and_clone_fields(&mut frame)?;
    check_branch_and_collection_access(&mut frame)?;
    check_membership_needle()?;
    check_static_collection_fields(frame)
}

/// A slice of a stored entry keeps the indexed path it copies from, and a path without an index is refused.
#[test]
fn sliced_entry_operands_keep_their_indexed_path() -> Result<(), String> {
    use internal_models_native::namespace_nominal_records::{
        CheckedOperandAccess, CheckedTextInput, CloneReceiverStep, NativeOperandFacts,
    };
    let mut frame = base_nominal_frame();
    frame.demands.collection_calls.push(super::CollectionCallFacts {
        kind: super::CollectionCallKind::IndexedOperand(NativeOperandFacts {
            parameter: 0,
            value: CheckedTextInput::Local { slot: 1, clone: false },
            fields: Vec::new(),
            access: CheckedOperandAccess::Slice,
            indexed_field: vec![CloneReceiverStep::Index(CheckedTextInput::Local {
                slot: 2,
                clone: false,
            })],
            payload_steps: Vec::new(),
        }),
        local: 1,
        start: 17,
        text_literal: None,
    });
    frame.demands.external_order = vec![super::ExternalUseOrder::Collection];
    let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
    assert_eq!(
        decode_nominal_frames(&encoded)?.as_slice(),
        std::slice::from_ref(&frame)
    );
    let super::CollectionCallKind::IndexedOperand(operand) = &mut frame.demands.collection_calls[0].kind else {
        return Err("test fixture lost its sliced entry operand".into());
    };
    operand.indexed_field = vec![CloneReceiverStep::TupleField(0)];
    let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
    assert_eq!(
        decode_nominal_frames(&encoded).err().as_deref(),
        Some("invalid namespace sliced entry operand")
    );
    Ok(())
}

/// A call argument copied out of static storage and a cursor that changes a whole list's items keep their places, in a
/// row that only a reader knowing them decodes.
#[test]
fn storage_places_select_their_own_version() -> Result<(), String> {
    use internal_models_native::namespace_nominal_records::{
        CheckedOperandAccess, CheckedTextInput, NativeCallFacts, NativeOperandFacts,
    };

    let operand = |value| NativeOperandFacts {
        parameter: 0,
        value,
        fields: Vec::new(),
        access: CheckedOperandAccess::Direct,
        indexed_field: Vec::new(),
        payload_steps: Vec::new(),
    };
    let mut passes_static = base_nominal_frame();
    passes_static.demands.native_calls.push(NativeCallFacts {
        target: passes_static.canonical.clone(),
        receiver: None,
        operands: vec![operand(CheckedTextInput::Static)],
        arguments: Vec::new(),
        trait_arguments: None,
        future_site: None,
        result: Some(1),
        defaults: Vec::new(),
        native_constructor: false,
        start: 17,
    });
    let mut changes_items = base_nominal_frame();
    changes_items.demands.collection_calls.push(super::CollectionCallFacts {
        kind: super::CollectionCallKind::ProjectedCursor {
            source: operand(CheckedTextInput::Local { slot: 1, clone: false }),
            item: 2,
            writable: true,
        },
        local: 1,
        start: 17,
        text_literal: None,
    });
    changes_items.demands.external_order = vec![super::ExternalUseOrder::Collection];
    for frame in [&passes_static, &changes_items] {
        let encoded = encode_nominal_frames(std::slice::from_ref(frame))?;
        assert!(matches!(
            super::decode_nominal_frame_atoms(&encoded)?.1.demands(),
            super::NominalFrameVersion::StoragePlaces
        ));
        assert_eq!(decode_nominal_frames(&encoded)?.as_slice(), std::slice::from_ref(frame));
    }
    // A shared poll of the same list is a borrowed cursor, so a cursor that only reads names no whole list.
    let super::CollectionCallKind::ProjectedCursor { writable, .. } =
        &mut changes_items.demands.collection_calls[0].kind
    else {
        return Err("test fixture lost its cursor".into());
    };
    *writable = false;
    let encoded = encode_nominal_frames(std::slice::from_ref(&changes_items))?;
    assert_eq!(
        decode_nominal_frames(&encoded).err().as_deref(),
        Some("invalid namespace projected cursor source")
    );
    Ok(())
}

/// Admit the receiver-only invocation's exact checked local without assigning a projected operand to a sibling slot.
fn check_whole_method_receiver() -> Result<(), String> {
    use internal_models_native::namespace_nominal_records::{
        CheckedOperandAccess, CheckedTextInput, NativeCallFacts, NativeOperandFacts,
    };

    let mut frame = base_nominal_frame();
    frame.demands.native_calls.push(NativeCallFacts {
        target: CanonicalSymbolId {
            kind: SemanticSourceTargetKind::Method,
            namespace: incan_semantics_core::SymbolNamespace::Member,
            ..frame.canonical.clone()
        },
        receiver: Some(0),
        operands: vec![NativeOperandFacts {
            parameter: 0,
            value: CheckedTextInput::Local { slot: 0, clone: false },
            fields: Vec::new(),
            access: CheckedOperandAccess::Direct,
            indexed_field: Vec::new(),
            payload_steps: Vec::new(),
        }],
        arguments: Vec::new(),
        trait_arguments: None,
        future_site: None,
        result: Some(1),
        defaults: Vec::new(),
        native_constructor: false,
        start: 17,
    });
    let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
    assert!(matches!(
        super::decode_nominal_frame_atoms(&encoded)?.1.demands(),
        super::NominalFrameVersion::MethodArguments
    ));
    assert_eq!(
        decode_nominal_frames(&encoded)?.as_slice(),
        std::slice::from_ref(&frame)
    );
    frame.demands.native_calls[0].operands[0].value = CheckedTextInput::Local { slot: 1, clone: false };
    let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
    assert_eq!(
        decode_nominal_frames(&encoded).err().as_deref(),
        Some("invalid namespace checked method operand boundary")
    );
    Ok(())
}

/// Preserve an independently prepared needle and refuse a slot other than the written needle.
fn check_membership_needle() -> Result<(), String> {
    use internal_models_native::namespace_nominal_records::{
        CheckedOperandAccess, CheckedTextInput, CollectionCallFacts, CollectionCallKind, NativeOperandFacts,
    };

    let mut frame = base_nominal_frame();
    frame.demands.collection_calls.push(CollectionCallFacts {
        kind: CollectionCallKind::Contains(Vec::new()),
        local: 0,
        text_literal: Some(1),
        start: 17,
    });
    frame.demands.collection_calls.push(CollectionCallFacts {
        kind: CollectionCallKind::ContainsOperand {
            fields: Vec::new(),
            needle: NativeOperandFacts {
                parameter: 0,
                value: CheckedTextInput::Local { slot: 1, clone: false },
                fields: Vec::new(),
                access: CheckedOperandAccess::Direct,
                indexed_field: Vec::new(),
                payload_steps: Vec::new(),
            },
        },
        local: 0,
        text_literal: None,
        start: 18,
    });
    let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
    assert!(matches!(
        super::decode_nominal_frame_atoms(&encoded)?.1.demands(),
        super::NominalFrameVersion::CarrierWrite
    ));
    assert_eq!(
        decode_nominal_frames(&encoded)?.as_slice(),
        std::slice::from_ref(&frame)
    );
    let CollectionCallKind::ContainsOperand { needle, .. } = &mut frame.demands.collection_calls[1].kind else {
        return Err("test lost its membership needle".into());
    };
    needle.parameter = 1;
    let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
    assert_eq!(
        decode_nominal_frames(&encoded).err().as_deref(),
        Some("invalid checked membership needle slot")
    );
    Ok(())
}

/// Distinguish same-byte operations by their original checked input slots and refuse unbound positions.
#[test]
fn nominal_frame_operation_sites_preserve_prefixes_and_require_exact_facts() -> Result<(), String> {
    let mut frame = base_nominal_frame();
    let old = encode_nominal_frames(std::slice::from_ref(&frame))?;
    assert!(decode_nominal_frames(&old)?[0].demands.operation_sites.is_none());

    frame.demands.operation_sites = Some(CheckedOperationSites::default());
    let empty = encode_nominal_frames(std::slice::from_ref(&frame))?;
    assert!(matches!(
        super::decode_nominal_frame_atoms(&empty)?.1,
        super::NominalFrameProfile::Positioned {
            directory: PositionedOperationDirectory::Empty,
            ..
        }
    ));
    assert_eq!(decode_nominal_frames(&empty)?.as_slice(), std::slice::from_ref(&frame));

    let mut second = base_nominal_frame();
    second.owner.push_str("_later");
    let mut frames = [frame, second];
    let mixed = encode_nominal_frames(&frames)?;
    assert!(matches!(
        super::decode_nominal_frame_atoms(&mixed)?.1,
        super::NominalFrameProfile::Positioned {
            directory: PositionedOperationDirectory::Inline,
            ..
        }
    ));
    assert_eq!(decode_nominal_frames(&mixed)?.as_slice(), &frames);
    frames[1].demands.operation_sites = Some(CheckedOperationSites::default());
    let both_issued = encode_nominal_frames(&frames)?;
    assert!(both_issued.len() < mixed.len());
    assert_eq!(decode_nominal_frames(&both_issued)?.as_slice(), &frames);
    let [mut frame, _] = frames;

    let mut prefixes = OperationSiteBuilder::default();
    let statement = prefixes.intern(None, LexicalComponent::Statement(2));
    let else_arm = prefixes.intern(Some(statement), LexicalComponent::Else);
    let format = prefixes.intern(Some(else_arm), LexicalComponent::Statement(0));
    assert_eq!(prefixes.intern(Some(else_arm), LexicalComponent::Statement(0)), format);
    let operation = |position| CheckedOperation {
        address: OperationAddress {
            site: format,
            input: OperationInput::FormatPart(position),
        },
        facts: vec![OperationFact {
            kind: OperationFactKind::Runtime,
            position: 0,
        }],
    };
    frame.demands.native_calls.push(super::NativeCallFacts {
        target: frame.canonical.clone(),
        arguments: Vec::new(),
        receiver: None,
        trait_arguments: None,
        future_site: None,
        result: Some(0),
        operands: Vec::new(),
        defaults: Vec::new(),
        native_constructor: false,
        start: 10,
    });
    frame.demands.operation_sites = Some(CheckedOperationSites {
        sites: prefixes.finish().into(),
        operations: vec![
            operation(1),
            operation(4),
            CheckedOperation {
                address: OperationAddress {
                    site: statement,
                    input: OperationInput::Callee,
                },
                facts: vec![OperationFact {
                    kind: OperationFactKind::NativeCall,
                    position: 0,
                }],
            },
        ],
    });
    let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
    assert!(matches!(
        super::decode_nominal_frame_atoms(&encoded)?.1,
        super::NominalFrameProfile::Positioned {
            demands: super::NominalFrameVersion::SourceBoundaries,
            directory: PositionedOperationDirectory::Inline,
        }
    ));
    assert_eq!(
        decode_nominal_frames(&encoded)?.as_slice(),
        std::slice::from_ref(&frame)
    );
    for predecessor in [
        super::NominalFrameProfile::Historical(super::NominalFrameVersion::OperationSites),
        super::NominalFrameProfile::Historical(super::NominalFrameVersion::CompactOperationSites),
        super::NominalFrameProfile::Positioned {
            demands: super::NominalFrameVersion::SourceBoundaries,
            directory: PositionedOperationDirectory::Compact,
        },
    ] {
        let predecessor = super::encode_frame_profile(std::slice::from_ref(&frame), predecessor)?;
        assert_eq!(
            decode_nominal_frames(&predecessor)?.as_slice(),
            std::slice::from_ref(&frame)
        );
        assert!(
            encoded.len() < predecessor.len(),
            "positioned shard did not shrink: predecessor={} positioned={}",
            predecessor.len(),
            encoded.len()
        );
    }

    let sites = frame
        .demands
        .operation_sites
        .as_mut()
        .ok_or("missing operation sites")?;
    sites.operations[1].address.input = OperationInput::FormatPart(1);
    let malformed = encode_nominal_frames(std::slice::from_ref(&frame))?;
    assert!(matches!(decode_nominal_frames(&malformed), Err(why) if why.contains("duplicate checked operation")));

    let sites = frame
        .demands
        .operation_sites
        .as_mut()
        .ok_or("missing operation sites")?;
    sites.operations[1].address.input = OperationInput::FormatPart(4);
    sites.operations[1].facts[0].position = 1;
    let malformed = encode_nominal_frames(std::slice::from_ref(&frame))?;
    assert!(matches!(decode_nominal_frames(&malformed), Err(why) if why.contains("absent fact")));

    let sites = frame
        .demands
        .operation_sites
        .as_mut()
        .ok_or("missing operation sites")?;
    sites.operations[1].facts[0].position = 0;
    std::sync::Arc::get_mut(&mut sites.sites).ok_or("test still shares the lexical directory")?[0].parent =
        Some(SiteOrdinal(0));
    let malformed = encode_nominal_frames(std::slice::from_ref(&frame))?;
    assert!(
        matches!(decode_nominal_frames(&malformed), Err(why) if why.contains("invalid or duplicate checked lexical prefix"))
    );
    Ok(())
}

/// Start with checked generic storage and member selection, before any optional demand fields are added.
fn base_nominal_frame() -> NominalFrameFacts {
    let canonical = CanonicalSymbolId::module_declaration(
        vec!["frame".into()],
        "read",
        SemanticSourceTargetKind::Function,
        HirSourceSpan::new(1, 21),
    );
    let receiver = generic("View".to_owned(), vec![IncanType::TypeVar("T".to_owned())]);
    NominalFrameFacts {
        owner: "frame::read@1..21".to_owned(),
        canonical: canonical.clone(),
        local_count: 3,
        generic_calls: vec![GenericCallFacts {
            target: Some(canonical.clone()),
            receiver: None,
            arguments: vec![IncanType::TypeVar("T".to_owned())],
            rebindable: true,
        }],
        demands: super::FrameDemandFacts {
            operation_sites: None,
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
            callable_defaults: Default::default(),
            callable_items: Vec::new(),
            native_calls: Vec::new(),
            collection_calls: Vec::new(),
            clone_calls: Vec::new(),
            external_order: Vec::new(),
            formats: Vec::new(),
            owned_clones: Vec::new(),
            static_methods: Vec::new(),
            static_accesses: Vec::new(),
            static_writes: Vec::new(),
            static_collections: Vec::new(),
            rust_items: Vec::new(),
            storage: super::FrameStorageFacts {
                polls: vec![1],
                taking: vec![1],
                pairs: vec![2],
                text_loops: None,
            },
            members: vec![super::FrameMemberRead {
                target: canonical.generated_member("borrow", SemanticSourceTargetKind::Method),
                receiver: super::FrameMemberReceiver::Token(receiver),
            }],
        },
    }
}

/// Extend the existing frame through the foreign, field table, and lifted closure record versions.
fn check_foreign_and_closure_fields(frame: &mut NominalFrameFacts) -> Result<(), String> {
    let canonical = frame.canonical.clone();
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
    let encoded = encode_nominal_frames(std::slice::from_ref(frame))?;
    assert!(encoded.starts_with(b"NSNT\x05"));
    assert_eq!(decode_nominal_frames(&encoded)?.as_slice(), std::slice::from_ref(frame));

    frame.demands.field_tables.push((
        super::TypeMetadataTarget {
            member: canonical.generated_member("__fields__", SemanticSourceTargetKind::Method),
            owner: canonical.clone(),
            receiver_type: IncanType::TypeVar("T".into()),
            operation: super::TypeMetadataOperation::Fields,
        },
        23,
    ));
    let encoded = encode_nominal_frames(std::slice::from_ref(frame))?;
    assert!(encoded.starts_with(b"NSNT\x06"));
    assert_eq!(decode_nominal_frames(&encoded)?.as_slice(), std::slice::from_ref(frame));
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
    frame.demands.callable_arguments.push(
        internal_models_native::namespace_nominal_records::CallableArgumentFacts {
            branches: Vec::new(),
            fields: Vec::new(),
            statement: 4,
            start: 19,
            target: canonical,
            slot: 2,
            source: super::CallableArgumentSource::Closure(2),
        },
    );
    let encoded = encode_nominal_frames(std::slice::from_ref(frame))?;
    assert!(encoded.starts_with(b"NSNT\x07"));
    assert_eq!(decode_nominal_frames(&encoded)?.as_slice(), std::slice::from_ref(frame));
    Ok(())
}

/// Round-trip source, compiled, and associated native callable selections, including a refused destination slot.
fn check_native_operands(frame: &mut NominalFrameFacts) -> Result<(), String> {
    let target = CanonicalSymbolId {
        kind: SemanticSourceTargetKind::Function,
        ..incan_semantics_core::body_ir::rust_item_identity("std::env::current_exe")
            .ok_or("test fixture has no native identity")?
    };
    frame.demands.native_calls.push(super::NativeCallFacts {
        target,
        arguments: vec![IncanType::TypeVar("T".into())],
        receiver: None,
        trait_arguments: None,
        future_site: None,
        result: Some(1),
        operands: Vec::new(),
        defaults: Vec::new(),
        native_constructor: false,
        start: 20,
    });
    let encoded = encode_nominal_frames(std::slice::from_ref(frame))?;
    assert!(encoded.starts_with(b"NSNT\x08"));
    assert_eq!(decode_nominal_frames(&encoded)?.as_slice(), std::slice::from_ref(frame));
    frame.demands.native_calls[0].result = Some(frame.local_count);
    let encoded = encode_nominal_frames(std::slice::from_ref(frame))?;
    assert_eq!(
        decode_nominal_frames(&encoded).err(),
        Some(format!(
            "namespace demand names a local outside its authored frame: native call in `{}`",
            frame.owner
        ))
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
        trait_arguments: None,
        future_site: None,
        result: Some(0),
        operands: Vec::new(),
        defaults: Vec::new(),
        native_constructor: false,
        start: 22,
    });
    let encoded = encode_nominal_frames(std::slice::from_ref(frame))?;
    assert!(encoded.starts_with(b"NSNT\x09"));
    assert_eq!(decode_nominal_frames(&encoded)?.as_slice(), std::slice::from_ref(frame));
    let associated = super::NativeCallFacts {
        target: CanonicalSymbolId {
            kind: SemanticSourceTargetKind::Method,
            origin: incan_semantics_core::SymbolOrigin::Module(vec!["helpers".into()]),
            declaration_name: incan_lang::lang::conventions::NEW_METHOD.into(),
            ..frame.canonical.clone()
        },
        arguments: Vec::new(),
        receiver: None,
        trait_arguments: None,
        future_site: None,
        result: Some(0),
        operands: Vec::new(),
        defaults: Vec::new(),
        native_constructor: false,
        start: 22,
    };
    let original = std::mem::replace(&mut frame.demands.native_calls, vec![associated]);
    let encoded = encode_nominal_frames(std::slice::from_ref(frame))?;
    assert_eq!(decode_nominal_frames(&encoded)?.as_slice(), std::slice::from_ref(frame));
    frame.demands.native_calls = original;
    frame.demands.native_calls[1].receiver = Some(0);
    frame.demands.native_calls[1].target.kind = SemanticSourceTargetKind::Method;
    let encoded = encode_nominal_frames(std::slice::from_ref(frame))?;
    assert!(encoded.starts_with(b"NSNT\x0a"));
    assert_eq!(decode_nominal_frames(&encoded)?.as_slice(), std::slice::from_ref(frame));
    frame.demands.native_calls[1].trait_arguments = Some(vec![IncanType::TypeVar("T".into())]);
    let encoded = encode_nominal_frames(std::slice::from_ref(frame))?;
    assert!(encoded.starts_with(b"NSNT\x37"));
    assert_eq!(decode_nominal_frames(&encoded)?.as_slice(), std::slice::from_ref(frame));
    // A receiverless trait slot names the type parameter whose closed argument selects its implementation.
    let selected = &mut frame.demands.native_calls[1];
    selected.receiver = None;
    selected.arguments = vec![IncanType::TypeVar("K".into())];
    selected.trait_arguments = Some(Vec::new());
    let encoded = encode_nominal_frames(std::slice::from_ref(frame))?;
    assert_eq!(decode_nominal_frames(&encoded)?.as_slice(), std::slice::from_ref(frame));
    let selected = &mut frame.demands.native_calls[1];
    selected.receiver = Some(0);
    selected.arguments = Vec::new();
    frame.demands.native_calls[1].trait_arguments = None;
    Ok(())
}

/// Round-trip collection effects in checked order and reject a collection anchored outside the frame.
fn check_collection_and_clone_fields(frame: &mut NominalFrameFacts) -> Result<(), String> {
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
    let encoded = encode_nominal_frames(std::slice::from_ref(frame))?;
    assert!(encoded.starts_with(b"NSNT\x0b"));
    assert_eq!(decode_nominal_frames(&encoded)?.as_slice(), std::slice::from_ref(frame));
    frame.demands.collection_calls[0].local = frame.local_count;
    let encoded = encode_nominal_frames(std::slice::from_ref(frame))?;
    assert_eq!(
        decode_nominal_frames(&encoded).err(),
        Some(format!(
            "namespace demand names a local outside its authored frame: collection call in `{}`",
            frame.owner
        ))
    );
    frame.demands.collection_calls[0].local = 1;
    frame.demands.clone_calls.push(super::CloneCallFacts {
        local: 1,
        projection: Vec::new(),
        trait_slot: None,
        checked_slot: false,
        start: 19,
    });
    let encoded = encode_nominal_frames(std::slice::from_ref(frame))?;
    assert!(encoded.starts_with(b"NSNT\x0c"));
    assert_eq!(decode_nominal_frames(&encoded)?.as_slice(), std::slice::from_ref(frame));
    frame.demands.collection_calls.push(super::CollectionCallFacts {
        kind: super::CollectionCallKind::IteratorStart,
        local: 0,
        start: 18,
        text_literal: None,
    });
    frame.demands.external_order.push(super::ExternalUseOrder::Collection);
    let encoded = encode_nominal_frames(std::slice::from_ref(frame))?;
    assert!(encoded.starts_with(b"NSNT\x0d"));
    assert_eq!(decode_nominal_frames(&encoded)?.as_slice(), std::slice::from_ref(frame));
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
    let encoded = encode_nominal_frames(std::slice::from_ref(frame))?;
    assert!(encoded.starts_with(b"NSNT\x0e"));
    assert_eq!(decode_nominal_frames(&encoded)?.as_slice(), std::slice::from_ref(frame));
    Ok(())
}

/// Check closure capture validation and the successive collection read and write versions.
fn check_branch_and_collection_access(frame: &mut NominalFrameFacts) -> Result<(), String> {
    frame.demands.closures[0].shared_text.push(0);
    frame.demands.closures[0].send = false;
    let encoded = encode_nominal_frames(std::slice::from_ref(frame))?;
    assert!(encoded.starts_with(b"NSNT\x0f"));
    assert_eq!(decode_nominal_frames(&encoded)?.as_slice(), std::slice::from_ref(frame));
    frame.demands.closures[0].shared_text.push(0);
    let encoded = encode_nominal_frames(std::slice::from_ref(frame))?;
    assert_eq!(
        decode_nominal_frames(&encoded).err().as_deref(),
        Some("invalid namespace closure capture loans")
    );
    frame.demands.closures[0].shared_text.pop();
    frame.demands.callable_arguments.clear();
    frame.demands.closures[0].branches.push(ClosureBranch {
        statement: 1,
        region: ClosureRegion::Then,
    });
    let encoded = encode_nominal_frames(std::slice::from_ref(frame))?;
    assert!(encoded.starts_with(b"NSNT\x10"));
    assert_eq!(decode_nominal_frames(&encoded)?.as_slice(), std::slice::from_ref(frame));
    frame.demands.collection_calls.push(super::CollectionCallFacts {
        kind: super::CollectionCallKind::DictionaryDefault(Vec::new()),
        local: 1,
        start: 17,
        text_literal: Some(1),
    });
    frame.demands.external_order.push(super::ExternalUseOrder::Collection);
    let encoded = encode_nominal_frames(std::slice::from_ref(frame))?;
    assert!(encoded.starts_with(b"NSNT\x11"));
    assert_eq!(decode_nominal_frames(&encoded)?.as_slice(), std::slice::from_ref(frame));
    for kind in [
        super::CollectionCallKind::Length(Vec::new()),
        super::CollectionCallKind::WriteIndex {
            fields: Vec::new(),
            value: super::CheckedTextInput::Literal,
            index: super::CheckedTextInput::Local { slot: 2, clone: false },
            operands: Vec::new(),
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
    let encoded = encode_nominal_frames(std::slice::from_ref(frame))?;
    assert!(encoded.starts_with(b"NSNT\x12"));
    assert_eq!(decode_nominal_frames(&encoded)?.as_slice(), std::slice::from_ref(frame));
    frame.demands.native_calls[0].operands.push(
        internal_models_native::namespace_nominal_records::NativeOperandFacts {
            parameter: 0,
            value: super::CheckedTextInput::Local { slot: 1, clone: true },
            access: Default::default(),
            indexed_field: Vec::new(),
            payload_steps: Vec::new(),
            fields: vec![super::FrameFieldRead {
                name: "items".into(),
                identity: CanonicalSymbolId {
                    kind: SemanticSourceTargetKind::Field,
                    ..frame.canonical.clone()
                },
            }],
        },
    );
    let encoded = encode_nominal_frames(std::slice::from_ref(frame))?;
    assert!(encoded.starts_with(b"NSNT\x13"));
    assert_eq!(decode_nominal_frames(&encoded)?.as_slice(), std::slice::from_ref(frame));
    frame.demands.carriers.push(super::FrameCarrierRead::StoredWalk(0));
    let encoded = encode_nominal_frames(std::slice::from_ref(frame))?;
    assert!(matches!(
        super::decode_nominal_frame_atoms(&encoded)?.1.demands(),
        super::NominalFrameVersion::CallableDefaults
    ));
    assert_eq!(decode_nominal_frames(&encoded)?.as_slice(), std::slice::from_ref(frame));

    frame.demands.native_calls[1].defaults.push(1);
    let encoded = encode_nominal_frames(std::slice::from_ref(frame))?;
    assert!(matches!(
        super::decode_nominal_frame_atoms(&encoded)?.1.demands(),
        super::NominalFrameVersion::OrdinaryDefaults
    ));
    assert_eq!(decode_nominal_frames(&encoded)?.as_slice(), std::slice::from_ref(frame));

    check_typed_callable_defaults()
}

/// Round-trip independently typed suppliers and report a rejected parameter field at its selected owner.
fn check_typed_callable_defaults() -> Result<(), String> {
    let mut frame = base_nominal_frame();
    let checked = &mut frame.demands.callable_defaults;
    use internal_models_native::namespace_nominal_records::{CallableParameterUses, CallableSupplier, CallableSupply};
    checked.parameters.insert(
        0,
        CallableParameterUses {
            invokes: vec![(2, vec![1])],
            forwards: vec![(frame.canonical.clone(), 1)],
            mutable: true,
        },
    );
    checked.supplies.insert(
        17,
        vec![
            CallableSupply {
                parameter: 0,
                source: CallableSupplier::Named(frame.canonical.clone(), vec![IncanType::TypeVar("T".into())]),
            },
            CallableSupply {
                parameter: 1,
                source: CallableSupplier::Forwarded(0),
            },
        ],
    );
    let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
    assert!(matches!(
        super::decode_nominal_frame_atoms(&encoded)?.1.demands(),
        super::NominalFrameVersion::TypedCallableDefaults
    ));
    assert_eq!(
        decode_nominal_frames(&encoded)?.as_slice(),
        std::slice::from_ref(&frame)
    );
    let profile = super::NominalFrameProfile::Historical(super::NominalFrameVersion::TypedCallableDefaults);
    let super::Cell::Tuple(mut demands) = super::project_demands(&frame.demands, profile, &frame.owner)? else {
        return Err("expected nominal frame demand fields".into());
    };
    let Some(super::Cell::Record(fields)) = demands.last_mut() else {
        return Err("expected typed callable default fields".into());
    };
    let Some((_, parameters)) = fields.iter_mut().find(|(key, _)| *key == super::field(b"params")) else {
        return Err("expected callable parameter uses".into());
    };
    *parameters = super::Cell::Boolean(false);
    let error = super::restore_demands(super::Cell::Tuple(demands), profile, &frame.owner)
        .err()
        .ok_or("invalid callable parameter field was admitted")?;
    assert!(error.contains(&frame.owner));
    assert!(error.contains("callable_defaults.parameters"));
    Ok(())
}

/// Round-trip guarded static accesses and refuse a field table with an incompatible operation.
fn check_static_collection_fields(mut frame: NominalFrameFacts) -> Result<(), String> {
    use internal_models_native::namespace_nominal_records::{
        StaticAccessFacts, StaticCollectionOperation, StaticCollectionReadFacts, StaticMatchBinding,
        StaticReceiverProjection,
    };
    frame.demands.static_collections.push(StaticCollectionReadFacts {
        reversed: false,
        storage: StaticAccessFacts {
            storage: frame
                .canonical
                .generated_member("selection", SemanticSourceTargetKind::Static),
            storage_type: IncanType::TypeVar("T".into()),
            start: 22,
        },
        receiver: StaticReceiverProjection {
            fields: Vec::new(),
            statement: 4,
            branches: Vec::new(),
        },
        operation: StaticCollectionOperation::PatternMatch,
        arity: 0,
        result: None,
        operands: Vec::new(),
        match_bindings: vec![StaticMatchBinding {
            local: 1,
            copy_payload: true,
        }],
    });
    frame
        .demands
        .external_order
        .push(super::ExternalUseOrder::StaticCollectionRead);
    let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
    assert!(matches!(
        super::decode_nominal_frame_atoms(&encoded)?.1.demands(),
        super::NominalFrameVersion::StaticMatches
    ));
    assert_eq!(
        decode_nominal_frames(&encoded)?.as_slice(),
        std::slice::from_ref(&frame)
    );

    use incan_lang::lang::surface::list_methods::ListMethodId;
    for (operation, arity) in [
        (StaticCollectionOperation::ListSnapshotWrite(ListMethodId::Append), 1),
        (StaticCollectionOperation::ListSnapshotSlice, 0),
        (StaticCollectionOperation::ListSnapshotIndex, 1),
        (StaticCollectionOperation::ScalarRead, 0),
        (StaticCollectionOperation::ScalarWrite, 0),
    ] {
        let snapshot = frame
            .demands
            .static_collections
            .last_mut()
            .ok_or("the fixture needs a selected static receiver")?;
        snapshot.operation = operation;
        snapshot.arity = arity;
        snapshot.match_bindings.clear();
        if operation.scalar_store().is_some() {
            snapshot.storage.storage_type = IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Bool);
        }
        let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
        assert!(matches!(
            super::decode_nominal_frame_atoms(&encoded)?.1.demands(),
            super::NominalFrameVersion::StaticSnapshotsAndConversions
        ));
        assert_eq!(
            decode_nominal_frames(&encoded)?.as_slice(),
            std::slice::from_ref(&frame)
        );
    }

    use incan_lang::lang::surface::set_methods::SetMethodId;
    for (method, arity) in [(SetMethodId::Add, 1), (SetMethodId::Clear, 0)] {
        let write = frame
            .demands
            .static_collections
            .last_mut()
            .ok_or("the fixture needs a selected static receiver")?;
        write.operation = StaticCollectionOperation::SetWrite(method);
        write.arity = arity;
        let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
        assert!(
            super::decode_nominal_frame_atoms(&encoded)?.1.demands() == super::NominalFrameVersion::GuardedSetWrites
        );
        assert_eq!(
            decode_nominal_frames(&encoded)?.as_slice(),
            std::slice::from_ref(&frame)
        );
    }

    let read = frame
        .demands
        .static_collections
        .last_mut()
        .ok_or("missing guarded comparison")?;
    read.operation = StaticCollectionOperation::StructuralComparison(
        internal_models_native::namespace_nominal_records::CheckedComparison::Less,
    );
    read.arity = 1;
    let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
    assert!(
        super::decode_nominal_frame_atoms(&encoded)?.1.demands()
            == super::NominalFrameVersion::GuardedStructuralComparisons
    );
    assert_eq!(
        decode_nominal_frames(&encoded)?.as_slice(),
        std::slice::from_ref(&frame)
    );
    check_positioned_receiver_comparison(&mut frame)?;
    check_race_callbacks(&mut frame)?;
    frame.demands.field_tables[0].0.operation = super::TypeMetadataOperation::FieldCount;
    assert_eq!(
        encode_nominal_frames(&[frame]).err().as_deref(),
        Some("namespace field-table declaration requires the checked fields operation")
    );
    Ok(())
}

/// Accept a receiver-only comparison through its issued directory without requiring a precedence field.
fn check_positioned_receiver_comparison(frame: &mut NominalFrameFacts) -> Result<(), String> {
    use super::{NominalFrameProfile, NominalFrameVersion};
    use internal_models_native::namespace_nominal_records::{CheckedComparison, StaticCollectionOperation};

    let read = frame
        .demands
        .static_collections
        .first_mut()
        .ok_or("missing guarded receiver")?;
    read.operation = StaticCollectionOperation::StructuralComparison(CheckedComparison::Equal);
    read.arity = 0;
    let preceding = super::encode_frame_version(
        std::slice::from_ref(frame),
        NominalFrameVersion::GuardedStructuralComparisons,
    )?;
    assert!(
        matches!(decode_nominal_frames(&preceding), Err(why) if why.contains("invalid namespace guarded collection selection"))
    );
    let mut prefix = OperationSiteBuilder::default();
    let statement = prefix.intern(None, LexicalComponent::Statement(4));
    frame.demands.operation_sites = Some(CheckedOperationSites {
        sites: prefix.finish().into(),
        operations: vec![CheckedOperation {
            address: OperationAddress {
                site: statement,
                input: OperationInput::Primary,
            },
            facts: vec![OperationFact {
                kind: OperationFactKind::StaticCollection,
                position: 0,
            }],
        }],
    });
    let encoded = encode_nominal_frames(std::slice::from_ref(frame))?;
    assert!(matches!(
        super::decode_nominal_frame_atoms(&encoded)?.1,
        NominalFrameProfile::Positioned {
            demands: NominalFrameVersion::GuardedStructuralComparisons,
            directory: PositionedOperationDirectory::Inline,
        }
    ));
    assert_eq!(decode_nominal_frames(&encoded)?.as_slice(), std::slice::from_ref(frame));
    Ok(())
}

/// Preserve the selected future/binding pairs and lexical address without storing either callback body.
fn check_race_callbacks(frame: &mut NominalFrameFacts) -> Result<(), String> {
    use internal_models_native::namespace_nominal_records::{
        CheckedRace, CheckedRaceArm, CollectionCallFacts, CollectionCallKind,
    };
    frame.local_count = frame.local_count.max(5);
    frame.demands.collection_calls.push(CollectionCallFacts {
        local: 4,
        start: 22,
        text_literal: None,
        kind: CollectionCallKind::Race(CheckedRace {
            arms: [
                CheckedRaceArm { future: 0, binding: 1 },
                CheckedRaceArm { future: 2, binding: 3 },
            ],
            statement: 6,
            branches: vec![ClosureBranch {
                statement: 2,
                region: ClosureRegion::Else,
            }],
        }),
    });
    frame.demands.external_order.push(super::ExternalUseOrder::Collection);
    let frame = &*frame;
    let encoded = encode_nominal_frames(std::slice::from_ref(frame))?;
    assert!(super::decode_nominal_frame_atoms(&encoded)?.1.demands() == super::NominalFrameVersion::RaceCallbacks);
    assert_eq!(decode_nominal_frames(&encoded)?.as_slice(), std::slice::from_ref(frame));
    Ok(())
}
