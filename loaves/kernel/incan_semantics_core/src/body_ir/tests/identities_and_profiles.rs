//! Carrier keys, result identities, global write policies, and checked input and call profiles.

use super::{
    Body, CanonicalSymbolId, GlobalWritePolicy, HirSourceSpan, IncanPrimitiveType, IncanType, LocalId, Place,
    PlaceElem, SemanticSourceTargetKind, sample_body, sample_global_place, share_equal_identity_maps,
};

/// Primitive metadata records use source-owned layouts; neither their package nor an equal name creates a bridge.
#[test]
fn primitive_metadata_keeps_source_ownership() -> Result<(), String> {
    let mut sdk = crate::CanonicalSymbolId::module_declaration(
        vec!["primitives".into(), "reflection".into()],
        "FieldInfo",
        crate::SemanticSourceTargetKind::Model,
        crate::HirSourceSpan::new(52, 423),
    );
    sdk.origin = crate::SymbolOrigin::Package {
        library: "std/primitives".into(),
        module_path: vec!["primitives".into(), "reflection".into()],
    };
    assert!(super::native_nominal_item(&sdk).is_none());
    assert!(super::nominal_carrier_key(&sdk).is_some());
    let compiled = super::loaf_item_path(&sdk).ok_or("missing compiled provider identity")?;
    let symbol = compiled
        .strip_prefix("incan_stdlib_primitives::")
        .ok_or("metadata layout belongs to the wrong native crate")?;
    assert_eq!(
        crate::decode_emitted_symbol(symbol).map_err(|error| error.to_string())?,
        crate::stable_identity::StableDeclarationId::from_canonical(&sdk, None, None)
    );
    let mut local = sdk.clone();
    local.origin = crate::SymbolOrigin::Package {
        library: "application".into(),
        module_path: vec!["reflection".into()],
    };
    assert!(super::nominal_carrier_key(&local).is_some());
    assert!(super::native_nominal_item(&local).is_none());
    for package in ["alpha/catalog", "beta/catalog", "scope-a/catalog", "scope/a-catalog"] {
        let mut scoped = sdk.clone();
        scoped.origin = crate::SymbolOrigin::Package {
            library: package.to_owned(),
            module_path: vec!["types".to_owned()],
        };
        let path = super::loaf_item_path(&scoped).ok_or("missing scoped native path")?;
        let (native, symbol) = path.split_once("::").ok_or("missing native crate separator")?;
        assert_eq!(native, incan_loaf_names::native_crate_name(package));
        assert_eq!(
            crate::decode_emitted_symbol(symbol).map_err(|error| error.to_string())?,
            crate::stable_identity::StableDeclarationId::from_canonical(&scoped, None, None)
        );
    }
    Ok(())
}

/// Carrier keys encode a declaration's kind, owner and name, never its byte span, for UTF-8 owners and expansions.
#[test]
fn nominal_carrier_keys_name_declarations_without_byte_spans() -> Result<(), String> {
    for (module, name) in [("types", "Pair"), ("módulo.类型", "Élément"), ("", "_")] {
        for (kind, spelling) in [
            (crate::SemanticSourceTargetKind::Model, "model"),
            (crate::SemanticSourceTargetKind::Class, "class"),
            (crate::SemanticSourceTargetKind::Newtype, "newtype"),
            (crate::SemanticSourceTargetKind::Enum, "enum"),
        ] {
            let mut identity = crate::CanonicalSymbolId::module_declaration(
                vec![module.into()],
                name,
                kind,
                crate::HirSourceSpan::new(17, 103),
            );
            for (start, end, expansion) in [
                (0, 0, None),
                (17, 103, None),
                (17, 103, Some([0xab; 32])),
                (usize::MAX, usize::MAX, Some([0xab; 32])),
            ] {
                identity.declaration_span.start = start;
                identity.declaration_span.end = end;
                identity.declaration_span.expansion = expansion;
                let owner = crate::canonical_module_identity(&identity).ok_or("missing owner")?;
                let encode = |value: &str| value.bytes().map(|byte| format!("{byte:02x}")).collect::<String>();
                let suffix = expansion
                    .map(|value| format!("_expansion_{}", hex::encode(value)))
                    .unwrap_or_default();
                let expected = format!(
                    "__incan_carrier_{spelling}_{}_{}_{}_{}{suffix}",
                    owner.len(),
                    encode(&owner),
                    name.len(),
                    encode(name)
                );
                let actual = super::nominal_carrier_key(&identity).ok_or("missing carrier")?;
                assert_eq!(actual, expected);
                assert_eq!(
                    actual.capacity(),
                    actual.len(),
                    "carrier keys must not retain spare capacity"
                );
            }
        }
    }
    Ok(())
}

/// Named leaves keep structural identity paths while aliases remain diagnostic spelling.
#[test]
fn result_type_identity_paths_are_complete_and_reject_extra_or_missing_leaves() {
    let canonical = crate::CanonicalSymbolId::module_declaration(
        vec!["types".into()],
        "Pair",
        crate::SemanticSourceTargetKind::Model,
        crate::HirSourceSpan::new(0, 20),
    );
    let mut variant = super::ResultVariant {
        kind: super::ResultVariantKind::Ok,
        payload: super::Operand::Constant(super::Constant::Unit),
        ok_type: crate::IncanType::Generic {
            base: "list".into(),
            args: vec![crate::IncanType::Tuple(vec![crate::IncanType::Named("Alias".into())])],
        },
        error_type: crate::IncanType::Primitive(crate::IncanPrimitiveType::Str),
        canonical_types: std::collections::BTreeMap::from([(vec![0, 0, 0], canonical.clone())]),
    };
    assert!(variant.has_complete_canonical_types());
    variant.canonical_types.insert(vec![1], canonical);
    assert!(!variant.has_complete_canonical_types());
    variant.canonical_types.clear();
    assert!(!variant.has_complete_canonical_types());
}

/// Checked newtypes are nominal Result payloads; aliases, value bindings and unproven origins are not.
#[test]
fn result_newtype_identity_requires_its_declaration_authority() {
    let canonical = crate::CanonicalSymbolId::module_declaration(
        vec!["types".into()],
        "Kind",
        crate::SemanticSourceTargetKind::Newtype,
        crate::HirSourceSpan::new(0, 20),
    );
    let mut variant = super::ResultVariant {
        kind: super::ResultVariantKind::Err,
        payload: super::Operand::Constant(super::Constant::Unit),
        ok_type: crate::IncanType::Primitive(crate::IncanPrimitiveType::Int),
        error_type: crate::IncanType::Named("Kind".into()),
        canonical_types: std::collections::BTreeMap::from([(vec![1], canonical.clone())]),
    };
    assert!(variant.has_complete_canonical_types());
    for kind in [
        crate::SemanticSourceTargetKind::TypeAlias,
        crate::SemanticSourceTargetKind::Local,
        crate::SemanticSourceTargetKind::Function,
    ] {
        let mut invalid = canonical.clone();
        invalid.kind = kind;
        variant.canonical_types.insert(vec![1], invalid);
        assert!(!variant.has_complete_canonical_types());
    }
    let mut invalid = canonical.clone();
    invalid.origin = crate::SymbolOrigin::Builtin;
    variant.canonical_types.insert(vec![1], invalid);
    assert!(!variant.has_complete_canonical_types());
    let mut invalid = canonical.clone();
    invalid.scope_discriminant = Some(crate::ScopeDiscriminant(0));
    variant.canonical_types.insert(vec![1], invalid);
    assert!(!variant.has_complete_canonical_types());
    let mut published = canonical;
    published.origin = crate::SymbolOrigin::Package {
        library: "types".into(),
        module_path: vec!["types".into()],
    };
    variant.canonical_types.insert(vec![1], published);
    assert!(variant.has_complete_canonical_types());
}

#[test]
fn global_write_policies_distinguish_rebinding_from_projection_mutation() {
    let local = Place::from_local(LocalId(0));
    let read_only = sample_global_place(SemanticSourceTargetKind::Const, GlobalWritePolicy::ReadOnly);
    let mut read_only_projection = read_only.clone();
    read_only_projection
        .projection
        .push(PlaceElem::structural_field("member"));
    let projection_only = sample_global_place(SemanticSourceTargetKind::Static, GlobalWritePolicy::ProjectionOnly);
    let mut mutable_projection = projection_only.clone();
    mutable_projection
        .projection
        .push(PlaceElem::structural_field("member"));
    let rebindable = sample_global_place(SemanticSourceTargetKind::Static, GlobalWritePolicy::Rebindable);

    assert!(local.permits_write());
    assert!(!read_only.permits_write());
    assert!(!read_only_projection.permits_write());
    assert!(!projection_only.permits_write());
    assert!(mutable_projection.permits_write());
    assert!(rebindable.permits_write());
}

#[test]
fn body_snapshot_is_deterministic() {
    let body = sample_body();
    assert_eq!(body.render_snapshot(), body.render_snapshot());
}

/// A persisted profile without its owned initializers or its result requirements does not decode.
fn assert_profile_fields_are_required(profile: &super::CheckedInputProfile) -> Result<(), Box<dyn std::error::Error>> {
    let mut old_profile = serde_json::to_value(profile)?;
    old_profile
        .as_object_mut()
        .ok_or("profile is not an object")?
        .remove("owned_initializers");
    assert!(serde_json::from_value::<super::CheckedInputProfile>(old_profile).is_err());
    let mut missing_requirements = serde_json::to_value(profile)?;
    missing_requirements
        .as_object_mut()
        .ok_or("profile is not an object")?
        .remove("result_requirements");
    assert!(serde_json::from_value::<super::CheckedInputProfile>(missing_requirements).is_err());
    Ok(())
}

/// One owned initializer transfer from a parameter into a local within an expanded assignment.
fn sample_owned_initializer() -> super::CheckedOwnedInitializer {
    let assignment = HirSourceSpan::new(10, 30).with_expansion(Some([7; 32]));
    super::CheckedOwnedInitializer {
        source: CanonicalSymbolId::module_declaration(
            vec!["main".into()],
            "source",
            SemanticSourceTargetKind::Parameter,
            HirSourceSpan::new(1, 8),
        ),
        destination: CanonicalSymbolId::module_declaration(
            vec!["main".into()],
            "destination",
            SemanticSourceTargetKind::Local,
            HirSourceSpan::new(14, 25),
        ),
        assignment,
    }
}

/// A parameter mode cannot grant execution by itself; owner, version and complete slot inventory are required.
#[test]
fn explicit_inputs_require_matching_body_profile() -> Result<(), Box<dyn std::error::Error>> {
    let mut body = sample_body();
    body.canonical = Some(CanonicalSymbolId::module_declaration(
        vec!["main".into()],
        "add",
        SemanticSourceTargetKind::Function,
        body.span,
    ));
    body.params[0].input_access = crate::IncanInputAccess::Shared;
    assert!(body.first_representation_gap().is_some());
    let profile = super::CheckedInputProfile {
        result_requirements: Vec::new(),
        version: 1,
        owner: body.canonical.clone().ok_or("missing owner")?,
        owned_initializers: Vec::new(),
        parameters: body
            .params
            .iter()
            .enumerate()
            .map(|(slot, param)| super::CheckedInputParameter {
                slot,
                access: param.input_access,
            })
            .collect(),
    };
    body.checked_input_profile = Some(profile.clone());
    assert!(body.first_representation_gap().is_none());
    let encoded = postcard::to_allocvec(&body)?;
    let decoded: Body = postcard::from_bytes(&encoded)?;
    assert_eq!(decoded.checked_input_profile, body.checked_input_profile);
    assert!(decoded.first_representation_gap().is_none());
    assert_profile_fields_are_required(&profile)?;
    let initializer = sample_owned_initializer();
    // Initializer transfers travel with both profiles; only the conditional profile may execute them.
    for version in [1, 2, 3, 4] {
        body.checked_input_profile = Some(super::CheckedInputProfile {
            version,
            result_requirements: if version >= 3 {
                vec![(body.span, IncanType::Primitive(IncanPrimitiveType::Int))]
            } else {
                Vec::new()
            },
            owned_initializers: vec![initializer.clone()],
            ..profile.clone()
        });
        let decoded: Body = postcard::from_bytes(&postcard::to_allocvec(&body)?)?;
        assert_eq!(decoded.checked_input_profile, body.checked_input_profile);
        assert_eq!(
            decoded.first_representation_gap().is_some(),
            matches!(version, 1 | 3),
            "profile {version} with an initializer transfer"
        );
    }
    body.checked_input_profile = Some(profile.clone());
    let mut named = serde_json::to_value(&body)?;
    named
        .as_object_mut()
        .ok_or("body is not an object")?
        .remove("checked_input_profile");
    let legacy: Body = serde_json::from_value(named)?;
    assert!(legacy.first_representation_gap().is_some());
    for invalid in [
        super::CheckedInputProfile {
            result_requirements: Vec::new(),
            version: 3,
            ..profile.clone()
        },
        super::CheckedInputProfile {
            parameters: Vec::new(),
            ..profile.clone()
        },
        super::CheckedInputProfile {
            owner: CanonicalSymbolId::module_declaration(
                vec!["other".into()],
                "add",
                SemanticSourceTargetKind::Function,
                body.span,
            ),
            ..profile.clone()
        },
        super::CheckedInputProfile {
            parameters: vec![
                super::CheckedInputParameter {
                    slot: 0,
                    access: crate::IncanInputAccess::Owned,
                },
                profile.parameters[1].clone(),
            ],
            ..profile.clone()
        },
    ] {
        body.checked_input_profile = Some(invalid);
        assert!(body.first_representation_gap().is_some());
    }
    body.checked_input_profile = Some(profile);
    body.params[0].native_owned = true;
    assert!(body.first_representation_gap().is_some());
    Ok(())
}

/// Removing a caller profile from named persisted data must not grant an explicit source call merely because
/// all caller parameters use ordinary types. Positional transport preserves the same independent obligation.
#[test]
fn explicit_calls_require_persisted_caller_authority() -> Result<(), Box<dyn std::error::Error>> {
    let mut caller = sample_body();
    let owner = CanonicalSymbolId::module_declaration(
        vec!["main".into()],
        "caller",
        SemanticSourceTargetKind::Function,
        caller.span,
    );
    caller.canonical = Some(owner.clone());
    caller.checked_input_profile = Some(super::CheckedInputProfile {
        result_requirements: Vec::new(),
        version: 1,
        owner,
        owned_initializers: Vec::new(),
        parameters: caller
            .params
            .iter()
            .enumerate()
            .map(|(slot, parameter)| super::CheckedInputParameter {
                slot,
                access: parameter.input_access,
            })
            .collect(),
    });
    let mut callee = caller.clone();
    let callee_owner = CanonicalSymbolId::module_declaration(
        vec!["main".into()],
        "callee",
        SemanticSourceTargetKind::Function,
        callee.span,
    );
    callee.canonical = Some(callee_owner.clone());
    callee.params[0].input_access = crate::IncanInputAccess::Shared;
    let profile = callee.checked_input_profile.as_mut().ok_or("missing callee profile")?;
    profile.owner = callee_owner;
    profile.parameters[0].access = crate::IncanInputAccess::Shared;
    assert!(caller.input_call_profile_gap(&callee).is_none());
    let decoded: Body = postcard::from_bytes(&postcard::to_allocvec(&caller)?)?;
    assert!(decoded.input_call_profile_gap(&callee).is_none());

    let mut named = serde_json::to_value(&caller)?;
    named
        .as_object_mut()
        .ok_or("caller is not an object")?
        .remove("checked_input_profile");
    let stripped: Body = serde_json::from_value(named)?;
    assert!(stripped.input_profile_gap().is_none());
    assert_eq!(
        stripped.input_call_profile_gap(&callee),
        Some("explicit source call lacks a checked caller body profile")
    );
    caller
        .checked_input_profile
        .as_mut()
        .ok_or("missing caller profile")?
        .owner = callee.canonical.clone().ok_or("missing callee identity")?;
    assert!(caller.input_call_profile_gap(&callee).is_some());
    callee.checked_input_profile = None;
    assert!(decoded.input_call_profile_gap(&callee).is_some());
    callee.params[0].input_access = crate::IncanInputAccess::Inferred;
    assert!(stripped.input_call_profile_gap(&callee).is_none());
    Ok(())
}

/// Bodies built from the same module-wide bindings end up sharing one identity map, while a body whose map differs
/// keeps its own, and every map keeps its contents.
#[test]
fn equal_identity_maps_share_one_map() -> Result<(), Box<dyn std::error::Error>> {
    let point = crate::CanonicalSymbolId::module_declaration(
        vec!["m".to_string()],
        "Point",
        SemanticSourceTargetKind::Model,
        HirSourceSpan::new(0, 5),
    );
    let module_wide = std::collections::BTreeMap::from([("Point".to_string(), point)]);
    let mut bodies = vec![sample_body(), sample_body(), sample_body()];
    bodies[0].named_type_identities = crate::body_ir::IdentityScope::share(module_wide.clone());
    bodies[1].named_type_identities = crate::body_ir::IdentityScope::share(module_wide.clone());

    share_equal_identity_maps(&mut bodies);

    assert!(
        std::sync::Arc::ptr_eq(&bodies[0].named_type_identities, &bodies[1].named_type_identities),
        "bodies with equal maps kept one map each"
    );
    assert!(!std::sync::Arc::ptr_eq(
        &bodies[0].named_type_identities,
        &bodies[2].named_type_identities
    ));
    assert_eq!(bodies[1].named_type_identities.to_owned_bindings(), module_wide);
    assert!(bodies[2].named_type_identities.is_empty());
    assert_nominal_overlays_preserve_flat_readers()?;
    assert_pooled_dependency_bindings()?;
    Ok(())
}

/// Distinct dependency sets and module overlays share equal complete rows, while a changed owner stays distinct.
fn assert_pooled_dependency_bindings() -> Result<(), Box<dyn std::error::Error>> {
    use crate::body_ir::{IdentityScope, NominalBindingPool};
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Arc;

    let identity = |name| {
        crate::CanonicalSymbolId::module_declaration(
            vec!["provider".into()],
            name,
            SemanticSourceTargetKind::Model,
            HirSourceSpan::new(0, 4),
        )
    };
    let left = BTreeMap::from([("item".to_owned(), identity("Item")), ("left".into(), identity("Left"))]);
    let right = BTreeMap::from([
        ("item".to_owned(), identity("Item")),
        ("right".into(), identity("Right")),
    ]);
    let pool = NominalBindingPool::default();
    let first = Arc::new(pool.collect(left.iter().map(|(name, identity)| (name.as_str(), identity))));
    let second = Arc::new(pool.collect(right.iter().map(|(name, identity)| (name.as_str(), identity))));
    assert!(std::ptr::eq(
        first.get("item").ok_or("left item")?,
        second.get("item").ok_or("right item")?
    ));
    let changed = identity("Changed");
    let local = pool.collect(std::iter::once(("item", &changed)));
    let scope = IdentityScope::overlay(Arc::clone(&first), local, BTreeSet::new());
    assert_eq!(scope.get("item"), Some(&changed));
    assert_eq!(first.get("item"), left.get("item"));
    let unchanged = IdentityScope::overlay(second, BTreeMap::new(), BTreeSet::new());
    assert!(std::ptr::eq(
        unchanged.get("item").ok_or("scope item")?,
        first.get("item").ok_or("base item")?
    ));
    let expected = BTreeMap::from([("item".to_owned(), changed), ("left".into(), identity("Left"))]);
    assert_eq!(postcard::to_stdvec(&scope)?, postcard::to_stdvec(&expected)?);
    Ok(())
}

/// Ordered layered reads, native fallback, mutation and wire encoding keep the flat-map contract, while
/// unchanged payloads have one allocation shared by separate module scopes.
fn assert_nominal_overlays_preserve_flat_readers() -> Result<(), Box<dyn std::error::Error>> {
    use crate::body_ir::{IdentityScope, NominalLookup};
    use crate::{CanonicalSymbolId, HirSourceSpan, SemanticSourceTargetKind};
    use std::collections::{BTreeMap as Bindings, BTreeSet};
    use std::sync::Arc;

    // ---- Shared source bindings and the module overlay ----
    let identity = |name| {
        CanonicalSymbolId::module_declaration(
            vec!["provider".into()],
            name,
            SemanticSourceTargetKind::Model,
            HirSourceSpan::new(0, 4),
        )
    };
    let base = Arc::new(Bindings::from([
        ("a".into(), identity("A")),
        ("c".into(), identity("C")),
        ("e".into(), identity("E")),
    ]));
    let source = IdentityScope::overlay(
        Arc::clone(&base),
        Bindings::from([("b".into(), identity("B")), ("c".into(), identity("Shadow"))]),
        BTreeSet::from(["e".into()]),
    );
    let second = IdentityScope::overlay(Arc::clone(&base), Bindings::new(), BTreeSet::new());
    let mut local = source.clone();
    assert!(std::ptr::eq(
        source.get("b").ok_or("source b")?,
        local.get("b").ok_or("local b")?
    ));
    let rebound = identity("Rebound");
    let new_name = rebound.declaration_name.as_ptr();
    local.insert("b".into(), rebound);
    assert_eq!(new_name, local.get("b").ok_or("rebound b")?.declaration_name.as_ptr());
    assert_eq!(source.get("b").ok_or("source b")?.declaration_name, "B");

    assert!(std::ptr::eq(
        source.get("a").ok_or("source a")?,
        second.get("a").ok_or("second a")?
    ));
    let mut expected = Bindings::from([
        ("a".into(), identity("A")),
        ("b".into(), identity("B")),
        ("c".into(), identity("Shadow")),
    ]);
    assert_eq!(
        format!("{source:#?}"),
        format!("{:#?}", IdentityScope::from(expected.clone()))
    );
    assert!(source.entries().eq(expected.iter()));
    assert_eq!(source.len(), expected.len());
    assert_eq!(postcard::to_stdvec(&source)?, postcard::to_stdvec(&expected)?);
    // ---- Native fallback preserves checked precedence and wire bytes ----
    let native = Arc::new(Bindings::from([
        ("a".into(), identity("NativeA")),
        ("d".into(), identity("D")),
        ("e".into(), identity("NativeE")),
    ]));
    let extended = IdentityScope::with_native(&Arc::new(source), Arc::clone(&native));
    for (name, value) in native.iter() {
        expected.entry(name.clone()).or_insert_with(|| value.clone());
    }
    assert_eq!(extended.as_ref(), &expected);
    assert_eq!(extended.len(), expected.len());
    assert!(extended.entries().eq(expected.iter()));
    assert_eq!(postcard::to_stdvec(extended.as_ref())?, postcard::to_stdvec(&expected)?);
    let decoded: IdentityScope = postcard::from_bytes(&postcard::to_stdvec(extended.as_ref())?)?;
    assert_eq!(decoded, *extended);
    // ---- Genuine mutations preserve the other module and effective sizes ----
    let mut changed = extended.as_ref().clone();
    changed.insert("f".into(), identity("F"));
    expected.insert("f".into(), identity("F"));
    assert_eq!(changed, expected);
    changed.make_mut().remove("a");
    expected.remove("a");
    assert_eq!(changed, expected);
    changed.insert("g".into(), identity("G"));
    expected.insert("g".into(), identity("G"));
    assert_eq!(changed, expected);
    assert_eq!(second.get("c"), base.get("c"));
    assert_eq!(second.len(), 3);
    Ok(())
}
