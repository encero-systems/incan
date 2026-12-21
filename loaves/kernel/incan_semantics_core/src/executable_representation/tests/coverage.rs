//! Version refusal, public membership, dependency coverage and fragment index tests.

use std::sync::Arc;

use super::super::crumb_projection::{self, Kind};
use super::{
    BTreeSet, Body, CallableParam, CallableParamDefault, CanonicalSymbolId, CompilerNodeId, CoverageReason,
    DeclarationCoverage, EXECUTABLE_REPRESENTATION_VERSION, ExecutableDeclaration, ExecutableRepresentationError,
    HirSourceSpan, IncanPrimitiveType, IncanType, SemanticSourceTargetKind, Statement, StatementKind, SurfaceReader,
    SymbolOrigin, body, call, decode_module, identity, module, publication, publish, require_supported_version,
};
use crate::test_rows::{SourceMutRow, run_source_mut_rows};

/// Methods and getters retain their checked receiver identities and erase ordinary local identities.
#[test]
fn published_member_bodies_keep_checked_receiver_identities() -> Result<(), Box<dyn std::error::Error>> {
    use super::{ScopeId, SymbolNamespace};
    use crate::ScopeDiscriminant;
    use crate::body_ir::{LocalDecl, LocalId, LocalOrigin};

    let source_origin = SymbolOrigin::Module(vec!["lib".into()]);
    let package_origin = SymbolOrigin::Package {
        library: "probe".into(),
        module_path: vec!["lib".into()],
    };
    for (kind, mutable) in [
        (SemanticSourceTargetKind::Method, true),
        (SemanticSourceTargetKind::Property, false),
    ] {
        let mut source = body("member", 1);
        let member = source.canonical.as_mut().ok_or("missing fixture member identity")?;
        member.kind = kind;
        member.namespace = SymbolNamespace::Member;
        let eligible = BTreeSet::from([member.clone()]);
        let receiver = CanonicalSymbolId {
            namespace: SymbolNamespace::OrdinaryLexical,
            origin: source_origin.clone(),
            declaration_name: "self".into(),
            kind: SemanticSourceTargetKind::Receiver,
            scope_discriminant: Some(ScopeDiscriminant(1)),
            declaration_span: source.span,
        };
        let local = CanonicalSymbolId {
            declaration_name: "item".into(),
            kind: SemanticSourceTargetKind::Local,
            ..receiver.clone()
        };
        source.locals = vec![
            LocalDecl {
                id: LocalId(0),
                name: Some("self".into()),
                identity: Some(Box::new(receiver.clone())),
                ty: IncanType::Primitive(IncanPrimitiveType::Int),
                inferred_loan: false,
                origin: LocalOrigin::Receiver { mutable },
                scope: ScopeId(0),
                span: source.span,
            },
            LocalDecl {
                id: LocalId(1),
                name: Some("item".into()),
                identity: Some(Box::new(local)),
                ty: IncanType::Primitive(IncanPrimitiveType::Int),
                inferred_loan: false,
                origin: LocalOrigin::UserBinding,
                scope: ScopeId(0),
                span: source.span,
            },
        ];
        let projected = publication::project_body(&source, &module(Vec::new()), "probe", &eligible)
            .map_err(|reason| reason.to_string())?;
        let [receiver_local, ordinary_local] = projected.body.locals.as_slice() else {
            return Err("publication changed the body local slots".into());
        };
        let expected = CanonicalSymbolId {
            origin: package_origin.clone(),
            ..receiver
        };
        assert_eq!(receiver_local.identity.as_deref(), Some(&expected));
        assert!(ordinary_local.identity.is_none());
        assert!(projected.requirements.is_empty());
    }
    Ok(())
}

/// A published binding can move in its source file without changing the native names consumers call.
#[test]
fn linked_static_paths_follow_the_declaration_name() -> Result<(), Box<dyn std::error::Error>> {
    use crate::body_ir::{Constant, LinkedStaticAccessors, StaticDeclaration, StaticInitializer};

    let mut canonical = identity("counter", 2);
    canonical.kind = SemanticSourceTargetKind::Static;
    let mut declaration = StaticDeclaration {
        canonical,
        ty: IncanType::Primitive(IncanPrimitiveType::Int),
        initial: StaticInitializer::Literal(Constant::Int(100)),
    };
    let old = crumb_projection::write(Kind::Declaration, &ExecutableDeclaration::Static(declaration.clone()))?;
    let accessors = LinkedStaticAccessors::for_declaration(&declaration).ok_or("missing static binding")?;
    assert!(accessors.guarded.is_none());
    assert!(accessors.initialize_module.is_none());
    assert!(accessors.store.is_some());

    declaration.canonical.declaration_span = HirSourceSpan::new(350, 355);
    assert_eq!(
        LinkedStaticAccessors::for_declaration(&declaration),
        Some(accessors.clone())
    );
    declaration.initial = StaticInitializer::Linked(Box::new(accessors));
    let linked = ExecutableDeclaration::Static(declaration);
    let encoded = crumb_projection::write(Kind::Declaration, &linked)?;
    let decoded: ExecutableDeclaration = crumb_projection::read(Kind::Declaration, &encoded)?;
    assert_eq!(decoded, linked);
    assert!(decoded.identity().is_some());

    let mut invalid = decoded;
    if let ExecutableDeclaration::Static(StaticDeclaration {
        initial: StaticInitializer::Linked(paths),
        ..
    }) = &mut invalid
    {
        paths.load.clear();
    }
    assert!(invalid.identity().is_none());

    let seed: ExecutableDeclaration = crumb_projection::read(Kind::Declaration, &old)?;
    assert!(matches!(
        seed,
        ExecutableDeclaration::Static(StaticDeclaration {
            initial: StaticInitializer::Literal(Constant::Int(100)),
            ..
        })
    ));
    assert_eq!(crumb_projection::write(Kind::Declaration, &seed)?, old);

    let signature = |params| IncanType::Function {
        params,
        return_type: Box::new(IncanType::Primitive(IncanPrimitiveType::Int)),
    };
    let mut replacement = StaticDeclaration {
        canonical: identity("decorate", 1),
        ty: signature(Vec::new()),
        initial: StaticInitializer::Computed(Box::new(body("decorate", 1))),
    };
    let first = LinkedStaticAccessors::for_declaration(&replacement).ok_or("missing replacement binding")?;
    replacement.canonical = identity("decorate", 2);
    assert_eq!(
        LinkedStaticAccessors::for_declaration(&replacement).as_ref(),
        Some(&first)
    );
    replacement.ty = signature(vec![crate::IncanCallableParam {
        name: Some("value".into()),
        ty: IncanType::Primitive(IncanPrimitiveType::Int),
        kind: crate::IncanCallableParamKind::Normal,
        has_default: false,
        is_partial_preset: false,
        is_mut: false,
        native_owned: false,
        input_access: crate::IncanInputAccess::Inferred,
    }]);
    let second = LinkedStaticAccessors::for_declaration(&replacement).ok_or("missing overload binding")?;
    assert_ne!(first.load, second.load);
    assert_eq!(first.initialize_module, second.initialize_module);
    Ok(())
}

/// A native surface selects storage reached by a published generic and keeps it private to the closure.
#[test]
fn only_reached_statics_expose_native_accessors() -> Result<(), Box<dyn std::error::Error>> {
    use crate::body_ir::{
        Constant, GlobalPlace, GlobalWritePolicy, Operand, OwnershipFact, Place, StaticDeclaration, StaticInitializer,
    };

    let mut counter = identity("counter", 2);
    counter.kind = SemanticSourceTargetKind::Static;
    let mut unused = identity("unused", 3);
    unused.kind = SemanticSourceTargetKind::Static;
    let carrier = IncanType::Primitive(IncanPrimitiveType::Int);
    let read = Operand::place(
        Place::from_global(GlobalPlace {
            identity: counter.clone(),
            ty: carrier.clone(),
            write_policy: GlobalWritePolicy::Rebindable,
        }),
        OwnershipFact::Copy,
        false,
    );
    let entry = identity("read", 1);
    let mut reader = body("read", 1);
    reader.return_type = carrier.clone();
    Arc::make_mut(&mut reader.block).stmts.push(Statement {
        span: reader.span,
        kind: StatementKind::Return { value: Some(read) },
    });
    let mut source = module(vec![reader]);
    let owner = crate::canonical_module_identity(&counter).ok_or("static has no module identity")?;
    source.module_id = CompilerNodeId::module(&owner);
    source
        .static_declarations
        .extend(
            [counter.clone(), unused.clone()]
                .into_iter()
                .map(|canonical| StaticDeclaration {
                    canonical,
                    ty: carrier.clone(),
                    initial: StaticInitializer::Literal(Constant::Int(100)),
                }),
        );
    let public = BTreeSet::from([entry.clone()]);
    let legacy = publish(&source, &public)?;
    let prepared = super::super::prepare_surface(
        std::slice::from_ref(&source),
        "probe",
        "1.2.3",
        &public,
        &BTreeSet::new(),
        true,
        None,
    )?;
    let old_reader = SurfaceReader::open(&legacy)?;
    let new_reader = SurfaceReader::open(&prepared.bytes)?;
    let ExecutableDeclaration::CheckedCallable(_, range) = new_reader.fragment(&entry)? else {
        return Err("caller-instantiated body has no checked range".into());
    };
    let start = usize::try_from(range.offset)?;
    let end = start + usize::try_from(range.length)?;
    let selected = prepared
        .checked_bodies
        .get(start..end)
        .ok_or("body range outside the artifact")?;
    assert_eq!(
        crumb_projection::write(Kind::Declaration, &old_reader.fragment(&entry)?)?,
        crumb_projection::write(Kind::Declaration, &range.decode(&entry, selected)?.declaration)?
    );
    let mut damaged = selected.to_vec();
    damaged[0] ^= 1;
    assert!(range.decode(&entry, &damaged).is_err());
    let links = prepared
        .linked_statics
        .get(&counter)
        .ok_or("required static has no selected native binding")?;
    assert_eq!(prepared.linked_statics.len(), 1);
    assert!(!new_reader.index().declarations.contains_key(&counter));
    assert!(!new_reader.index().implementation.contains_key(&unused));
    let DeclarationCoverage::Covered { offset, length, .. } = new_reader.index().execution_coverage(&counter)? else {
        return Err("required private static is not covered".into());
    };
    let start = usize::try_from(*offset)?;
    let len = usize::try_from(*length)?;
    let bytes = new_reader
        .payload
        .get(start..start + len)
        .ok_or("static fragment is outside the payload")?;
    let ExecutableDeclaration::Static(storage) = new_reader.index().decode_declaration(&counter, bytes)? else {
        return Err("the fragment does not contain a static".into());
    };
    assert_eq!(storage.initial, StaticInitializer::Linked(Box::new(links.clone())));
    Ok(())
}

/// An implementation catalog includes private and ordinary compiled callables, sharing equal values within each frame.
#[test]
fn publishes_every_owned_body() -> Result<(), Box<dyn std::error::Error>> {
    use super::super::{CheckedBodySpool, write_checked_body_spool};
    use sha2::{Digest, Sha256};

    let mut compiled = body("compiled", 1);
    compiled.type_parameters.clear();
    let private = body("private", 2);
    let module = module(vec![compiled, private]);
    let public = std::collections::BTreeSet::from([identity("compiled", 1)]);
    let prepared = super::super::prepare_surface(
        std::slice::from_ref(&module),
        "probe",
        "1.2.3",
        &public,
        &std::collections::BTreeSet::new(),
        true,
        None,
    )?;
    let contents = &prepared.checked_bodies;
    let catalog_end = contents.len();
    let catalog_footer: [u8; 8] = contents[catalog_end - 8..catalog_end].try_into()?;
    let catalog_start = catalog_end - 8 - usize::try_from(u64::from_le_bytes(catalog_footer))?;
    let catalog: std::collections::BTreeMap<CanonicalSymbolId, (super::super::PublishedBodyRange, bool)> =
        crumb_projection::read(Kind::BodyCatalog, &contents[catalog_start..catalog_end - 8])?;
    assert_eq!(catalog.len(), module.bodies.len());
    for expected in &module.bodies {
        let identity = expected.canonical.as_ref().ok_or("test body has no checked identity")?;
        let (range, projected) = catalog.get(identity).ok_or("checked body missing")?;
        assert!(!projected);
        let start = usize::try_from(range.offset)?;
        let end = start + usize::try_from(range.length)?;
        assert_eq!(expected.name, identity.declaration_name);
        assert_eq!(expected.span, identity.declaration_span);
        crumb_projection::assert_distinct_body_slots(&contents[start..end], &expected.name)?;
        assert_eq!(range.digest, <[u8; 32]>::from(Sha256::digest(&contents[start..end])));
        let actual: Body = crumb_projection::read(Kind::CheckedBody, &contents[start..end])?;
        assert_eq!(&actual, expected);
    }
    let mut same = Vec::new();
    assert!(write_checked_body_spool(&mut same, module.bodies.iter().rev())?.is_some());
    assert_eq!(
        &same, contents,
        "spool and checked implementation archives must encode the same rows"
    );

    let installed = &module.bodies[0];
    let selected = &module.bodies[1];
    let mut spool = Vec::new();
    let issued = write_checked_body_spool(&mut spool, [selected])?.ok_or("missing checked body spool lease")?;
    assert_eq!(*issued.digest(), <[u8; 32]>::from(Sha256::digest(&spool)));
    let index = CheckedBodySpool::open(std::io::Cursor::new(&spool), issued.clone())?;
    let lease = index.select(selected)?.ok_or("missing selected checked body lease")?;
    assert!(index.select(installed)?.is_none());
    let identity = selected.canonical.as_ref().ok_or("test body has no checked identity")?;
    let (range, _) = catalog.get(identity).ok_or("checked body missing")?;
    assert_eq!(lease.digest(), &range.digest);
    assert_eq!(&lease.read()?, selected);
    let mut mismatched = selected.clone();
    mismatched.direct_call_id = installed.direct_call_id.clone();
    assert!(index.select(&mismatched).is_err());
    drop(index);
    spool[0] ^= 0x80;
    assert!(CheckedBodySpool::open(std::io::Cursor::new(&spool), issued).is_err());
    // Bodies released to a spool are published under the digests it verified, giving the same archive and catalog.
    let mut released = Vec::new();
    let lease = write_checked_body_spool(&mut released, &module.bodies)?.ok_or("missing released body lease")?;
    let released = CheckedBodySpool::open(std::io::Cursor::new(released), lease)?;
    let from_spool = super::super::prepare_surface_fragments(
        std::slice::from_ref(&module),
        "probe",
        &public,
        &std::collections::BTreeSet::new(),
        true,
    )?
    .encode(
        "probe",
        "1.2.3",
        &public,
        None,
        &std::collections::BTreeMap::new(),
        Some(super::super::CompiledSurfaceBodies {
            modules: std::slice::from_ref(&module),
            archived: &|body| released.select(body)?.map(|frame| frame.encoded()).transpose(),
        }),
    )?;
    assert_eq!(&from_spool.checked_bodies, contents);
    let mut empty = Vec::new();
    assert!(write_checked_body_spool(&mut empty, [])?.is_none());
    assert!(empty.is_empty());
    Ok(())
}

/// A visible callable, its original and either initializer have independently leased rows under one owner.
#[test]
fn checked_spool_separates_decorator_roles() -> Result<(), Box<dyn std::error::Error>> {
    use super::super::{CheckedBodyRole, CheckedBodySpool, write_checked_body_roles};

    let wrapper = body("wrapped", 1);
    let mut original = wrapper.clone();
    original.return_type = IncanType::Primitive(IncanPrimitiveType::Bool);
    let mut initializer = wrapper.clone();
    initializer.return_type = IncanType::Primitive(IncanPrimitiveType::Str);
    let frames = [
        (&wrapper, CheckedBodyRole::Callable),
        (&original, CheckedBodyRole::OriginalCallable),
        (&initializer, CheckedBodyRole::StaticInitializer),
    ];
    let mut bytes = Vec::new();
    let lease = write_checked_body_roles(&mut bytes, frames)?.ok_or("missing checked role lease")?;
    let mut reverse = Vec::new();
    let reverse_lease = write_checked_body_roles(&mut reverse, frames.into_iter().rev())?;
    assert_eq!(reverse, bytes);
    assert_eq!(reverse_lease.as_ref(), Some(&lease));
    let spool = CheckedBodySpool::open(std::io::Cursor::new(bytes), lease)?;
    let mut digests = BTreeSet::new();
    for (expected, role) in frames.into_iter().rev() {
        let declared = expected.declaration_view();
        let row = spool
            .select_role(&declared, role)?
            .ok_or("missing selected checked role")?;
        assert!(digests.insert(*row.digest()));
        assert_eq!(&row.read()?, expected);
    }
    assert!(
        spool
            .select_role(&initializer, CheckedBodyRole::DecoratorInitializer)?
            .is_none()
    );

    let mut duplicate = Vec::new();
    assert!(write_checked_body_roles(&mut duplicate, [frames[0], frames[0]]).is_err());
    assert!(duplicate.is_empty());
    Ok(())
}

/// Prior omitted-field layouts and future versions refuse before either reader attempts positional decoding.
#[test]
fn version_refusal_precedes_incompatible_header_or_module_decode() -> Result<(), Box<dyn std::error::Error>> {
    for version in [
        37,
        38,
        51,
        super::OLDEST_SUPPORTED_VERSION - 1,
        EXECUTABLE_REPRESENTATION_VERSION + 1,
    ] {
        let bytes = [u8::try_from(version)?];
        assert!(matches!(
            SurfaceReader::open(&bytes),
            Err(ExecutableRepresentationError::UnsupportedVersion { found, supported })
                if found == version && supported == EXECUTABLE_REPRESENTATION_VERSION
        ));
        assert!(matches!(
            decode_module(&bytes),
            Err(ExecutableRepresentationError::UnsupportedVersion { found, supported })
                if found == version && supported == EXECUTABLE_REPRESENTATION_VERSION
        ));
    }
    assert!(matches!(
        SurfaceReader::open(&[255; 12]),
        Err(ExecutableRepresentationError::Malformed { .. })
    ));
    Ok(())
}

/// A missing source field identity must not be mistaken for a compiler-proven structural projection.
#[test]
fn unresolved_named_fields_are_uncovered_and_synthesized_projections_remain_covered()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::body_ir::{LocalId, Operand, OwnershipFact, Place, PlaceElem};
    let mut unresolved = body("unresolved", 1);
    let mut place = Place::from_local(LocalId(0));
    place.projection.push(PlaceElem::field("private_secret", None));
    Arc::make_mut(&mut unresolved.block).stmts.push(Statement {
        span: unresolved.span,
        kind: StatementKind::Return {
            value: Some(Operand::place(place.clone(), OwnershipFact::Copy, false)),
        },
    });
    let mut structural = body("structural", 2);
    place.projection = vec![PlaceElem::structural_field("0")];
    Arc::make_mut(&mut structural.block).stmts.push(Statement {
        span: structural.span,
        kind: StatementKind::Return {
            value: Some(Operand::place(place, OwnershipFact::Copy, false)),
        },
    });
    let bytes = publish(
        &module(vec![unresolved, structural]),
        &BTreeSet::from([identity("unresolved", 1), identity("structural", 2)]),
    )?;
    let reader = SurfaceReader::open(&bytes)?;
    assert!(matches!(
        reader.index().coverage(&identity("unresolved", 1))?,
        DeclarationCoverage::Uncovered(CoverageReason::UnresolvedReference)
    ));
    assert!(reader.covers(&identity("structural", 2)));
    assert!(
        !bytes
            .windows(b"private_secret".len())
            .any(|part| part == b"private_secret")
    );
    Ok(())
}

#[test]
fn public_membership_and_explicit_empty_body_coverage() -> Result<(), Box<dyn std::error::Error>> {
    let module = module(vec![body("public", 1), body("private_secret", 2)]);
    let public = BTreeSet::from([identity("public", 1), identity("unlowered", 3)]);
    let bytes = publish(&module, &public)?;
    let reader = SurfaceReader::open(&bytes)?;
    assert!(reader.covers(&identity("public", 1)));
    assert!(matches!(
        reader.index().coverage(&identity("unlowered", 3))?,
        DeclarationCoverage::Uncovered(CoverageReason::NoExecutableDeclaration)
    ));
    assert!(
        !bytes
            .windows(b"private_secret".len())
            .any(|part| part == b"private_secret")
    );
    assert_eq!(
        reader.declaration(&identity("public", 1))?.direct_call_id.path(),
        "pub::probe::lib#decl.100..199"
    );
    Ok(())
}

/// A compiled frame retires implementation statements but preserves the checked identity needed to link it.
#[test]
fn linked_callable_moves_its_frame_without_copying_implementation() -> Result<(), Box<dyn std::error::Error>> {
    use crate::body_ir::LoafCallable;

    let mut function = Box::new(body("compiled", 1));
    function.type_parameters.clear();
    Arc::make_mut(&mut function.block)
        .stmts
        .push(call(identity("callee", 2)));
    let original = std::ptr::from_ref(function.as_ref());
    assert_eq!(
        LoafCallable::compiled_identity(&function),
        Some(&identity("compiled", 1))
    );
    let callable = LoafCallable::from_owned_frame(function).ok_or("compiled callable contract missing")?;
    let frame = callable
        .declaration_frame()
        .ok_or("compiled declaration frame missing")?;
    assert_eq!(std::ptr::from_ref(frame), original);
    assert_eq!(frame.block.stmts.capacity(), 0);
    assert_eq!(frame.canonical.as_ref(), Some(&callable.canonical));

    let mut static_member = body("new", 2);
    static_member.type_parameters.clear();
    let member = static_member.canonical.as_mut().ok_or("missing method identity")?;
    member.kind = SemanticSourceTargetKind::Method;
    member.namespace = crate::SymbolNamespace::Member;
    let eligible = BTreeSet::from([member.clone()]);
    let owner = CanonicalSymbolId {
        kind: SemanticSourceTargetKind::Class,
        declaration_span: HirSourceSpan::new(199, 300),
        ..identity("Hasher", 1)
    };
    static_member.named_type_identities = crate::body_ir::IdentityScope::share(std::collections::BTreeMap::from([(
        owner.declaration_name.clone(),
        owner,
    )]));
    let native = static_member
        .stable_callable_identity(None)
        .ok_or("missing native member")?;
    let path = crate::body_ir::loaf_symbol_path(&native).ok_or("missing native path")?;
    let (declaration, requirements) =
        publication::project_compiled_frame(&static_member, &module(Vec::new()), "probe", &eligible)
            .map_err(|reason| reason.to_string())?;
    let ExecutableDeclaration::CompiledCallableFrame { frame, callables, .. } = declaration else {
        return Err("expected compiled member frame".into());
    };
    assert!(frame.named_type_identities.is_empty());
    let symbol = crate::encode_emitted_symbol(&native);
    let declaration = ExecutableDeclaration::CompiledCallableFrame {
        frame,
        callables,
        native_symbol: Some(symbol),
    };
    let encoded = crumb_projection::write(Kind::Declaration, &declaration)?;
    let restored: ExecutableDeclaration = crumb_projection::read(Kind::Declaration, &encoded)?;
    let restored_identity = restored
        .identity()
        .ok_or("compiled symbol failed declaration admission")?
        .clone();
    let ExecutableDeclaration::CompiledCallableFrame {
        frame,
        native_symbol: Some(symbol),
        ..
    } = restored
    else {
        return Err("compiled member lost its published symbol".into());
    };
    let callable =
        LoafCallable::from_published_frame(frame, &symbol).ok_or("projected static member lost its export")?;
    assert_eq!(restored_identity, callable.canonical);
    assert_eq!(callable.item, path);
    assert!(requirements.is_empty());
    Ok(())
}

/// Native implementations stay outside compiled frames; governed calls require a retained checked native selection.
#[test]
fn compiled_contract_excludes_native_implementation() -> Result<(), Box<dyn std::error::Error>> {
    let mut native = identity("serialize", 9);
    native.origin = SymbolOrigin::RustCrate(vec!["serde_json".into()]);
    let mut compiled = body("compiled", 1);
    compiled.type_parameters.clear();
    Arc::make_mut(&mut compiled.block).stmts.push(call(native.clone()));
    let mut governed = body("governed", 2);
    Arc::make_mut(&mut governed.block).stmts.push(call(native));
    let bytes = publish(
        &module(vec![compiled, governed]),
        &BTreeSet::from([identity("compiled", 1), identity("governed", 2)]),
    )?;
    let reader = SurfaceReader::open(&bytes)?;
    let ExecutableDeclaration::CompiledCallableFrame { frame, .. } = reader.fragment(&identity("compiled", 1))? else {
        return Err("compiled callable contract missing".into());
    };
    assert!(frame.block.stmts.is_empty());
    assert!(frame.locals.is_empty());
    assert!(reader.declaration(&identity("compiled", 1)).is_err());
    assert!(matches!(
        reader.index().coverage(&identity("governed", 2))?,
        DeclarationCoverage::Uncovered(CoverageReason::UnresolvedReference)
    ));
    Ok(())
}

#[test]
fn three_selected_fragments_ignore_unrelated_corrupt_payloads() -> Result<(), Box<dyn std::error::Error>> {
    let bodies = (0..400)
        .map(|index| body(&format!("f{index:03}"), index))
        .collect::<Vec<_>>();
    let public = bodies.iter().filter_map(|body| body.canonical.clone()).collect();
    let mut bytes = publish(&module(bodies), &public)?;
    let last = bytes.len().checked_sub(1).ok_or("surface cannot be empty")?;
    bytes[last] ^= 255;
    let reader = SurfaceReader::open(&bytes)?;
    assert_eq!(reader.covered_identities().count(), 400);
    for index in [1, 2, 3] {
        assert_eq!(
            reader.declaration(&identity(&format!("f{index:03}"), index))?.name,
            format!("f{index:03}")
        );
    }
    assert!(reader.declaration(&identity("f399", 399)).is_err());
    Ok(())
}

/// Public indexes and generic decorator frames refuse overlapping addresses and substituted callable identities.
#[test]
fn index_refuses_overlaps_and_payload_identity_substitution() -> Result<(), Box<dyn std::error::Error>> {
    let public = BTreeSet::from([identity("alpha", 1), identity("beta", 2)]);
    let bytes = publish(&module(vec![body("alpha", 1), body("beta", 2)]), &public)?;
    let reader = SurfaceReader::open(&bytes)?;
    let mut index = reader.index().clone();
    let Some(DeclarationCoverage::Covered { offset, .. }) = index.declarations.get_mut(&identity("beta", 2)) else {
        return Err("covered beta missing".into());
    };
    *offset = 0;
    assert!(index.validate(u64::try_from(reader.payload.len())?).is_err());
    let swapped = ExecutableDeclaration::Body(Box::new(reader.declaration(&identity("beta", 2))?));
    let wrong = crumb_projection::write(
        Kind::Declaration,
        &(
            swapped,
            None::<super::super::PublishedSource>,
            None::<(String, String)>,
            Vec::<super::super::TraitFieldBindings>::new(),
        ),
    )?;
    assert!(
        reader
            .index()
            .decode_declaration(&identity("alpha", 1), &wrong)
            .is_err()
    );

    let wrapper = body("cached", 3);
    let mut initializer = wrapper.clone();
    initializer.return_type = IncanType::Function {
        params: Vec::new(),
        return_type: Box::new(wrapper.return_type.clone()),
    };
    let mut generic = module(vec![wrapper.clone()]);
    generic.decorated_bindings.push(crate::body_ir::DecoratedBinding {
        original_body: wrapper,
        initializer: Some(Box::new(initializer)),
        initialization: crate::body_ir::DecoratedInitialization::PerInstantiation,
    });
    let generic_public = BTreeSet::from([identity("cached", 3)]);
    let generic_bytes = publish(&generic, &generic_public)?;
    let generic_reader = SurfaceReader::open(&generic_bytes)?;
    let fragment = generic_reader.fragment(&identity("cached", 3))?;
    assert_eq!(fragment.identity(), Some(&identity("cached", 3)));
    let mut substituted = fragment.clone();
    let ExecutableDeclaration::GenericDecoratedBody { body, .. } = &mut substituted else {
        return Err("generic decorator fragment missing".into());
    };
    body.direct_call_id = CompilerNodeId::declaration_span("foreign", 300, 399);
    assert!(substituted.identity().is_none());
    let mut asynchronous = fragment;
    let ExecutableDeclaration::GenericDecoratedBody { body, .. } = &mut asynchronous else {
        return Err("generic decorator fragment missing".into());
    };
    body.is_async = true;
    assert!(asynchronous.identity().is_none());
    Ok(())
}

#[test]
fn coverage_body_cases() {
    run_source_mut_rows(COVERAGE_BODY_CASES, |name| body(name, 1));
}

const COVERAGE_BODY_CASES: &[SourceMutRow<Body>] = &[
    // Publication rebases the profile's proven owner together with the body, without repairing a wrong owner.
    SourceMutRow {
        name: "input_profile_publication_retains_canonical_owner",
        source: "input",
        check: |_source, mut source| {
            source.type_parameters.clear();
            source.canonical = Some(CanonicalSymbolId::module_declaration(
                vec!["lib".into()],
                "input",
                SemanticSourceTargetKind::Function,
                source.span,
            ));
            let owner = source.canonical.clone().ok_or("missing source owner")?;
            source.checked_input_profile = Some(crate::body_ir::CheckedInputProfile {
                result_requirements: Vec::new(),
                version: 1,
                owner: owner.clone(),
                parameters: Vec::new(),
                owned_initializers: Vec::new(),
            });
            source
                .explicit_input_bindings
                .push(crate::body_ir::ExplicitInputBinding {
                    declaration: source.span,
                    identity: Some(identity("view", 3)),
                    access: crate::IncanInputAccess::Shared,
                });
            let context = module(vec![source.clone()]);
            let eligible = BTreeSet::from([identity("input", 1)]);
            let projected = publication::project_body(&source, &context, "probe", &eligible)
                .map_err(|error| format!("{error:?}"))?;
            // The obligation is published; the session-local binding identity is not.
            assert!(matches!(
                projected.body.explicit_input_bindings.as_slice(),
                [crate::body_ir::ExplicitInputBinding { identity: None, .. }]
            ));
            assert_eq!(
                projected
                    .body
                    .checked_input_profile
                    .as_ref()
                    .map(|profile| &profile.owner),
                projected.body.canonical.as_ref()
            );
            let (frame, _) = publication::project_compiled_frame(&source, &context, "probe", &eligible)
                .map_err(|error| format!("{error:?}"))?;
            let ExecutableDeclaration::CompiledCallableFrame { frame, .. } = frame else {
                return Err("expected compiled frame".into());
            };
            assert_eq!(
                frame.checked_input_profile.as_ref().map(|profile| &profile.owner),
                frame.canonical.as_ref()
            );
            assert!(matches!(
                frame.explicit_input_bindings.as_slice(),
                [crate::body_ir::ExplicitInputBinding { identity: None, .. }]
            ));
            source.checked_input_profile.as_mut().ok_or("missing profile")?.owner = identity("other", 2);
            assert!(publication::project_body(&source, &context, "probe", &eligible).is_err());
            assert!(publication::project_compiled_frame(&source, &context, "probe", &eligible).is_err());
            for obsolete in [36_u32, 37, 38, 39, 40, 41, 42, 43, 44] {
                assert!(require_supported_version(&[u8::try_from(obsolete)?]).is_err());
            }
            Ok(())
        },
    },
    // Generic straight-line publication keeps symbolic result requirements; conditional ownership remains refused.
    SourceMutRow {
        name: "generic_input_requirements_survive_publication",
        source: "input",
        check: |_source, mut source| {
            source.type_parameters = vec!["E".into()];
            source.canonical = Some(CanonicalSymbolId::module_declaration(
                vec!["lib".into()],
                "input",
                SemanticSourceTargetKind::Function,
                source.span,
            ));
            let owner = source.canonical.clone().ok_or("missing source owner")?;
            let required = crate::IncanType::Generic {
                base: "Result".into(),
                args: vec![
                    crate::IncanType::Primitive(crate::IncanPrimitiveType::Unit),
                    crate::IncanType::TypeVar("E".into()),
                ],
            };
            source.checked_input_profile = Some(crate::body_ir::CheckedInputProfile {
                result_requirements: vec![(source.span, required.clone())],
                version: 3,
                owner,
                parameters: Vec::new(),
                owned_initializers: Vec::new(),
            });
            let context = module(vec![source.clone()]);
            let eligible = BTreeSet::from([identity("input", 1)]);
            let projected = publication::project_body(&source, &context, "probe", &eligible)
                .map_err(|error| format!("{error:?}"))?;
            let profile = projected
                .body
                .checked_input_profile
                .as_ref()
                .ok_or("missing published requirements")?;
            assert_eq!(profile.version, 3);
            assert_eq!(profile.result_requirements, vec![(source.span, required)]);
            source.checked_input_profile.as_mut().ok_or("missing profile")?.version = 4;
            assert!(publication::project_body(&source, &context, "probe", &eligible).is_err());
            Ok(())
        },
    },
    // Missing and unsupported callees propagate uncovered status through dependent executable declarations.
    SourceMutRow {
        name: "missing_and_unsupported_dependencies_are_uncovered_transitively",
        source: "caller",
        check: |_source, mut caller| {
            Arc::make_mut(&mut caller.block)
                .stmts
                .push(call(identity("private_secret", 2)));
            let mut dependent = body("dependent", 3);
            Arc::make_mut(&mut dependent.block)
                .stmts
                .push(call(identity("caller", 1)));
            let mut unsupported = body("unsupported", 4);
            Arc::make_mut(&mut unsupported.block).stmts.push(Statement {
                span: unsupported.span,
                kind: StatementKind::Unsupported {
                    description: "never serialized".into(),
                },
            });
            let module = module(vec![caller, dependent, unsupported]);
            let public = BTreeSet::from([
                identity("caller", 1),
                identity("dependent", 3),
                identity("unsupported", 4),
            ]);
            let bytes = publish(&module, &public)?;
            let reader = SurfaceReader::open(&bytes)?;
            assert_eq!(reader.covered_identities().count(), 0);
            // The reason has to be asserted, not just the absence of coverage. `UnsupportedConstruct` is the one
            // reason whose whole purpose is to reach a consumer distinctly, and without this a mutant mapping it to
            // `UnresolvedReference` or `PrivateDependency` passes the test named after it.
            assert!(matches!(
                reader.index().coverage(&identity("unsupported", 4))?,
                DeclarationCoverage::Uncovered(CoverageReason::UnsupportedConstruct)
            ));
            assert!(matches!(
                reader.index().coverage(&identity("caller", 1))?,
                DeclarationCoverage::Uncovered(CoverageReason::PrivateDependency)
            ));
            assert!(matches!(
                reader.index().coverage(&identity("dependent", 3))?,
                DeclarationCoverage::Uncovered(CoverageReason::RequiredDeclarationUnavailable)
            ));
            assert!(
                !bytes
                    .windows(b"private_secret".len())
                    .any(|part| part == b"private_secret")
            );
            // A compiled export's checked signature survives an unavailable implementation without becoming a body.
            let mut compiled = module;
            compiled.bodies[2].type_parameters.clear();
            compiled.bodies[2].callable_representation = Some(crate::body_ir::CallableRepresentation {
                callable_result_dependency: Default::default(),
                function_pointer_locals: Vec::new(),
                closure_holding_locals: Vec::new(),
                closure_holding_parameters: Vec::new(),
                closure_holding_return: false,
            });
            let bytes = publish(&compiled, &public)?;
            let reader = SurfaceReader::open(&bytes)?;
            assert!(matches!(
                reader.fragment(&identity("unsupported", 4))?,
                ExecutableDeclaration::CompiledCallableFrame { frame, .. } if frame.block.stmts.is_empty()
            ));
            assert!(reader.declaration(&identity("unsupported", 4)).is_err());
            Ok(())
        },
    },
    SourceMutRow {
        name: "recursive_public_closure_is_order_independent",
        source: "alpha",
        check: |_source, mut alpha| {
            let mut beta = body("beta", 2);
            Arc::make_mut(&mut alpha.block).stmts.push(call(identity("beta", 2)));
            Arc::make_mut(&mut beta.block).stmts.push(call(identity("alpha", 1)));
            let public = BTreeSet::from([identity("alpha", 1), identity("beta", 2)]);
            let forward = publish(&module(vec![alpha.clone(), beta.clone()]), &public)?;
            let reverse = publish(&module(vec![beta, alpha]), &public)?;
            assert_eq!(forward, reverse);
            assert_eq!(SurfaceReader::open(&forward)?.covered_identities().count(), 2);
            Ok(())
        },
    },
    // Internal recursive fragments retain deterministic ranges without becoming selectable public roots.
    SourceMutRow {
        name: "recursive_private_closure_keeps_disjoint_ranges_and_public_roots",
        source: "alpha",
        check: |_source, mut alpha| {
            let mut beta = body("beta", 2);
            Arc::make_mut(&mut alpha.block).stmts.push(call(identity("beta", 2)));
            Arc::make_mut(&mut beta.block).stmts.push(call(identity("alpha", 1)));
            let public = BTreeSet::from([identity("alpha", 1)]);
            let forward = publish(&module(vec![alpha.clone(), beta.clone()]), &public)?;
            let reverse = publish(&module(vec![beta, alpha]), &public)?;
            assert_eq!(forward, reverse);
            let reader = SurfaceReader::open(&forward)?;
            let payload_length = u64::try_from(reader.payload.len())?;
            assert_eq!(reader.covered_identities().count(), 1);
            assert!(reader.index().implementation.contains_key(&identity("beta", 2)));
            assert!(reader.fragment(&identity("beta", 2)).is_err());
            let mut overlap = reader.index().clone();
            let coverage = overlap.coverage(&identity("alpha", 1))?.clone();
            overlap.implementation.insert(identity("alpha", 1), coverage);
            assert!(matches!(
                overlap.validate(payload_length),
                Err(ExecutableRepresentationError::Malformed { .. })
            ));
            let mut ranges = reader.index().clone();
            let Some(DeclarationCoverage::Covered { offset, .. }) = ranges.implementation.get_mut(&identity("beta", 2))
            else {
                return Err("private recursive body lacks a payload range".into());
            };
            *offset = 0;
            assert!(matches!(
                ranges.validate(payload_length),
                Err(ExecutableRepresentationError::Malformed { .. })
            ));
            Ok(())
        },
    },
    SourceMutRow {
        name: "private_default_dependency_is_not_hidden_by_an_empty_main_block",
        source: "exported",
        check: |_source, mut exported| {
            exported.params.push(CallableParam {
                mutable: false,
                input_access: crate::IncanInputAccess::Inferred,
                native_owned: false,
                native_vector: false,
                kind: crate::IncanCallableParamKind::Normal,
                local: crate::body_ir::LocalId(0),
                name: "x".into(),
                ty: IncanType::Primitive(IncanPrimitiveType::Int),
                span: exported.span,
                default: CallableParamDefault::Source(Box::new(crate::body_ir::DefaultComputation {
                    span: exported.span,
                    stmts: vec![call(identity("secret", 2))],
                    result: crate::body_ir::Operand::Constant(crate::body_ir::Constant::Int(1)),
                })),
            });
            let bytes = publish(
                &module(vec![exported, body("secret", 2)]),
                &BTreeSet::from([identity("exported", 1)]),
            )?;
            let reader = SurfaceReader::open(&bytes)?;
            assert!(reader.covers(&identity("exported", 1)));
            assert!(reader.index().implementation.contains_key(&identity("secret", 2)));
            assert!(reader.index().coverage(&identity("secret", 2)).is_err());
            Ok(())
        },
    },
];

/// A refused form is reported once at its own position after the private execution closure is pruned.
#[test]
fn publication_reports_one_public_refusal_at_the_audited_statement() -> Result<(), Box<dyn std::error::Error>> {
    use crate::executable_representation::prepare_surface;

    let mut exported = body("exported", 1);
    let helper = body("private_helper", 2);
    let site = HirSourceSpan::new(145, 153);
    Arc::make_mut(&mut exported.block)
        .stmts
        .push(call(identity("private_helper", 2)));
    Arc::make_mut(&mut exported.block).stmts.push(Statement {
        span: site,
        kind: StatementKind::Unsupported {
            description: "test audit refusal".into(),
        },
    });
    let public_id = identity("exported", 1);
    let mut carrier = identity("RustCarrier", 3);
    carrier.kind = crate::SemanticSourceTargetKind::Rusttype;
    let source = module(vec![exported, helper]);
    let prepared = prepare_surface(
        &[source],
        "probe",
        "1.2.3",
        &BTreeSet::from([public_id.clone(), carrier.clone()]),
        &BTreeSet::new(),
        true,
        None,
    )?;
    assert_eq!(prepared.uncovered.len(), 1);
    assert_eq!(prepared.uncovered[0].identity, public_id);
    assert_eq!(prepared.uncovered[0].span, site);
    assert_eq!(prepared.uncovered[0].reason, CoverageReason::UnsupportedConstruct);
    let reader = SurfaceReader::open(&prepared.bytes)?;
    assert!(
        !reader
            .index()
            .implementation
            .contains_key(&identity("private_helper", 2))
    );
    assert_eq!(
        reader.index().coverage(&public_id)?.refusal_reason(),
        Some(prepared.uncovered[0].reason)
    );
    let carrier_coverage = reader.index().coverage(&carrier)?;
    assert_eq!(carrier_coverage, &DeclarationCoverage::CompilerProvided);
    assert_eq!(carrier_coverage.refusal_reason(), None);
    Ok(())
}

/// The governed fragment retains the producer's path and byte coordinates alongside the unchanged checked body.
#[test]
fn portable_body_coordinates_round_trip_in_its_selected_range() -> Result<(), Box<dyn std::error::Error>> {
    use crate::executable_representation::{PublicationSource, prepare_surface_fragments};
    use std::collections::BTreeMap;

    let public_id = identity("exported", 1);
    let module = module(vec![body("exported", 1)]);
    let owner = crate::canonical_module_identity(&public_id).ok_or("missing source owner")?;
    let text = format!("{}\n{}\n    bad_form", " ".repeat(99), " ".repeat(9));
    let sources = BTreeMap::from([(
        owner.as_str(),
        PublicationSource {
            file: "src/lib.incn",
            text: &text,
        },
    )]);
    let public = BTreeSet::from([public_id.clone()]);
    let modules = [module];
    let prepared = prepare_surface_fragments(&modules, "probe", &public, &BTreeSet::new(), true)?.encode(
        "probe",
        "1.2.3",
        &public,
        None,
        &sources,
        Some(super::super::CompiledSurfaceBodies::from_modules(&modules)),
    )?;
    let reader = SurfaceReader::open(&prepared.bytes)?;
    let ExecutableDeclaration::CheckedCallable(_, range) = reader.fragment(&public_id)? else {
        return Err("portable template has no checked range".into());
    };
    let start = usize::try_from(range.offset)?;
    let end = start + usize::try_from(range.length)?;
    let bytes = prepared
        .checked_bodies
        .get(start..end)
        .ok_or("body range outside the archive")?;
    let selected = range.decode(&public_id, bytes)?;
    let source = selected.source.ok_or("missing producer positions")?;
    assert_eq!(source.file, "src/lib.incn");
    assert_eq!(source.location(114), Some((3, 5)));
    assert_eq!(selected.declaration.identity(), Some(&public_id));
    Ok(())
}
