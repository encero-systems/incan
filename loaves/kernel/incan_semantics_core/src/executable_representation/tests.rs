//! Tests for module encoding, surface coverage and published declaration contexts.

use std::collections::{BTreeMap, BTreeSet};

use super::{
    CoverageReason, DeclarationCoverage, EXECUTABLE_REPRESENTATION_VERSION, ExecutableDeclaration,
    ExecutableRepresentationError, OLDEST_SUPPORTED_VERSION, SurfaceIndex, SurfaceReader, build_surface, decode_module,
    encode_module, publication, require_supported_version,
};
use crate::body_ir::{
    ArgumentBinding, Block, Body, BodyIrModule, CallableParam, CallableParamDefault, CallableTarget, Callee,
    NamedCallableTarget, ScopeId, Statement, StatementKind,
};
use crate::{
    CanonicalSymbolId, CompilerNodeId, HirSourceSpan, IncanPrimitiveType, IncanType, SemanticSourceTargetKind,
    SymbolNamespace, SymbolOrigin,
};

mod coverage;
mod public_contexts;

/// Equal owner scopes share one allocation without changing the module bytes or the first-use scope order.
#[test]
fn namespace_scopes_round_trip_and_restore_shared_bindings() -> Result<(), Box<dyn std::error::Error>> {
    use std::sync::Arc;
    let mut first = body("first", 1);
    let mut second = body("second", 2);
    let third = body("third", 3);
    let bindings = BTreeMap::from([("Provider".into(), identity("Provider", 17))]);
    first.named_type_identities = crate::body_ir::IdentityScope::share(bindings.clone());
    second.named_type_identities = crate::body_ir::IdentityScope::share(bindings);
    let mut source = module(vec![first, second, third]);
    let native = crate::body_ir::rust_item_identity("std::fs::File").ok_or("missing test carrier")?;
    let mut nominal = crate::body_ir::native_opaque_nominal(&native, 0).ok_or("missing nominal layout")?;
    nominal.named_type_identities = Arc::new(source.bodies[0].named_type_identities.as_ref().clone());
    let mut defaults = body("defaults", 4);
    defaults.named_type_identities = Arc::new(source.bodies[0].named_type_identities.as_ref().clone());
    nominal.field_default_body = Some(Box::new(defaults));
    source.nominal_declarations.push(nominal);
    let mut enumeration =
        crate::body_ir::native_enum_declaration("std::cmp::Ordering", vec![], vec![]).ok_or("missing enum layout")?;
    enumeration.named_type_identities = Arc::clone(&source.bodies[0].named_type_identities);
    source.enum_declarations.push(enumeration);
    source
        .type_alias_declarations
        .push(crate::body_ir::TypeAliasDeclaration {
            canonical: identity("Alias", 21),
            ty: IncanType::Named("Provider".into()),
            named_type_identities: Arc::clone(&source.bodies[0].named_type_identities),
        });
    let ordinary = encode_module(&source)?;
    let (maps, slots) = super::executable_scope_directory(&mut source);
    assert_eq!(maps.len(), 2);
    assert_eq!(slots, [0, 0, 1, 0, 0, 0, 0]);
    let mut position = 0;
    super::visit_executable_namespace_scopes(&mut source, |scope| {
        assert!(Arc::ptr_eq(scope, &maps[slots[position]]));
        position += 1;
    });
    assert_eq!(position, slots.len());
    assert_eq!(encode_module(&source)?, ordinary);
    assert_eq!(decode_module(&ordinary)?, source);
    Ok(())
}

/// Distinct package identities remain stable even when input bodies are reordered.
pub(super) fn identity(name: &str, ordinal: usize) -> CanonicalSymbolId {
    CanonicalSymbolId {
        namespace: SymbolNamespace::OrdinaryLexical,
        origin: SymbolOrigin::Package {
            library: "probe".into(),
            module_path: vec!["lib".into()],
        },
        declaration_name: name.into(),
        kind: SemanticSourceTargetKind::Function,
        scope_discriminant: None,
        declaration_span: HirSourceSpan::new(ordinal * 100, ordinal * 100 + 99),
    }
}

/// Build a governed template with a stable identity so codec and body-audit tests retain executable statements.
/// Tests of compiled contracts explicitly clear this fixture binder.
pub(super) fn body(name: &str, ordinal: usize) -> Body {
    let identity = identity(name, ordinal);
    Body {
        nominal_instantiation: Vec::new(),
        trait_default_instantiation: None,
        type_parameters: vec!["Fixture".into()],
        decl_id: CompilerNodeId::declaration_span(
            "lib",
            identity.declaration_span.start,
            identity.declaration_span.end,
        ),
        direct_call_id: CompilerNodeId::declaration_span(
            "lib",
            identity.declaration_span.start,
            identity.declaration_span.end,
        ),
        canonical: Some(identity.clone()),
        implements: Vec::new(),
        name: name.into(),
        span: identity.declaration_span,
        return_type: IncanType::Primitive(IncanPrimitiveType::Unit),
        checked_input_profile: None,
        explicit_input_bindings: Vec::new(),
        returned_view: None,
        callable_representation: None,
        named_type_identities: Default::default(),
        locals: Vec::new(),
        params: Vec::new(),
        param_locals: Vec::new(),
        scopes: Vec::new(),
        block: Block {
            scope: ScopeId(0),
            stmts: Vec::new(),
        }
        .into(),
        runtime_requirements: Vec::new(),
        panic_facts: Vec::new(),
        is_async: false,
        retired_rust_facade_wire: None,
        native_attributes: Vec::new(),
    }
}

/// Synthetic module context used only for codec and public-closure invariants.
pub(super) fn module(bodies: Vec<Body>) -> BodyIrModule {
    BodyIrModule {
        runtime_callable_bindings: Vec::new(),
        runtime_binding_scopes: Vec::new(),
        decorated_bindings: Vec::new(),
        entrypoint_effects: Vec::new(),
        program_entrypoints: Vec::new(),
        string_conversion_contract: crate::body_ir::StringConversionContract::Unselected,
        constant_declarations: Vec::new(),
        type_alias_declarations: Vec::new(),
        trait_declarations: Vec::new(),
        trait_implementations: Vec::new(),
        published_callables: Vec::new(),
        module_id: CompilerNodeId::module("lib"),
        loaf_callables: Vec::new(),
        native_union_declarations: Vec::new(),
        enum_declarations: Vec::new(),
        static_declarations: Vec::new(),
        nominal_declarations: Vec::new(),
        fieldless_enum_declarations: Vec::new(),
        value_enum_declarations: Vec::new(),
        bodies,
        inherited_receiver_bodies: Vec::new(),
    }
}

/// Build with an explicit public set, as the finalized manifest supplies at the real producer seam.
pub(super) fn publish(
    module: &BodyIrModule,
    public: &BTreeSet<CanonicalSymbolId>,
) -> Result<Vec<u8>, ExecutableRepresentationError> {
    build_surface(std::slice::from_ref(module), "probe", "1.2.3", public, &BTreeSet::new())
}

/// A canonical call participates in closure even before any branch is executed.
pub(super) fn call(target: CanonicalSymbolId) -> Statement {
    Statement {
        span: target.declaration_span,
        kind: StatementKind::Call {
            destination: None,
            callee: Callee::Function(CallableTarget::Named(NamedCallableTarget {
                receiver_type: None,
                trait_arguments: None,
                name: "arbitrary_alias".into(),
                direct_call_id: None,
                builtin: None,
                type_args: Vec::new(),
                binding: ArgumentBinding::UnresolvedPositional,
                canonical: Some(target),
            })),
            args: Vec::new(),
            may_panic: false,
        },
    }
}

/// Build the generic Holder layout used to test parameter scope and lazy protocol dependencies together.
fn generic_holder_declaration(
    owner: CanonicalSymbolId,
    field: CanonicalSymbolId,
) -> crate::body_ir::NominalDeclaration {
    crate::body_ir::NominalDeclaration {
        linked_layout_witness: None,
        record_package_identity: None,
        record_identity_absence: None,
        renamed_from: None,
        trait_adoptions: Vec::new(),
        native_item: String::new(),
        class_inheritance: None,
        native_type_arguments: Vec::new(),
        direct_declaration_id: CompilerNodeId::declaration_span("lib", 200, 499),
        canonical: owner,
        name: "Holder".into(),
        fields: vec!["value".into()],
        field_identities: vec![field],
        field_aliases: Vec::new(),
        field_types: vec![IncanType::TypeVar("T".into())],
        owned_callable_fields: Vec::new(),
        field_public: vec![true],
        reflection_fields: None,
        display_method: None,
        newtype_deserialize: crate::body_ir::NewtypeDeserialize::Unselected,
        newtype_predicates: None,
        newtype_string_conversion: crate::body_ir::NewtypeStringConversion::Unselected,
        reflection_metadata: None,
        comparison_equality: None,
        public: true,
        has_field_defaults: false,
        field_default_body: None,
        validated_constructor: None,
        method_partial_defaults: Vec::new(),
        derives: Vec::new(),
        named_type_identities: Default::default(),
        type_parameters: vec!["T".into()],
        type_parameter_count: 1,
    }
}

/// Current Body IR retains record metadata byte for byte and validates its identity from the earliest name.
#[test]
fn field_record_metadata_round_trips_and_is_revalidated() -> Result<(), Box<dyn std::error::Error>> {
    let mut owner = identity("Holder", 2);
    owner.origin = SymbolOrigin::Module(vec!["lib".into()]);
    owner.kind = SemanticSourceTargetKind::Model;
    owner.declaration_span = HirSourceSpan::new(200, 499);
    let mut field = identity("value", 3);
    field.origin = SymbolOrigin::Module(vec!["lib".into()]);
    field.kind = SemanticSourceTargetKind::Field;
    field.namespace = SymbolNamespace::Member;
    let mut declaration = generic_holder_declaration(owner, field);
    declaration.record_package_identity = Some(crate::record_identity::RecordPackageIdentity {
        registry_id: "sha256:3d7781b11f6b80f950bab17238cffa7c1f77b5e1f0e0dbbaa656149d9ffbffb0".to_owned(),
        scoped_name: "example/catalog".to_owned(),
    });
    declaration.renamed_from = Some(crate::record_identity::CheckedRename {
        names: vec!["older.Box".into(), "Crate".into()],
        package: Some("example/previous".into()),
        registry: None,
        lifecycle: None,
    });
    declaration.reflection_fields = Some(vec![0]);
    declaration.reflection_metadata = Some(vec![crate::body_ir::FieldMetadata {
        position: 0,
        name: "value".into(),
        record_identity: crate::record_identity::record_member_identity("old_value").to_vec(),
        record_canonical: false,
        renamed_from: vec!["old_value".into()],
        renamed_from_lifecycle: Some(crate::body_ir::LifecycleMetadata {
            since: Some("0.6".into()),
            retire_in: None,
            message: Some("".into()),
            by: None,
            issue: Some("migration".into()),
        }),
        default_is_empty: false,
        alias: Some("wireValue".into()),
        description: Some("Retained value".into()),
        type_name: "T".into(),
        has_default: false,
    }]);
    let mut module = module(Vec::new());
    module.nominal_declarations.push(declaration.clone());
    assert!(module.is_well_formed_nominal_declaration(&declaration));
    let decoded = decode_module(&encode_module(&module)?)?;
    assert_eq!(decoded, module);

    let mut adopted = module.clone();
    let nominal = adopted
        .nominal_declarations
        .first_mut()
        .ok_or("missing nominal fixture")?;
    let implementation = nominal.field_identities.first().ok_or("missing field fixture")?;
    for (name, ordinal) in [("Second", 6), ("First", 5)] {
        let mut trait_identity = identity(name, ordinal);
        trait_identity.kind = SemanticSourceTargetKind::Trait;
        let mut requirement = identity("value", ordinal + 1);
        requirement.kind = SemanticSourceTargetKind::Field;
        requirement.namespace = SymbolNamespace::Member;
        nominal.trait_adoptions.push(crate::body_ir::TraitAdoption {
            trait_identity,
            arguments: Vec::new(),
            methods: Some(Vec::new()),
            fields: vec![crate::body_ir::TraitFieldImplementation {
                requirement,
                implementation: implementation.clone(),
            }],
            primitive_adapter: None,
        });
    }
    assert_eq!(decode_module(&encode_module(&adopted)?)?, adopted);

    let mut invalid_namespace = declaration.clone();
    if let Some(package) = &mut invalid_namespace.record_package_identity {
        package.registry_id = "sha256:bad".to_owned();
    }
    assert!(!module.is_well_formed_nominal_declaration(&invalid_namespace));
    invalid_namespace = declaration.clone();
    invalid_namespace.canonical.origin = SymbolOrigin::Package {
        library: "consumer/alias".to_owned(),
        module_path: vec!["lib".to_owned()],
    };
    assert!(!module.is_well_formed_nominal_declaration(&invalid_namespace));

    for invalid_kind in 0..3 {
        let mut invalid = declaration.clone();
        let record = invalid
            .reflection_metadata
            .as_mut()
            .and_then(|records| records.first_mut())
            .ok_or("missing reflection record")?;
        match invalid_kind {
            0 => record.position = 1,
            1 => record.default_is_empty = true,
            _ => {
                record.renamed_from.clear();
                record.record_identity = crate::record_identity::record_member_identity("value").to_vec();
            }
        }
        assert!(!module.is_well_formed_nominal_declaration(&invalid));
    }

    let record = module
        .nominal_declarations
        .first_mut()
        .and_then(|declaration| declaration.reflection_metadata.as_mut())
        .and_then(|metadata| metadata.first_mut())
        .ok_or("missing reflection record")?;
    record.record_identity[0] ^= 255;
    let invalid = module
        .nominal_declarations
        .first()
        .cloned()
        .ok_or("missing nominal declaration")?;
    assert!(!module.is_well_formed_nominal_declaration(&invalid));
    Ok(())
}

/// Validated construction retains exact generated and source identities through the executable representation.
#[test]
fn validated_constructor_round_trips_and_rejects_another_generated_owner() -> Result<(), Box<dyn std::error::Error>> {
    let mut owner = identity("Checked", 2);
    owner.origin = SymbolOrigin::Module(vec!["lib".into()]);
    owner.kind = SemanticSourceTargetKind::Model;
    owner.declaration_span = HirSourceSpan::new(200, 499);
    let mut field = identity("value", 3);
    field.origin = owner.origin.clone();
    field.namespace = SymbolNamespace::Member;
    field.kind = SemanticSourceTargetKind::Field;
    field.declaration_span = HirSourceSpan::new(240, 260);
    let mut validator = identity("validate", 4);
    validator.origin = owner.origin.clone();
    validator.namespace = SymbolNamespace::Member;
    validator.kind = SemanticSourceTargetKind::Method;
    validator.declaration_span = HirSourceSpan::new(300, 399);
    let mut declaration = generic_holder_declaration(owner.clone(), field);
    declaration.name = "Checked".into();
    declaration.fields = vec!["value".into()];
    declaration.derives = vec![incan_lang::lang::derives::as_str(incan_lang::lang::derives::DeriveId::Validate).into()];
    declaration.validated_constructor = Some(crate::body_ir::ValidatedConstructor {
        constructor: owner.generated_member(
            incan_lang::lang::conventions::NEW_METHOD,
            SemanticSourceTargetKind::Method,
        ),
        validator,
        required_fields: vec![0],
    });
    let mut module = module(Vec::new());
    module.nominal_declarations.push(declaration.clone());
    assert!(module.is_well_formed_nominal_declaration(&declaration));
    assert_eq!(decode_module(&encode_module(&module)?)?, module);

    let contract = declaration
        .validated_constructor
        .as_mut()
        .ok_or("missing validated constructor")?;
    contract.constructor.declaration_span = HirSourceSpan::new(500, 599);
    assert!(!module.is_well_formed_nominal_declaration(&declaration));
    Ok(())
}
