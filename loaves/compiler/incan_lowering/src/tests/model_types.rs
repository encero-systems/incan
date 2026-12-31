//! A checked model type resolves only through one authenticated nominal owner, or one unique legacy spelling.

use incan_lang::lang::derives::{self, DeriveId};
use std::collections::BTreeMap;
use std::sync::Arc;

use incan_mir_plan_native::{
    Carrier, EnumDeclaration, ListLeaf, NominalKind, NominalReference, PlanType, describe_nominals,
};
use incan_semantics_core::body_ir::{
    BodyIrModule, NewtypeDeserialize, NewtypeStringConversion, NominalDeclaration, held_rust_items,
    native_enum_declaration, native_nominal_module, native_opaque_nominal, nominal_carrier_key, rust_item_identity,
};
use incan_semantics_core::{
    CanonicalSymbolId, CompilerNodeId, HirSourceSpan, IncanType, SemanticSourceTargetKind, SymbolNamespace,
    SymbolOrigin, generic,
};

use incan_semantics_core::semantic_digest::{enum_layout_witness, model_layout_witness};
use internal_models_native::library_declaration_rows::{LibraryDeclarationKey, LibraryDeclarationKind};

use crate::compiler_record_adapters::checked_type_restorations;
use crate::layout_types::native_source_type;
use crate::library_model_arguments::library_model_arguments;
use crate::models::model_type;
use crate::native_type_identity::{argument_identities, constructor_index, declaration_rows_read, extend_enum_index};
use crate::nominal_instances::{NominalInstance, close_layout, specialize_nominals_with_instances};
use crate::nominal_records::{PlanDependencySource, RecordedLayouts, computed_layout_witnesses, unit_product_nominals};
use crate::options::retain_carrier;
use crate::plan_indices::table_position;
use crate::program_context::synthetic_program_context;
use crate::symbols::model_symbol;
use crate::tests::input_access::source_enum;
use crate::tests::test_rows::{SourceMutRow, run_source_mut_rows};

fn identity(name: &str) -> CanonicalSymbolId {
    CanonicalSymbolId::module_declaration(
        vec!["app".into()],
        name,
        SemanticSourceTargetKind::Model,
        HirSourceSpan::new(0, 10),
    )
}

/// A package-owned model identity whose carrier key differs from its source declaration name.
fn imported_identity(name: &str) -> CanonicalSymbolId {
    CanonicalSymbolId {
        namespace: SymbolNamespace::OrdinaryLexical,
        origin: SymbolOrigin::Package {
            library: "internal_models".into(),
            module_path: vec!["compiler_records".into()],
        },
        declaration_name: name.into(),
        kind: SemanticSourceTargetKind::Model,
        scope_discriminant: None,
        declaration_span: HirSourceSpan::new(0, 10),
    }
}

fn carrier_key(owner: &CanonicalSymbolId) -> Result<String, String> {
    nominal_carrier_key(owner).ok_or_else(|| "test identity has no nominal carrier key".to_owned())
}

/// One complete fieldless source model exposing only the identity facts each control varies.
pub(super) fn nominal(
    owner: CanonicalSymbolId,
    name: &str,
    identities: &[(&str, &CanonicalSymbolId)],
) -> NominalDeclaration {
    let named: BTreeMap<String, CanonicalSymbolId> = identities
        .iter()
        .map(|(key, identity)| ((*key).to_owned(), (*identity).clone()))
        .collect();
    NominalDeclaration {
        linked_layout_witness: None,
        record_package_identity: None,
        record_identity_absence: None,
        renamed_from: None,
        trait_adoptions: Vec::new(),
        native_item: String::new(),
        class_inheritance: None,
        native_type_arguments: Vec::new(),
        direct_declaration_id: CompilerNodeId::declaration_span("app", 0, 10),
        canonical: owner,
        name: name.into(),
        fields: Vec::new(),
        field_identities: Vec::new(),
        field_types: Vec::new(),
        owned_callable_fields: Vec::new(),
        field_public: Vec::new(),
        field_aliases: Vec::new(),
        reflection_fields: None,
        reflection_metadata: None,
        comparison_equality: None,
        public: false,
        has_field_defaults: false,
        field_default_body: None,
        validated_constructor: None,
        method_partial_defaults: Vec::new(),
        display_method: None,
        newtype_deserialize: NewtypeDeserialize::Unselected,
        newtype_predicates: None,
        newtype_string_conversion: NewtypeStringConversion::Unselected,
        derives: Vec::new(),
        named_type_identities: incan_semantics_core::body_ir::IdentityScope::share(named),
        type_parameters: Vec::new(),
        type_parameter_count: 0,
    }
}

fn resolved(declarations: &[NominalDeclaration], name: &str) -> Result<PlanType, String> {
    model_type(
        &constructor_index(declarations),
        declarations,
        &IncanType::Named(name.into()),
        "",
    )
}

/// Resolving a type reads no other declaration of an indexed table and restores no carrier it passes over. A row
/// appended since the index was built is still found, and is the only row read.
#[test]
fn an_indexed_type_resolves_without_reading_the_other_declarations() -> Result<(), String> {
    let mut module = BodyIrModule::declarations_only("app".into());
    for name in ["First", "Second", "Third"] {
        let owner = identity(name);
        let declaration = nominal(owner.clone(), name, &[(&carrier_key(&owner)?, &owner)]);
        module.nominal_declarations.push(declaration);
    }
    let mut shade = source_enum("Shade", Vec::new());
    shade.canonical = CanonicalSymbolId {
        kind: SemanticSourceTargetKind::Enum,
        ..identity("Shade")
    };
    let shade_key = carrier_key(&shade.canonical)?;
    module.enum_declarations.push(shade);
    let mut constructors = constructor_index(&module.nominal_declarations);
    extend_enum_index(&mut constructors, &module.enum_declarations);
    let third = IncanType::Named(carrier_key(&identity("Third"))?);
    let mut intrinsics: Vec<EnumDeclaration> = Vec::new();
    for payload in [IncanType::Named(shade_key.clone()), third.clone()] {
        let option = generic("Option".into(), vec![payload]);
        retain_carrier(&constructors, &module, &mut intrinsics, &option, "src/main.incn")?;
    }
    let resolve = |module: &BodyIrModule, ty: &IncanType| {
        let (nominals, enums) = (&module.nominal_declarations, &module.enum_declarations);
        native_source_type(&constructors, nominals, enums, &[], ty, &intrinsics, "")
    };
    let read = || (declaration_rows_read(), checked_type_restorations());

    let before = read();
    let model = PlanType::Model(2, model_symbol("Third"));
    assert!(resolve(&module, &third)? == model);
    assert!(resolve(&module, &IncanType::Named(shade_key.clone()))? == PlanType::Enum(0, model_symbol(&shade_key)));
    let PlanType::Enum(_, carrier) = resolve(&module, &generic("Option".into(), vec![third]))? else {
        return Err("an option resolved to no carrier".into());
    };
    assert_eq!(carrier, intrinsics[1].name);
    assert_eq!(
        read(),
        before,
        "a settled lookup read declarations or restored carriers"
    );

    let fourth = identity("Fourth");
    let key = carrier_key(&fourth)?;
    module
        .nominal_declarations
        .push(nominal(fourth.clone(), "Fourth", &[(&key, &fourth)]));
    assert!(resolve(&module, &IncanType::Named(key))? == PlanType::Model(3, model_symbol("Fourth")));
    assert_eq!(read().0, before.0 + 1, "a lookup read more than the appended row");
    Ok(())
}

/// Nested specializations survive a rebound source carrier; meaningful changes to arguments or fields still miss.
#[test]
fn stored_layout_identity_follows_nested_arguments_across_a_source_move() -> Result<(), String> {
    let owner = identity("Wrapper");
    let first = imported_identity("Packet");
    let mut second = imported_identity("Packet");
    second.declaration_span = HirSourceSpan::new(27, 44);
    let (first_key, second_key) = (carrier_key(&first)?, carrier_key(&second)?);
    let mut before = nominal(owner.clone(), "generated_before", &[(&first_key, &first)]);
    let mut after = nominal(owner, "generated_after", &[(&second_key, &second)]);
    before.native_type_arguments = vec![generic("Option".into(), vec![IncanType::Named(first_key)])];
    after.native_type_arguments = vec![generic("Option".into(), vec![IncanType::Named(second_key)])];
    after.direct_declaration_id = CompilerNodeId::declaration_span("app", 27, 44);
    let witness = |model: &NominalDeclaration| model_layout_witness(model).map_err(|error| error.to_string());
    let same = witness(&after)?;
    assert!(witness(&before)? == same);
    after.derives = vec![derives::as_str(DeriveId::Clone).into()];
    let changed = witness(&after)?;
    assert!(changed.0 == same.0 && changed.1 != same.1);
    after.native_type_arguments = vec![generic(
        "Option".into(),
        vec![IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Str)],
    )];
    assert!(witness(&after)?.0 != same.0);
    Ok(())
}

/// A changed variant payload changes the version of the same closed enum specialization.
#[test]
fn native_enum_layout_authenticates_its_variant_payload() -> Result<(), String> {
    let payload = |name: &str| vec![("Some".to_owned(), vec![IncanType::Named(name.into())])];
    let Some(before) = native_enum_declaration("std::option::Option", Vec::new(), payload("X")) else {
        return Err("native enum fixture could not be constructed".into());
    };
    let Some(after) = native_enum_declaration("std::option::Option", Vec::new(), payload("Y")) else {
        return Err("changed native enum fixture could not be constructed".into());
    };
    let a = enum_layout_witness(&before).map_err(|error| error.to_string())?;
    let b = enum_layout_witness(&after).map_err(|error| error.to_string())?;
    assert!(a.0 == b.0 && a.1 != b.1);

    let owner = identity("Payload");
    let key = carrier_key(&owner)?;
    let mut projected = native_enum_declaration("std::option::Option", Vec::new(), payload(&key))
        .ok_or("missing native enum payload")?;
    let scope = native_nominal_module(&projected.canonical).ok_or("missing native declaration scope")?;
    let module = BodyIrModule::declarations_only(scope);
    projected.named_type_identities =
        incan_semantics_core::body_ir::IdentityScope::share(BTreeMap::from([(key.clone(), owner)]));
    assert!(module.is_well_formed_native_enum_declaration(&projected));
    projected.variants[0].fields = vec![IncanType::Named("Y".into())];
    assert!(!module.is_well_formed_native_enum_declaration(&projected));
    Ok(())
}

/// An edit that changes no model computes no layout witness: a program whose model declarations come with the
/// witnesses their namespaces recorded when they were checked is described from those records, row for row as
/// digesting each declaration describes it; a declaration its namespace recorded no witness for is digested.
#[test]
fn an_edit_that_changes_no_model_computes_no_layout_witness() -> Result<(), String> {
    let (point, line) = (identity("Point"), identity("Line"));
    let (point_key, line_key) = (carrier_key(&point)?, carrier_key(&line)?);
    let mut module = BodyIrModule::declarations_only("app".into());
    module.nominal_declarations = vec![
        nominal(point.clone(), "Point", &[(&point_key, &point)]),
        nominal(line.clone(), "Line", &[(&line_key, &line)]),
    ];
    let constructors = Arc::new(constructor_index(&module.nominal_declarations));
    let mut digested = synthetic_program_context(&module, constructors.clone());
    let computed = computed_layout_witnesses();
    unit_product_nominals(&mut digested, &[]);
    assert_eq!(
        computed_layout_witnesses() - computed,
        2,
        "a program without records digested no declaration"
    );
    let witness = |model: &NominalDeclaration| model_layout_witness(model).map_err(|error| error.to_string());
    let mut recorded = RecordedLayouts::default();
    for declaration in &module.nominal_declarations {
        recorded.record_model(declaration.canonical.clone(), witness(declaration)?);
    }
    let mut steady = synthetic_program_context(&module, constructors.clone());
    steady.recorded = Arc::new(recorded);
    let computed = computed_layout_witnesses();
    unit_product_nominals(&mut steady, &[]);
    assert_eq!(
        computed_layout_witnesses() - computed,
        0,
        "an edit that changed no model computed a layout witness"
    );
    assert!(
        steady.described == digested.described,
        "a recorded witness described another row"
    );
    let mut partial = RecordedLayouts::default();
    partial.record_model(point.clone(), witness(&module.nominal_declarations[0])?);
    let mut edited = synthetic_program_context(&module, constructors);
    edited.recorded = Arc::new(partial);
    let computed = computed_layout_witnesses();
    unit_product_nominals(&mut edited, &[]);
    assert_eq!(
        computed_layout_witnesses() - computed,
        1,
        "a declaration without a record was not digested"
    );
    assert!(
        edited.described == digested.described,
        "a digested row differs from its recorded witness"
    );
    Ok(())
}

/// The request admits one Rust native definition, reached through a public re-export.
#[derive(Debug)]
struct NativeModelRecords;

impl PlanDependencySource for NativeModelRecords {
    /// Only the checked public spelling selects this definition.
    fn definition(&self, path: &str) -> Option<(String, LibraryDeclarationKey)> {
        (path == "facade::PublicShape").then(|| {
            (
                "shapes".into(),
                LibraryDeclarationKey {
                    kind: LibraryDeclarationKind::Class,
                    identity: "shapes::layout::Shape".into(),
                },
            )
        })
    }

    /// This fixture has no governed package bodies.
    fn package_generation(&self, _library: &str) -> Option<Arc<str>> {
        None
    }
}

/// A provider-backed model needs its admitted definition, while a sysroot model uses its checked path.
#[test]
fn native_layout_identity_comes_from_its_record() -> Result<(), String> {
    let mut module = BodyIrModule::declarations_only("app".into());
    let source = rust_item_identity("facade::PublicShape").ok_or("missing Rust path")?;
    let mut layout = native_opaque_nominal(&source, 0).ok_or("missing native layout")?;
    let scope = native_nominal_module(&source).ok_or("missing native declaration scope")?;
    let declaration_module = BodyIrModule::declarations_only(scope);
    let owner = identity("Payload");
    let carrier = carrier_key(&owner)?;
    let mut field = source;
    field.declaration_name = "value".into();
    field.kind = SemanticSourceTargetKind::Field;
    field.namespace = SymbolNamespace::Member;
    layout.fields = vec![field.declaration_name.clone()];
    layout.field_identities = vec![field];
    layout.field_types = vec![IncanType::Named(carrier.clone())];
    layout.field_public = vec![true];
    let bindings = incan_semantics_core::body_ir::IdentityScope::share(BTreeMap::from([(carrier.clone(), owner)]));
    layout.named_type_identities =
        incan_semantics_core::body_ir::IdentityScope::share(BTreeMap::from([(carrier, identity("Other"))]));
    assert!(!declaration_module.is_well_formed_nominal_declaration(&layout));
    layout.named_type_identities = bindings;
    assert!(declaration_module.is_well_formed_nominal_declaration(&layout));
    let reference = NominalReference::unnamed(NominalKind::Model, 0);
    module.nominal_declarations.push(layout);
    let args = rust_item_identity("std::env::Args").ok_or("missing sysroot path")?;
    module
        .nominal_declarations
        .push(native_opaque_nominal(&args, 0).ok_or("missing sysroot layout")?);
    let sysroot_reference = NominalReference::unnamed(NominalKind::Model, 1);
    let constructors = Arc::new(constructor_index(&module.nominal_declarations));
    let mut unresolved = synthetic_program_context(&module, Arc::clone(&constructors));
    let unit = unit_product_nominals(&mut unresolved, &[]);
    assert!(describe_nominals(std::slice::from_ref(&reference), &unit).is_err());
    let sysroot = describe_nominals(std::slice::from_ref(&sysroot_reference), &unit)?;
    let identity = incan_semantics_core::stable_identity::StableDeclarationId::from_canonical(&args, None, None)
        .ok_or("missing stable sysroot identity")?;
    assert!(
        sysroot[0]
            .identity
            .starts_with(&format!("{}#", identity.render_compact()))
    );

    let mut ready = synthetic_program_context(&module, constructors);
    Arc::make_mut(&mut ready.recorded).select_dependencies(Arc::new(NativeModelRecords));
    let admitted = unit_product_nominals(&mut ready, &[]);
    assert!(describe_nominals(&[sysroot_reference], &admitted)? == sysroot);
    let nominal = describe_nominals(&[reference], &admitted)?;
    let identity =
        incan_semantics_core::semantic_digest::semantic_digest(&("rust", "shapes", "class", "shapes::layout::Shape"))
            .map_err(|error| error.to_string())?;
    assert!(nominal[0].identity.starts_with(&format!("{identity}#")));
    Ok(())
}

#[test]
fn imported_owner_cases() {
    run_source_mut_rows(IMPORTED_OWNER_CASES, imported_identity);
}

const IMPORTED_OWNER_CASES: &[SourceMutRow<CanonicalSymbolId, String>] = &[
    // Resolve an imported carrier by its authenticated owner while preserving unique legacy source-name lookup.
    SourceMutRow {
        name: "model_type_selects_exact_imported_carrier_and_legacy_name",
        source: "CanonicalSymbolId",
        check: |_source, owner| {
            let carrier = carrier_key(&owner)?;
            let target = nominal(owner.clone(), "CanonicalSymbolId", &[(&carrier, &owner)]);
            let decoy_owner = identity("Shadow");
            let decoy = nominal(decoy_owner.clone(), &carrier, &[(&carrier, &decoy_owner)]);
            let before = vec![decoy.clone(), target.clone()];
            assert!(resolved(&before, &carrier)? == PlanType::Model(1, model_symbol("CanonicalSymbolId")));
            let after = vec![target, decoy];
            assert!(resolved(&after, &carrier)? == PlanType::Model(0, model_symbol("CanonicalSymbolId")));
            let legacy = vec![nominal(identity("LegacyPacket"), "LegacyPacket", &[])];
            assert!(resolved(&legacy, "LegacyPacket")? == PlanType::Model(0, model_symbol("LegacyPacket")));
            Ok(())
        },
    },
    // Refuse carrier aliases without one closed self-bound owner and legacy spellings with multiple declarations.
    SourceMutRow {
        name: "model_type_refuses_unauthenticated_or_ambiguous_nominal_owners",
        source: "CanonicalSymbolId",
        check: |_source, owner| {
            let carrier = carrier_key(&owner)?;
            let missing = vec![nominal(owner.clone(), "CanonicalSymbolId", &[])];
            assert!(resolved(&missing, &carrier).is_err());
            let foreign = imported_identity("ForeignCanonicalSymbolId");
            let foreign_binding = vec![nominal(owner.clone(), "CanonicalSymbolId", &[(&carrier, &foreign)])];
            assert!(resolved(&foreign_binding, &carrier).is_err());
            assert!(resolved(&[], &carrier).is_err());
            let decoy_owner = identity("Shadow");
            let no_owner = vec![nominal(decoy_owner.clone(), &carrier, &[(&carrier, &decoy_owner)])];
            assert!(resolved(&no_owner, &carrier).is_err());
            let mut open = nominal(owner.clone(), "CanonicalSymbolId", &[(&carrier, &owner)]);
            open.type_parameters = vec!["T".into()];
            open.type_parameter_count = 1;
            assert!(resolved(&[open], &carrier).is_err());
            let authenticated = nominal(owner.clone(), "CanonicalSymbolId", &[(&carrier, &owner)]);
            assert!(resolved(&[authenticated.clone(), authenticated.clone()], &carrier).is_err());
            let unbound_duplicate = nominal(owner.clone(), "CanonicalSymbolId", &[]);
            for mixed in [
                vec![authenticated.clone(), unbound_duplicate.clone()],
                vec![unbound_duplicate, authenticated],
            ] {
                assert!(resolved(&mixed, &carrier).is_err());
            }
            let foreign_carrier = carrier_key(&foreign)?;
            let wrong_carrier = vec![nominal(owner, "CanonicalSymbolId", &[(&foreign_carrier, &foreign)])];
            assert!(resolved(&wrong_carrier, &foreign_carrier).is_err());
            let legacy_duplicate = vec![
                nominal(identity("LegacyPacket"), "LegacyPacket", &[]),
                nominal(identity("OtherLegacyPacket"), "LegacyPacket", &[]),
            ];
            assert!(resolved(&legacy_duplicate, "LegacyPacket").is_err());
            Ok(())
        },
    },
    // Retain `Option[List[model]]` only through the same exact imported carrier authority scalar layouts use.
    SourceMutRow {
        name: "nested_option_list_retains_exact_imported_model_carrier",
        source: "CanonicalSymbolId",
        check: |_source, owner| {
            let carrier = carrier_key(&owner)?;
            let ty = generic(
                "Option".into(),
                vec![generic("List".into(), vec![IncanType::Named(carrier.clone())])],
            );
            let mut module = BodyIrModule::declarations_only("app".into());
            module.nominal_declarations = vec![nominal(owner.clone(), "CanonicalSymbolId", &[(&carrier, &owner)])];
            let constructors = constructor_index(&module.nominal_declarations);
            let mut intrinsics: Vec<EnumDeclaration> = Vec::new();
            retain_carrier(&constructors, &module, &mut intrinsics, &ty, "src/main.incn")?;
            assert_eq!(intrinsics.len(), 1);
            assert!(intrinsics[0].carrier == Carrier::Option);
            assert!(intrinsics[0].variants[0].fields.is_empty());
            let model = ListLeaf::Model(0, model_symbol("CanonicalSymbolId"));
            assert!(intrinsics[0].variants[1].fields == vec![PlanType::List(model, 1)]);
            let mut rejected = BodyIrModule::declarations_only("app".into());
            rejected.nominal_declarations = vec![nominal(owner, "CanonicalSymbolId", &[])];
            let rejected_index = constructor_index(&rejected.nominal_declarations);
            let mut rejected_intrinsics: Vec<EnumDeclaration> = Vec::new();
            assert!(
                retain_carrier(
                    &rejected_index,
                    &rejected,
                    &mut rejected_intrinsics,
                    &ty,
                    "src/main.incn"
                )
                .is_err()
            );
            assert!(rejected_intrinsics.is_empty());
            Ok(())
        },
    },
    // A closed native layout over a source model, as `Rc[RefCell[Packet]]` lowers to, names its source arguments by
    // declaration, so it has a layout witness and a product can name it; a different argument changes the witness.
    SourceMutRow {
        name: "a_closed_native_layout_names_its_source_arguments_by_declaration",
        source: "Packet",
        check: |_source, packet| {
            let header = imported_identity("Header");
            let (packet_key, header_key) = (carrier_key(&packet)?, carrier_key(&header)?);
            let declarations = vec![
                nominal(packet.clone(), "Packet", &[(&packet_key, &packet)]),
                nominal(header.clone(), "Header", &[(&header_key, &header)]),
            ];
            let shared = rust_item_identity("std::rc::Rc").ok_or("no Rc item identity")?;
            let template = native_opaque_nominal(&shared, 1).ok_or("no Rc template")?;
            let closed = |argument: &str| -> Result<NominalDeclaration, String> {
                let arguments = vec![IncanType::Named(argument.to_owned())];
                close_layout(&NominalInstance {
                    declaration: template.clone(),
                    argument_identities: argument_identities(&declarations, &arguments),
                    arguments: arguments.into(),
                    ancestors: Vec::new(),
                })
            };
            let witness = |model: &NominalDeclaration| model_layout_witness(model).map_err(|error| error.to_string());
            let over_packet = witness(&closed(&packet_key)?)?;
            assert!(witness(&closed(&packet_key)?)? == over_packet);
            assert!(
                witness(&closed(&header_key)?)?.0 != over_packet.0,
                "a different argument kept the specialization"
            );
            Ok(())
        },
    },
    // Opaque layouts share one owner and admit both explicit arguments and a prefix that leaves rustc defaults.
    SourceMutRow {
        name: "an_opaque_native_owner_retains_each_checked_default_arity",
        source: "Packet",
        check: |_source, packet| {
            let path = "native::Wrapper";
            let int = IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Int);
            let types = [
                IncanType::Named(path.into()),
                generic(path.into(), vec![int.clone()]),
                generic(path.into(), vec![int.clone(), int]),
            ];
            let mut module = BodyIrModule::declarations_only("app".into());
            let mut owner = nominal(packet, "Packet", &[]);
            owner.field_types = types.to_vec();
            module.nominal_declarations.push(owner);
            let held = held_rust_items(std::slice::from_ref(&module));
            assert_eq!(held.len(), 1);
            assert_eq!(held[0].type_parameter_count, 2);
            module.nominal_declarations.extend(held);
            let templates = constructor_index(&module.nominal_declarations);
            let retained = specialize_nominals_with_instances(
                &templates,
                &mut module,
                &[],
                &mut BTreeMap::new(),
                &RecordedLayouts::default(),
            )?;
            assert_eq!(
                retained
                    .iter()
                    .map(|instance| instance.arguments.len())
                    .collect::<Vec<_>>(),
                [0, 1, 2]
            );
            let constructors = constructor_index(&module.nominal_declarations);
            for (written, ty) in types.iter().enumerate() {
                let PlanType::Model(index, _) = model_type(&constructors, &module.nominal_declarations, ty, "")? else {
                    return Err("opaque native application did not retain a model".into());
                };
                let model = module
                    .nominal_declarations
                    .get(table_position(index))
                    .ok_or("missing native model")?;
                let arguments = library_model_arguments(&constructors, &module, model, &retained, &[], &[])?;
                assert_eq!(arguments.len(), written);
            }
            Ok(())
        },
    },
    // Retaining a type whose carriers a pass already holds appends nothing, for an option, a result and a union.
    //
    // A carrier inventory pass remembers each type it has retained and skips it in later frames; that is exact only
    // while a second retention of the same type is a no-op, which this test pins.
    SourceMutRow {
        name: "a_retained_carrier_type_is_retained_again_without_a_new_carrier",
        source: "CanonicalSymbolId",
        check: |_source, owner| {
            let carrier = carrier_key(&owner)?;
            let mut module = BodyIrModule::declarations_only("app".into());
            module.nominal_declarations = vec![nominal(owner.clone(), "CanonicalSymbolId", &[(&carrier, &owner)])];
            let constructors = constructor_index(&module.nominal_declarations);
            let int = IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Int);
            let text = IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Str);
            let types = [
                generic("Option".into(), vec![IncanType::Named(carrier)]),
                generic("Result".into(), vec![text.clone(), int.clone()]),
                generic(incan_lang::lang::types::UNION_TYPE_NAME.into(), vec![int, text]),
            ];
            let mut intrinsics: Vec<EnumDeclaration> = Vec::new();
            for ty in &types {
                retain_carrier(&constructors, &module, &mut intrinsics, ty, "src/main.incn")?;
            }
            let first = intrinsics.len();
            assert_eq!(first, 3, "each type should add one carrier");
            for ty in types.iter().rev() {
                retain_carrier(&constructors, &module, &mut intrinsics, ty, "src/main.incn")?;
            }
            assert_eq!(intrinsics.len(), first, "retaining a held type appended a carrier");
            Ok(())
        },
    },
];

/// A repeated-child DAG keeps its declaration graph after exponential text is omitted, with small text unchanged.
#[test]
fn stored_shapes_bound_repeated_expansion_without_losing_declarations() -> Result<(), String> {
    use crate::stored_shapes::stored_shape;
    use incan_semantics_core::body_ir::FieldMetadata;
    use incan_semantics_core::record_identity::{RecordPackageIdentity, record_member_identity};

    let mut module = BodyIrModule::declarations_only("app".into());
    for level in 0..=30 {
        let name = format!("Node{level}");
        let owner = identity(&name);
        let mut declaration = nominal(owner.clone(), &name, &[(&carrier_key(&owner)?, &owner)]);
        declaration.record_package_identity = Some(RecordPackageIdentity {
            registry_id: "sha256:test".into(),
            scoped_name: "test/shapes".into(),
        });
        let ty = if level == 30 {
            IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Int)
        } else {
            IncanType::Named(carrier_key(&identity(&format!("Node{}", level + 1)))?)
        };
        let mut fields = Vec::new();
        for (position, name) in ["left", "right"].into_iter().enumerate() {
            declaration.fields.push(name.into());
            declaration.field_types.push(ty.clone());
            fields.push(FieldMetadata {
                name: name.into(),
                record_identity: record_member_identity(name).to_vec(),
                record_canonical: true,
                renamed_from: Vec::new(),
                renamed_from_lifecycle: None,
                position,
                default_is_empty: false,
                alias: None,
                description: None,
                type_name: ty.to_string(),
                has_default: false,
            });
        }
        declaration.reflection_metadata = Some(fields);
        module.nominal_declarations.push(declaration);
    }
    let constructors = constructor_index(&module.nominal_declarations);
    let shape = stored_shape(
        &module,
        &constructors,
        &IncanType::Named(carrier_key(&identity("Node0"))?),
    )?;
    assert!(shape.root.spelling.is_none());
    assert_eq!(shape.declarations.len(), 30);
    assert_eq!(shape.root.fields.len(), 2);
    assert!(
        shape
            .declarations
            .iter()
            .all(|declaration| declaration.fields.len() == 2)
    );
    let leaf = shape
        .declarations
        .iter()
        .find(|declaration| declaration.name == "Node30")
        .ok_or("leaf shape missing")?;
    let mut identities = [record_member_identity("left"), record_member_identity("right")];
    identities.sort_unstable();
    let expected = format!(
        "record<{}:true:required:i64,{}:true:required:i64>",
        hex::encode(identities[0]),
        hex::encode(identities[1])
    );
    assert_eq!(leaf.spelling.as_deref(), Some(expected.as_str()));

    // Close a generic recursive declaration independently of the already exhausted root.
    let leaf = module
        .nominal_declarations
        .get_mut(30)
        .ok_or("leaf declaration missing")?;
    leaf.type_parameters = vec!["T".into()];
    leaf.type_parameter_count = 1;
    let parameter = IncanType::TypeVar("T".into());
    let recursive = generic(carrier_key(&identity("Node30"))?, vec![parameter.clone()]);
    leaf.field_types = vec![parameter, generic("Option".into(), vec![recursive])];
    let constructors = constructor_index(&module.nominal_declarations);
    let closed = generic(
        carrier_key(&identity("Node30"))?,
        vec![IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Int)],
    );
    let shape = stored_shape(&module, &constructors, &closed)?;
    let mut fields = [
        (record_member_identity("left"), "required:i64"),
        (record_member_identity("right"), "none:option<backref<1>>"),
    ];
    fields.sort_unstable_by_key(|(identity, _)| *identity);
    let expected = format!(
        "record<{}:true:{},{}:true:{}>",
        hex::encode(fields[0].0),
        fields[0].1,
        hex::encode(fields[1].0),
        fields[1].1
    );
    assert_eq!(shape.root.spelling.as_deref(), Some(expected.as_str()));
    assert!(shape.declarations.is_empty());
    bounded_reference_selector()?;
    Ok(())
}

/// Reference spellings share their bound with transparent newtypes, whose repeated tuples can also expand.
fn bounded_reference_selector() -> Result<(), String> {
    use crate::stored_types::stored_type_with_budget;
    use incan_lang::lang::stdlib::{self, stored_value as slots};
    let mut module = BodyIrModule::declarations_only("app".into());
    for level in 0..=30 {
        let name = format!("Inner{level}");
        let mut owner = identity(&name);
        owner.kind = SemanticSourceTargetKind::Newtype;
        let mut declaration = nominal(owner.clone(), &name, &[(&carrier_key(&owner)?, &owner)]);
        let child = if level == 30 {
            IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Int)
        } else {
            let mut next = identity(&format!("Inner{}", level + 1));
            next.kind = SemanticSourceTargetKind::Newtype;
            IncanType::Named(carrier_key(&next)?)
        };
        declaration.field_types = vec![IncanType::Tuple(vec![child.clone(), child])];
        module.nominal_declarations.push(declaration);
    }
    let package = stdlib::find_namespace(stdlib::STDLIB_DB)
        .and_then(|namespace| namespace.package)
        .ok_or("standard database package missing")?;
    let owner = CanonicalSymbolId {
        origin: SymbolOrigin::Package {
            library: package.into(),
            module_path: slots::DB_REFERENCE_MODULE.iter().map(|part| (*part).into()).collect(),
        },
        ..identity(slots::RETAINING_REVISION)
    };
    let reference_key = carrier_key(&owner)?;
    let mut reference = nominal(owner.clone(), slots::RETAINING_REVISION, &[(&reference_key, &owner)]);
    reference.type_parameters = vec!["T".into()];
    reference.type_parameter_count = 1;
    module.nominal_declarations.push(reference);
    let constructors = constructor_index(&module.nominal_declarations);
    let mut inner = identity("Inner0");
    inner.kind = SemanticSourceTargetKind::Newtype;
    let target = generic(reference_key.clone(), vec![IncanType::Named(carrier_key(&inner)?)]);
    let mut remaining = 64;
    assert!(stored_type_with_budget(&module, &constructors, &target, &mut remaining).is_err());
    let scalar = generic(
        reference_key,
        vec![IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Int)],
    );
    let mut remaining = 8;
    assert_eq!(
        stored_type_with_budget(&module, &constructors, &scalar, &mut remaining)
            .map_err(|_| "small reference missing")?,
        "ref<i64>"
    );
    assert_eq!(remaining, 0);
    Ok(())
}
