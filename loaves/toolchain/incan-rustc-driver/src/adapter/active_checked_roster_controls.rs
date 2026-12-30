//! Nonempty metadata and duplicate-key controls carried by the existing native-session transfer fixture.

use super::{CheckedNativeRoster, MAGIC, decode, encode, injected, requirements};
use crate::closures::CaptureTransfer;
use crate::native_requirements::{
    ClosureCloneUse, ForeignUse, InjectedBody, LiftedClosure, NativeRequirements, StaticGuard,
};
use incan_mir_plan_native::shape_metadata::{ShapeDeclaration, ShapeVariant, StoredShape};
use incan_mir_plan_native::{
    Callee, CalleeKind, FieldLifecycle, FieldMetadata, ForeignFunction, ListLeaf, PlanType, TupleElement, source_span,
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Qualify every retained requirement family and refuse duplicate current-model keys without opening any product.
pub(super) fn qualify(source: &CheckedNativeRoster) -> Result<(), Box<dyn std::error::Error>> {
    let roster = CheckedNativeRoster {
        declarations: Arc::new(declaration_facts(source)),
        callables: Arc::new(vec![shape_callable()]),
        requirements: Arc::new(requirement_facts()),
        indexes: Arc::clone(&source.indexes),
        injected: Arc::new(injections("roster")),
    };
    let encoded = encode(&roster)?;
    let raw = incan_semantics_core::incan_call!(internal_models::decode_native_roster_receipt(
        encoded[MAGIC.len()..].to_vec()
    ))?;
    assert_eq!(
        raw.shape_authority
            .nodes
            .iter()
            .filter(|node| node.key == "enum")
            .count(),
        1
    );
    assert_eq!(
        raw.shape_authority
            .nodes
            .iter()
            .filter(|node| node.key == "record")
            .count(),
        1
    );
    assert_eq!(
        raw.shape_authority
            .declarations
            .iter()
            .filter(|declaration| declaration.name == "Record")
            .count(),
        1
    );
    assert_eq!(
        raw.shape_authority
            .declarations
            .iter()
            .filter(|declaration| declaration.name == "Enum")
            .count(),
        1
    );
    assert_eq!(raw.shape_authority.selections.len(), 1);
    assert!(
        raw.shape_authority.selections[0].declarations.is_none() && raw.shape_authority.selections[0].nodes.is_none()
    );
    // Duplicate-key controls below reuse this fixture; production moves its issued buffer into the decoder.
    let restored = decode(encoded.clone())?;
    assert_eq!(
        serde_json::to_value(roster.requirements.as_ref())?,
        serde_json::to_value(&restored.requirements)?
    );
    assert_eq!(
        serde_json::to_value(roster.injected.as_ref())?,
        serde_json::to_value(&restored.injected)?
    );
    assert_eq!(
        serde_json::to_value(roster.declarations.as_ref())?,
        serde_json::to_value(&restored.declarations)?
    );
    assert!(matches!(
        restored
            .declarations
            .models
            .last()
            .and_then(|value| value.fields.first())
            .map(|value| &value.ty),
        Some(PlanType::Trait(_))
    ));
    assert!(matches!(
        restored.declarations.statics.last().map(|value| &value.ty),
        Some(PlanType::Trait(_))
    ));
    assert_eq!(
        serde_json::to_value(roster.callables.as_ref())?,
        serde_json::to_value(&restored.callables)?
    );
    assert_eq!(restored.requirements.static_guards.len(), 2);
    assert_eq!(restored.requirements.shape_metadata[0].2.declarations.len(), 1);
    assert_eq!(restored.requirements.injected_bodies.len(), 3);
    let closure = restored
        .injected
        .get("roster-first")
        .and_then(|value| value.closure.as_ref())
        .ok_or("nonempty closure control was lost")?;
    assert_eq!(closure.transfers.len(), 6);
    assert_eq!(
        requirements::capture(
            &restored.requirements,
            &mut incan_mir_plan_native::shape_authority::ShapeAuthorityBuilder::default()
        )?
        .foreign
        .len(),
        1
    );
    assert_eq!(
        injected::capture_map(
            &restored.injected,
            &mut incan_mir_plan_native::shape_authority::ShapeAuthorityBuilder::default()
        )?
        .len(),
        3
    );

    refuse_duplicate(
        &encoded,
        |value| value.requirements.roots.push("native_root".into()),
        "requirement key",
    )?;
    refuse_duplicate(
        &encoded,
        |value| value.requirements.static_loads.push(3),
        "requirement key",
    )?;
    refuse_duplicate(
        &encoded,
        |value| {
            value
                .requirements
                .nominal_paths
                .push(("native_root".into(), "other::path".into()))
        },
        "nominal path",
    )?;
    refuse_duplicate(
        &encoded,
        |value| {
            let (_, duplicate) = value.requirements.injected_bodies.remove(0);
            value
                .requirements
                .injected_bodies
                .push(("requirements-second".into(), duplicate));
        },
        "injected body",
    )?;
    refuse_duplicate(
        &encoded,
        |value| {
            let (_, duplicate) = value.injected.remove(0);
            value.injected.push(("roster-second".into(), duplicate));
        },
        "injected body",
    )?;
    Ok(())
}

/// Mutate only a valid declared receipt, preserving its current routing prefix and ordinary reader admission path.
fn refuse_duplicate(
    encoded: &[u8],
    change: impl FnOnce(&mut internal_models::NativeRosterReceipt),
    reason: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let start = MAGIC.len();
    let mut value = incan_semantics_core::incan_call!(internal_models::decode_native_roster_receipt(
        encoded.get(start..).ok_or("missing fixture record")?.to_vec()
    ))?;
    change(&mut value);
    let record = incan_semantics_core::incan_call!(internal_models::encode_native_roster_receipt(value))?;
    let mut malformed = encoded.get(..start).ok_or("missing fixture prefix")?.to_vec();
    malformed.extend(record);
    let refusal = decode(malformed)
        .err()
        .ok_or("duplicate native roster key was accepted")?;
    assert!(refusal.contains(reason), "unexpected refusal: {refusal}");
    Ok(())
}

/// Supply distinct nonempty facts in every requirement collection so an omitted field cannot match a default.
fn requirement_facts() -> NativeRequirements {
    NativeRequirements {
        roots: BTreeSet::from(["native_root".into(), "other_root".into()]),
        nominal_paths: BTreeMap::from([
            ("native_root".into(), "native_root::Record".into()),
            ("other_root".into(), "other_root::Enum".into()),
        ]),
        foreign: vec![ForeignUse {
            owner: "foreign-owner".into(),
            declaration: ForeignFunction {
                name: "foreign".into(),
                symbol: "native_symbol".into(),
                library: "native_library".into(),
                parameters: vec![PlanType::Int, PlanType::StringRef],
                return_type: PlanType::Bool,
                clove: "native_clove".into(),
                configuration: "fixture".into(),
                framework: true,
            },
        }],
        clone_bounds: vec![
            callee(CalleeKind::CloneModel(4, "native_root::Record".into())),
            shape_callee(),
        ],
        closure_clones: vec![ClosureCloneUse {
            owner: "closure-owner".into(),
            captures: vec![PlanType::String, PlanType::Int],
        }],
        static_loads: BTreeSet::from([3, 8]),
        static_guards: vec![
            StaticGuard::Local(3, "local_guard".into()),
            StaticGuard::Linked("native_root::CELL".into(), "linked_guard".into()),
        ],
        injected_bodies: injections("requirements"),
        formats: vec![false, true],
        field_metadata: vec![(4, 7), (6, 9)],
        shape_metadata: vec![("shape-accessor".into(), 11, stored_shape().into())],
        future_outputs: vec![
            PlanType::Int,
            PlanType::Tuple(vec![TupleElement::String, TupleElement::Bool]),
        ],
        zip_shapes: vec![(
            TupleElement::Model(4, "Record".into()),
            TupleElement::List(ListLeaf::Int, 2),
        )],
        shared_signatures: vec![vec![PlanType::StringRef, PlanType::Int], vec![PlanType::Bool]],
        cloned_signatures: vec![vec![PlanType::Float, PlanType::String]],
        panic_signatures: vec![vec![PlanType::Int, PlanType::Unit]],
    }
}

/// Populate both named environment maps with generator, closure and open-call alternatives and every transfer mode.
fn injections(prefix: &str) -> BTreeMap<String, InjectedBody> {
    BTreeMap::from([
        (
            format!("{prefix}-shape"),
            InjectedBody {
                generator: Some(shape_callee()),
                closure: None,
                shared: false,
                open_callees: vec![shape_callee()],
            },
        ),
        (
            format!("{prefix}-first"),
            InjectedBody {
                generator: Some(callee(CalleeKind::SpawnGenerator("generator".into(), ListLeaf::Int, 2))),
                closure: Some(LiftedClosure {
                    evaluator: "lifted-evaluator".into(),
                    arity: 6,
                    consumes: true,
                    exclusive: true,
                    has_exclusive_capture: true,
                    transfers: vec![
                        CaptureTransfer::Move,
                        CaptureTransfer::Reborrow,
                        CaptureTransfer::BorrowOwned,
                        CaptureTransfer::BorrowSharedOwner,
                        CaptureTransfer::Clone,
                        CaptureTransfer::Copy,
                    ],
                    span: source_span("closure-control.incn", 27, 9),
                }),
                shared: true,
                open_callees: vec![callee(CalleeKind::Instantiated(
                    "crate::open".into(),
                    vec![PlanType::Int],
                ))],
            },
        ),
        (
            format!("{prefix}-second"),
            InjectedBody {
                generator: None,
                closure: None,
                shared: false,
                open_callees: vec![callee(CalleeKind::External("native_root::open".into()))],
            },
        ),
    ])
}

/// Give every selected call a non-default authored location, independent of executable payloads.
fn callee(kind: CalleeKind) -> Callee {
    Callee {
        kind,
        span: source_span("roster-control.incn", 19, 5),
    }
}

/// Exercise shape root, referenced declaration, field, variant and lifecycle facts with independent owned values.
fn stored_shape() -> StoredShape {
    let field = FieldMetadata {
        name: "field".into(),
        record_identity: vec![1, 2, 3, 4, 5, 6],
        record_canonical: true,
        renamed_from: vec!["old_field".into()],
        renamed_from_lifecycle: Some(lifecycle()),
        position: 2,
        default_is_empty: true,
        stored_type: Some("string".into()),
        stored_identity_absence: None,
        alias: Some("alias".into()),
        description: Some("checked prose".into()),
        type_name: "str".into(),
        has_default: true,
    };
    StoredShape {
        root: ShapeDeclaration {
            name: "Record".into(),
            identity: Some(vec![6, 5, 4, 3, 2, 1]),
            renamed_from: vec!["OldRecord".into()],
            renamed_from_lifecycle: Some(lifecycle()),
            selector: Some("record".into()),
            spelling: Some(1),
            reaches: vec!["enum".into()],
            fields: vec![field.clone()],
            variants: Vec::new(),
            identity_absence: None,
        },
        declarations: vec![ShapeDeclaration {
            name: "Enum".into(),
            identity: None,
            renamed_from: vec!["OldEnum".into()],
            renamed_from_lifecycle: Some(lifecycle()),
            selector: Some("enum".into()),
            spelling: Some(0),
            reaches: Vec::new(),
            fields: Vec::new(),
            variants: vec![ShapeVariant {
                name: "Selected".into(),
                identity: vec![1, 3, 5, 2, 4, 6],
                renamed_from: vec!["OldSelected".into()],
                renamed_from_lifecycle: Some(lifecycle()),
                fields: vec![field],
            }],
            identity_absence: Some("fixture declaration has no package identity".into()),
        }],
        spelling_graph: vec![
            incan_mir_plan_native::ShapeTextNode {
                key: "enum".into(),
                value: incan_mir_plan_native::ShapeText::Text("enum".into()),
            },
            incan_mir_plan_native::ShapeTextNode {
                key: "record".into(),
                value: incan_mir_plan_native::ShapeText::Text("record".into()),
            },
        ],
    }
}

/// Exercise every callable callee field without copying a source roster or an executable body.
fn shape_callable() -> crate::native_declarations::CallableHeader {
    crate::native_declarations::CallableHeader {
        abi: crate::native_declarations::CallableHeaderAbi {
            name: "__shape_authority_control".into(),
            parameters: Vec::new(),
            return_type: PlanType::Unit,
            is_async: false,
            span: source_span("roster-control.incn", 1, 1),
            future_callee: Some(shape_callee()),
            injected_call: Some(shape_callee()),
            rust_items: Vec::new(),
            attributes: Vec::new(),
            signature_lifetimes: Vec::new(),
            generic_loans: Vec::new(),
            retained_result_source: -1,
            open_parameters: Vec::new(),
            open_owner: None,
            leading_slots: [None, None],
        },
        native_effects: vec![shape_callee()],
    }
}

/// The same complete selection travels through every roster callee family and the direct requirements collection.
fn shape_callee() -> Callee {
    callee(CalleeKind::ShapeMetadata(
        "shape-accessor".into(),
        11,
        stored_shape().into(),
    ))
}

/// Keep every optional lifecycle field present so omission changes the roundtrip comparison.
fn lifecycle() -> FieldLifecycle {
    FieldLifecycle {
        since: Some("1.0".into()),
        retire_in: Some("2.0".into()),
        message: Some("use the current field".into()),
        by: Some("maintainer".into()),
        issue: Some("4619".into()),
    }
}

/// Include source-trait storage in model/static/generic/enum declaration tables, outside the narrower reusable codec.
fn declaration_facts(source: &CheckedNativeRoster) -> incan_mir_plan_native::Plan {
    use incan_mir_plan_native::record_types::{
        CanonicalSymbolId, CheckedType, DeclarationKind, HirSourceSpan, SymbolNamespace, SymbolOrigin,
    };
    use incan_mir_plan_native::{
        EnumDeclaration, EnumVariant, GenericLayoutField, GenericLayoutType, GenericModelDeclaration, ModelDeclaration,
        Parameter, StaticCell,
    };
    assert!(
        source.declarations.functions.is_empty(),
        "the metadata fixture must never clone executable products"
    );
    let mut plan = source.declarations.as_ref().clone();
    let identity = CanonicalSymbolId {
        namespace: SymbolNamespace::OrdinaryLexical,
        origin: SymbolOrigin::Module(vec!["fixture".into(), "traits".into()]),
        declaration_name: "StoredTrait".into(),
        kind: DeclarationKind::Trait,
        scope_discriminant: Some(7),
        declaration_span: HirSourceSpan {
            file: "trait-control.incn".into(),
            start: 17,
            end: 29,
            expansion: Some(vec![5; 32]),
        },
    };
    let trait_type = PlanType::Trait(identity.clone().into());
    let span = source_span("trait-control.incn", 12, 4);
    plan.models.push(ModelDeclaration::new(
        "TraitHolder".into(),
        true,
        vec![Parameter {
            name: "value".into(),
            ty: trait_type.clone(),
            span: span.clone(),
        }],
        vec![true],
        Vec::new(),
        span.clone(),
    ));
    plan.statics.push(StaticCell {
        slot: 93,
        ty: trait_type.clone(),
        initializer: "init_trait".into(),
        span: span.clone(),
        module_completion: true,
    });
    let mut enumeration = EnumDeclaration::new(
        "TraitChoice".into(),
        true,
        vec![EnumVariant {
            name: "Value".into(),
            fields: vec![trait_type.clone()],
        }],
        Vec::new(),
        span.clone(),
    );
    enumeration.semantic_key = Some(CheckedType::Tuple(vec![
        CheckedType::Trait(identity),
        CheckedType::NativeArray(vec![CheckedType::Named("Element".into())], 3),
    ]));
    plan.enums.push(enumeration);
    plan.generic_models.push(GenericModelDeclaration {
        name: "GenericTraitHolder".into(),
        source_name: "TraitHolder".into(),
        parameters: vec!["T".into()],
        fields: vec![GenericLayoutField {
            name: "trait_value".into(),
            ty: GenericLayoutType::Concrete(trait_type),
            public: true,
        }],
        derives: vec!["Debug".into()],
        span,
    });
    plan
}
