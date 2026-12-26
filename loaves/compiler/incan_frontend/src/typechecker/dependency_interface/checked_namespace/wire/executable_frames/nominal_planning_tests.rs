use super::{
    CallableParameterUses, Cell, FrameCarrierRead, FrameDemandFacts, FrameMemberRead, FrameMemberReceiver,
    GenericCallFacts, NominalFrameFacts, decode_nominal_frames, encode_nominal_frames, project_demands,
    restore_demands,
};
use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, IncanType, SemanticSourceTargetKind, generic};

/// Preserve checked frame storage and named member selections without any executable frame.
#[test]
fn nominal_frames_preserve_checked_types_and_members() -> Result<(), String> {
    let frames = [nominal_frame("frame::read@1..21"), nominal_frame("frame::write@22..40")];
    let encoded = encode_nominal_frames(&frames, None)?;
    assert_eq!(decode_nominal_frames(&encoded)?, frames);
    let error = decode_nominal_frames(b"NSNT\x57")
        .err()
        .ok_or("another format was admitted")?;
    assert!(!error.is_empty());
    Ok(())
}

/// A record that names a slot outside its frame is refused with the frame and the family that produced it.
#[test]
fn nominal_frames_refuse_slots_outside_their_frame() -> Result<(), String> {
    type Change = fn(&mut FrameDemandFacts);
    let changes: [(&str, Change); 4] = [
        ("receiver alias", |demands| demands.receiver_aliases.push((1, 3))),
        ("carrier read", |demands| {
            demands.carriers.push(FrameCarrierRead::StoredWalk(3))
        }),
        ("member read", |demands| {
            demands.members[0].receiver = FrameMemberReceiver::Local(3);
        }),
        ("callable parameter", |demands| {
            demands.callable_uses.insert(3, CallableParameterUses::default());
        }),
    ];
    for (family, change) in changes {
        let mut frame = nominal_frame("frame::read@1..21");
        change(&mut frame.demands);
        let encoded = encode_nominal_frames(std::slice::from_ref(&frame), None)?;
        let error = decode_nominal_frames(&encoded)
            .err()
            .ok_or("a slot outside its frame was admitted")?;
        assert!(error.contains(family) && error.contains(&frame.owner), "{error}");
    }
    Ok(())
}

/// Frames and callable parameters keep one order, so a repeated entry can't name two values.
#[test]
fn nominal_frames_refuse_repeated_entries() -> Result<(), String> {
    let repeated = [nominal_frame("frame::read@1..21"), nominal_frame("frame::read@1..21")];
    assert!(decode_nominal_frames(&encode_nominal_frames(&repeated, None)?).is_err());

    let Cell::Tuple(mut fields) = project_demands(
        &repeated[0].demands,
        &incan_semantics_core::encode_checked_declaration_identity,
    ) else {
        return Err("expected frame demand fields".into());
    };
    let Some(Cell::List(uses)) = fields.last_mut() else {
        return Err("expected callable parameter entries".into());
    };
    let first = uses.first().cloned().ok_or("expected one callable parameter")?;
    uses.push(first);
    assert!(restore_demands(Cell::Tuple(fields)).is_err());
    Ok(())
}

/// Build one frame that uses every carrier and receiver alternative.
fn nominal_frame(owner: &str) -> NominalFrameFacts {
    let canonical = CanonicalSymbolId::module_declaration(
        vec!["frame".into()],
        "read",
        SemanticSourceTargetKind::Function,
        HirSourceSpan::new(1, 21),
    );
    let binder = || IncanType::TypeVar("T".to_owned());
    let member = canonical.generated_member("borrow", SemanticSourceTargetKind::Method);
    let read = |receiver| FrameMemberRead {
        target: member.clone(),
        receiver,
    };
    NominalFrameFacts {
        owner: owner.to_owned(),
        canonical: canonical.clone(),
        local_count: 3,
        generic_calls: vec![GenericCallFacts {
            target: Some(canonical.clone()),
            receiver: Some(generic("View".to_owned(), vec![binder()])),
            arguments: vec![binder()],
            rebindable: true,
        }],
        demands: FrameDemandFacts {
            generator: true,
            receiver_aliases: vec![(1, 0)],
            carriers: vec![
                FrameCarrierRead::Call {
                    target: canonical.clone(),
                    arguments: vec![binder()],
                    rebindable: true,
                },
                FrameCarrierRead::Argument(IncanType::SelfType),
                FrameCarrierRead::Iteration(None),
                FrameCarrierRead::Iteration(Some(2)),
                FrameCarrierRead::MatchBinding(1),
                FrameCarrierRead::StoredWalk(0),
            ],
            members: vec![
                read(FrameMemberReceiver::Token(generic("View".to_owned(), vec![binder()]))),
                read(FrameMemberReceiver::Local(2)),
                read(FrameMemberReceiver::Fields {
                    local: 0,
                    path: vec![member.clone()],
                }),
            ],
            callable_uses: [(
                0,
                CallableParameterUses {
                    invokes: vec![(2, vec![1])],
                    forwards: vec![(canonical, 1)],
                    mutable: true,
                },
            )]
            .into(),
        },
    }
}

/// A frame that calls a library function names it by its path: the bytes written before the library moves the
/// function are the bytes written after, and a read restores the function where the library declares it now.
#[test]
fn nominal_frames_name_a_moved_library_function_by_its_path() -> Result<(), String> {
    use super::super::super::package_tables::{PackagePathNames, PackagePathResolver};
    use incan_semantics_core::SymbolOrigin;
    use incan_semantics_core::stable_identity::package_path::PackageDeclarationPath;

    let declared = |start: usize| CanonicalSymbolId {
        namespace: incan_semantics_core::SymbolNamespace::OrdinaryLexical,
        origin: SymbolOrigin::Package {
            library: "remote".into(),
            module_path: vec!["origin".into()],
        },
        declaration_name: "helper".into(),
        kind: SemanticSourceTargetKind::Function,
        scope_discriminant: None,
        declaration_span: HirSourceSpan::new(start, start + 30),
    };
    let path = |identity: &CanonicalSymbolId| {
        PackageDeclarationPath::top_level(identity, None).ok_or(crate::package_paths::PackagePathRefusal::NotPackage)
    };
    let names = PackagePathNames::new(&path, Some("local"));
    let calling = |start: usize| {
        let mut frame = nominal_frame("frame::read@1..21");
        frame.generic_calls[0].target = Some(declared(start));
        frame
    };
    let before = encode_nominal_frames(&[calling(10)], Some(&names))?;
    let after = encode_nominal_frames(&[calling(400)], Some(&names))?;
    assert_eq!(before, after);
    let resolver = PackagePathResolver::new(move |_| Ok(declared(400)));
    let (read, _) = resolver
        .read(|| decode_nominal_frames(&after))
        .map_err(|error| error.to_string())?;
    assert_eq!(read?, [calling(400)]);
    Ok(())
}
