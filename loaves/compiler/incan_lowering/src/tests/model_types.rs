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
use crate::enum_instances::EnumLayouts;
use crate::layout_types::native_source_type;
use crate::library_model_arguments::library_model_arguments;
use crate::models::model_type;
use crate::native_type_identity::{
    argument_identities, argument_identity_index, argument_sources, constructor_index, declaration_rows_read,
    extend_argument_sources, extend_enum_index,
};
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
            let mut authority = BodyIrModule::declarations_only("app".into());
            authority.nominal_declarations = declarations;
            let inventory = argument_identity_index(&authority)?;
            let shared = rust_item_identity("std::rc::Rc").ok_or("no Rc item identity")?;
            let template = native_opaque_nominal(&shared, 1).ok_or("no Rc template")?;
            let closed = |argument: &str| -> Result<NominalDeclaration, String> {
                let arguments = vec![IncanType::Named(argument.to_owned())];
                close_layout(&NominalInstance {
                    declaration: template.clone(),
                    argument_identities: argument_identities(&inventory, &arguments),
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
            source_layout_argument_bindings(&packet)?;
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
            let mut enums = EnumLayouts::of_module(&module)?;
            let retained = specialize_nominals_with_instances(
                &templates,
                &mut module,
                &mut enums,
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
            constructed_native_field_carriers(false)?;
            constructed_native_field_carriers(true)?;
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

/// A constructed Rust value needs its public field's borrowed payload layout even when `None` names no local type.
/// Merely holding the same native value must keep its unread fields opaque.
fn constructed_native_field_carriers(generic_owner: bool) -> Result<(), String> {
    use incan_semantics_core::body_ir::{
        AggregateKind, ArgumentBinding, ArgumentElement, Block, Constant, ConstructorTarget, LocalDecl, LocalId,
        LocalOrigin, Operand, Place, Rvalue, ScopeId, Statement, StatementKind,
    };

    let wrapper = rust_item_identity("native::Wrapper").ok_or("no native wrapper identity")?;
    let owner = rust_item_identity("native::Inputs").ok_or("no native inputs identity")?;
    let int = IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Int);
    let element = if generic_owner {
        IncanType::TypeVar("T0".into())
    } else {
        int.clone()
    };
    let slice = generic("[]".into(), vec![element]);
    let borrowed = IncanType::Tuple(vec![
        IncanType::Ref(Box::new(slice.clone())),
        IncanType::Ref(Box::new(generic("native::Wrapper".into(), vec![slice]))),
    ]);
    let field = generic("Option".into(), vec![borrowed]);
    let mut inputs = native_opaque_nominal(&owner, usize::from(generic_owner)).ok_or("no native inputs")?;
    inputs.fields = vec!["encoded".into()];
    inputs.field_types = vec![field.clone()];
    inputs.field_public = vec![true];
    let mut module = BodyIrModule::declarations_only("app".into());
    module.nominal_declarations = vec![inputs, native_opaque_nominal(&wrapper, 1).ok_or("no native wrapper")?];
    let mut idle = module.clone();
    let templates = constructor_index(&idle.nominal_declarations);
    let mut enums = EnumLayouts::of_module(&idle)?;
    assert!(
        specialize_nominals_with_instances(
            &templates,
            &mut idle,
            &mut enums,
            &mut BTreeMap::new(),
            &RecordedLayouts::default(),
        )?
        .is_empty(),
        "unread native internals demanded layouts"
    );

    let mut body = super::bodies::empty_body("main");
    body.canonical = Some(CanonicalSymbolId {
        kind: SemanticSourceTargetKind::Function,
        ..identity("main")
    });
    body.locals.push(LocalDecl {
        id: LocalId(0),
        name: None,
        identity: None,
        ty: if generic_owner {
            generic("native::Inputs".into(), vec![int.clone()])
        } else {
            IncanType::Named("native::Inputs".into())
        },
        inferred_loan: false,
        origin: LocalOrigin::Temporary,
        scope: ScopeId(0),
        span: body.span,
    });
    body.block = Block {
        scope: ScopeId(0),
        stmts: vec![Statement {
            span: body.span,
            kind: StatementKind::Assign {
                place: Place::from_local(LocalId(0)),
                rvalue: Rvalue::Aggregate(
                    AggregateKind::Constructor(Box::new(ConstructorTarget {
                        name: "native::Inputs".into(),
                        canonical: Some(owner),
                        direct_declaration_id: None,
                        canonical_field_layout: None,
                        binding: ArgumentBinding::resolved_positional(1),
                    })),
                    vec![ArgumentElement::One(Operand::Constant(Constant::None))],
                ),
            },
        }],
    }
    .into();
    let repeated = body.block.stmts[0].clone();
    std::sync::Arc::make_mut(&mut body.block).stmts.push(repeated);
    module.bodies.push(body);
    let field = if generic_owner {
        incan_semantics_core::substitute_type_parameters(&field, &["T0".into()], &[int]).map_err(str::to_owned)?
    } else {
        field
    };
    verify_constructed_field_discovery(module, &field)
}

/// A live construction and its retained statement-free declaration demand the same closed payload exactly once.
fn verify_constructed_field_discovery(mut module: BodyIrModule, field: &IncanType) -> Result<(), String> {
    let mut retained = module.clone();
    let facts = crate::namespace_nominal_frames(&retained);
    assert_eq!(facts.len(), 1);
    assert_eq!(
        facts[0].demands.carriers.len(),
        1,
        "repeated construction duplicated its field demand"
    );
    let mut recorded = RecordedLayouts::default();
    recorded.record_plan_frames("app", Vec::new(), facts, "test".into())?;
    retained.bodies = retained.bodies.iter().map(|body| body.declaration_view()).collect();
    let templates = constructor_index(&module.nominal_declarations);
    let mut enums = EnumLayouts::of_module(&module)?;
    let instances = specialize_nominals_with_instances(
        &templates,
        &mut module,
        &mut enums,
        &mut BTreeMap::new(),
        &RecordedLayouts::default(),
    )?;
    assert_eq!(
        instances
            .iter()
            .filter(|instance| instance.declaration.native_item == "native::Wrapper")
            .count(),
        1,
        "constructed field omitted its native payload"
    );
    let retained_templates = constructor_index(&retained.nominal_declarations);
    let mut enums = EnumLayouts::of_module(&retained)?;
    let _ = specialize_nominals_with_instances(
        &retained_templates,
        &mut retained,
        &mut enums,
        &mut BTreeMap::new(),
        &recorded,
    )?;
    assert_eq!(module.nominal_declarations, retained.nominal_declarations);
    let constructors = constructor_index(&module.nominal_declarations);
    let mut intrinsics = Vec::new();
    retain_carrier(&constructors, &module, &mut intrinsics, field, "src/main.incn")?;
    assert_eq!(intrinsics.len(), 1);
    let PlanType::Tuple(elements) = &intrinsics[0].variants[1].fields[0] else {
        return Err("borrowed tuple payload was not retained".into());
    };
    assert_eq!(elements.len(), 2);
    assert!(matches!(
        incan_mir_plan_native::tuple_element_type(&elements[0]),
        PlanType::SliceRef(_)
    ));
    assert!(matches!(
        incan_mir_plan_native::tuple_element_type(&elements[1]),
        PlanType::ModelRef(..)
    ));
    Ok(())
}

/// A source template's deferred field default, whose local and parameter type close over the application argument.
fn source_default_frame(owner: &CanonicalSymbolId, ty: &IncanType) -> incan_semantics_core::body_ir::Body {
    use incan_semantics_core::body_ir::{
        CallableParam, CallableParamDefault, Constant, DefaultComputation, LocalDecl, LocalId, LocalOrigin, Operand,
        ScopeId,
    };
    use incan_semantics_core::{IncanCallableParamKind, IncanInputAccess};

    let mut frame = super::bodies::empty_body("SourceStep");
    frame.canonical = Some(owner.clone());
    frame.locals.push(LocalDecl {
        id: LocalId(0),
        name: Some("value".into()),
        identity: None,
        ty: ty.clone(),
        inferred_loan: false,
        origin: LocalOrigin::Parameter,
        scope: ScopeId(0),
        span: frame.span,
    });
    frame.params.push(CallableParam {
        local: LocalId(0),
        name: "value".into(),
        ty: ty.clone(),
        kind: IncanCallableParamKind::Normal,
        span: frame.span,
        default: CallableParamDefault::Source(Box::new(DefaultComputation {
            span: frame.span,
            stmts: Vec::new(),
            result: Operand::Constant(Constant::None),
        })),
        mutable: false,
        native_owned: false,
        native_vector: false,
        input_access: IncanInputAccess::Inferred,
    });
    frame.param_locals.push(LocalId(0));
    frame
}

/// The production nominal worklist binds source arguments introduced after a generic template was checked, including
/// the separate deferred-default frame. Moving the argument keeps meaning; a different declaration changes it.
fn source_layout_argument_bindings(argument: &CanonicalSymbolId) -> Result<(), String> {
    for (table, kind) in [
        ("nominal", SemanticSourceTargetKind::Model),
        ("nominal", SemanticSourceTargetKind::Class),
        ("nominal", SemanticSourceTargetKind::Newtype),
        ("enum", SemanticSourceTargetKind::Enum),
        ("fieldless", SemanticSourceTargetKind::Enum),
        ("value", SemanticSourceTargetKind::Enum),
        ("alias", SemanticSourceTargetKind::Model),
        ("alias", SemanticSourceTargetKind::Class),
        ("alias", SemanticSourceTargetKind::Newtype),
        ("alias", SemanticSourceTargetKind::Enum),
        ("alias", SemanticSourceTargetKind::Trait),
        ("trait", SemanticSourceTargetKind::Trait),
    ] {
        let owner = CanonicalSymbolId {
            kind,
            ..argument.clone()
        };
        for nesting in 0..6 {
            source_argument_binding_case(&owner, table, nesting)?;
        }
    }
    source_argument_evidence_refuses_guesses(argument)?;
    Ok(())
}

/// Missing and contradictory declaration evidence must never become argument authority.
fn source_argument_evidence_refuses_guesses(argument: &CanonicalSymbolId) -> Result<(), String> {
    let owner = CanonicalSymbolId {
        kind: SemanticSourceTargetKind::Enum,
        ..argument.clone()
    };
    let key = carrier_key(&owner)?;
    let arguments = [IncanType::Named(key.clone())];
    let mut module = BodyIrModule::declarations_only("app".into());
    assert!(argument_identities(&argument_identity_index(&module)?, &arguments).is_empty());
    module = source_argument_inventory(&owner, "enum")?;
    module.enum_declarations[0].named_type_identities = Arc::default();
    assert!(argument_identities(&argument_identity_index(&module)?, &arguments).is_empty());
    Arc::make_mut(&mut module.enum_declarations[0].named_type_identities).insert(key.clone(), identity("Wrong"));
    assert!(argument_identity_index(&module).is_err());
    module = source_argument_inventory(&owner, "enum")?;
    let mut constructors = constructor_index(&module.nominal_declarations);
    extend_argument_sources(&mut constructors, &module)?;
    let first = argument_sources(&constructors, &module)?;
    extend_argument_sources(&mut constructors, &module)?;
    assert!(Arc::ptr_eq(&first, &argument_sources(&constructors, &module)?));
    let later = CanonicalSymbolId {
        declaration_name: "Later".into(),
        ..owner.clone()
    };
    let later_module = source_argument_inventory(&later, "value")?;
    extend_argument_sources(&mut constructors, &later_module)?;
    let later_key = carrier_key(&later)?;
    assert!(!first.contains_key(&later_key));
    assert_eq!(argument_sources(&constructors, &module)?.get(&later_key), Some(&later));
    let mut conflicting = source_argument_inventory(&owner, "alias")?;
    let alias = conflicting
        .type_alias_declarations
        .get_mut(0)
        .ok_or("alias fixture missing")?;
    let mut changed = owner.clone();
    changed.declaration_span = HirSourceSpan::new(700, 800);
    Arc::make_mut(&mut alias.named_type_identities).insert(key.clone(), changed);
    module.type_alias_declarations = conflicting.type_alias_declarations;
    assert!(argument_identity_index(&module).is_err());
    let mut template = nominal(identity("SourceStep"), "SourceStep", &[(&key, &identity("Wrong"))]);
    template.type_parameters = vec!["T".into()];
    template.type_parameter_count = 1;
    module = source_argument_inventory(&owner, "enum")?;
    let inventory = argument_identity_index(&module)?;
    assert!(
        close_layout(&NominalInstance {
            declaration: template,
            arguments: Arc::from(arguments),
            ancestors: Vec::new(),
            argument_identities: argument_identities(&inventory, &[IncanType::Named(key)]),
        })
        .is_err()
    );
    Ok(())
}

/// Close plain and nested consumer arguments through the production worklist, never lending the producer a binding.
fn source_argument_binding_case(argument: &CanonicalSymbolId, table: &str, nesting: usize) -> Result<(), String> {
    let close = |argument: &CanonicalSymbolId| -> Result<NominalDeclaration, String> {
        let key = nominal_carrier_key(argument).unwrap_or_default();
        let owner = identity("SourceStep");
        let mut template = nominal(owner.clone(), "SourceStep", &[]);
        let pool = incan_semantics_core::body_ir::NominalBindingPool::default();
        let unrelated = identity("Unrelated");
        let base = Arc::new(pool.collect(std::iter::once(("Unrelated", &unrelated))));
        template.named_type_identities = Arc::new(incan_semantics_core::body_ir::IdentityScope::overlay(
            Arc::clone(&base),
            incan_semantics_core::body_ir::PooledBindings::default(),
            Default::default(),
        ));
        template.type_parameters = vec!["T".into()];
        template.type_parameter_count = 1;
        template.fields = vec!["value".into()];
        template.field_identities = vec![identity("value")];
        let field = generic("Option".into(), vec![IncanType::TypeVar("T".into())]);
        template.field_types = vec![field.clone()];
        template.has_field_defaults = true;
        let mut defaults = source_default_frame(&owner, &field);
        defaults.named_type_identities = Arc::clone(&template.named_type_identities);
        template.field_default_body = Some(Box::new(defaults));
        let mut holder = nominal(identity("Holder"), "Holder", &[]);
        holder.fields = vec!["step".into()];
        holder.field_identities = vec![identity("step")];
        let leaf = if key.is_empty() {
            IncanType::Trait(argument.clone().into())
        } else {
            IncanType::Named(key.clone())
        };
        let wrapper = identity("Wrapper");
        let wrapper_key = carrier_key(&wrapper)?;
        let applied = match nesting {
            0 => leaf,
            1 => generic("list".into(), vec![leaf]),
            2 => generic("dict".into(), vec![leaf.clone(), leaf]),
            3 => IncanType::Tuple(vec![leaf]),
            4 => generic("Option".into(), vec![leaf]),
            _ => generic(wrapper_key.clone(), vec![leaf]),
        };
        holder.field_types = vec![generic("SourceStep".into(), vec![applied])];
        let mut module = source_argument_inventory(argument, table)?;
        let mut wrapper = nominal(wrapper.clone(), &wrapper_key, &[(&wrapper_key, &wrapper)]);
        wrapper.type_parameters = vec!["U".into()];
        wrapper.type_parameter_count = 1;
        module.nominal_declarations.extend([holder, template, wrapper]);
        let constructors = constructor_index(&module.nominal_declarations);
        let mut enums = EnumLayouts::of_module(&module)?;
        let instances = specialize_nominals_with_instances(
            &constructors,
            &mut module,
            &mut enums,
            &mut BTreeMap::new(),
            &RecordedLayouts::default(),
        )?;
        let instance = instances
            .iter()
            .find(|instance| instance.declaration.canonical == owner)
            .ok_or("source application was not discovered")?;
        let closed = module
            .nominal_declarations
            .into_iter()
            .find(|declaration| declaration.canonical == owner)
            .ok_or("source application was not retained")?;
        model_layout_witness(&closed).map_err(|why| why.to_string())?;
        let expected = if key.is_empty() { None } else { Some(argument) };
        assert_eq!(instance.argument_identities.get(&key), expected);
        assert_eq!(closed.named_type_identities.get(&key), expected);
        let frame = closed
            .field_default_body
            .as_deref()
            .ok_or("source default frame was dropped")?;
        assert_eq!(frame.named_type_identities.get(&key), expected);
        let original = base.get("Unrelated").ok_or("pooled fixture omitted its base binding")?;
        for scope in [&closed.named_type_identities, &frame.named_type_identities] {
            assert!(
                std::ptr::eq(
                    scope.get("Unrelated").ok_or("specialization lost a base binding")?,
                    original
                ),
                "specialization copied an existing pooled binding payload"
            );
        }
        Ok(closed)
    };

    let first = close(argument)?;
    let witness = model_layout_witness(&first).map_err(|why| why.to_string())?;
    let mut unbound_layout = first.clone();
    unbound_layout.named_type_identities = Arc::default();
    assert!(
        argument.kind == SemanticSourceTargetKind::Trait || model_layout_witness(&unbound_layout).is_err(),
        "generated argument text became layout authority"
    );
    let mut unbound_default = first.clone();
    unbound_default
        .field_default_body
        .as_deref_mut()
        .ok_or("source default frame was dropped")?
        .named_type_identities = Arc::default();
    assert!(
        argument.kind == SemanticSourceTargetKind::Trait || model_layout_witness(&unbound_default).is_err(),
        "default locals lost their independent checked scope"
    );
    let mut moved = argument.clone();
    moved.declaration_span = HirSourceSpan::new(270, 440);
    assert_eq!(
        model_layout_witness(&close(&moved)?).map_err(|why| why.to_string())?,
        witness
    );
    let mut changed = argument.clone();
    changed.declaration_name = "AnotherPacket".into();
    assert_ne!(
        model_layout_witness(&close(&changed)?)
            .map_err(|why| why.to_string())?
            .0,
        witness.0
    );
    Ok(())
}

/// Each authenticated declaration inventory can provide an argument, including an alias whose target has no row.
fn source_argument_inventory(argument: &CanonicalSymbolId, table: &str) -> Result<BodyIrModule, String> {
    use incan_semantics_core::body_ir::{
        FieldlessEnumDeclaration, TypeAliasDeclaration, ValueEnumBacking, ValueEnumDeclaration,
    };
    let mut module = BodyIrModule::declarations_only("app".into());
    if argument.kind == SemanticSourceTargetKind::Trait {
        if table == "alias" {
            module.type_alias_declarations.push(TypeAliasDeclaration {
                canonical: identity("Alias"),
                ty: IncanType::Trait(argument.clone().into()),
                named_type_identities: Arc::default(),
            });
        } else {
            module.trait_declarations.push(argument.clone());
        }
        return Ok(module);
    }
    let key = carrier_key(argument)?;
    let direct = CompilerNodeId::declaration_span("app", 0, 10);
    match table {
        "nominal" => module
            .nominal_declarations
            .push(nominal(argument.clone(), "Packet", &[(&key, argument)])),
        "enum" => {
            let mut declaration = source_enum("Packet", Vec::new());
            declaration.canonical = argument.clone();
            Arc::make_mut(&mut declaration.named_type_identities).insert(key, argument.clone());
            module.enum_declarations.push(declaration);
        }
        "fieldless" => module.fieldless_enum_declarations.push(FieldlessEnumDeclaration {
            direct_declaration_id: direct,
            canonical: argument.clone(),
            name: "Packet".into(),
            variants: Vec::new(),
        }),
        "value" => module.value_enum_declarations.push(ValueEnumDeclaration {
            direct_declaration_id: direct,
            canonical: argument.clone(),
            name: "Packet".into(),
            backing: ValueEnumBacking::Int,
            variants: Vec::new(),
        }),
        "alias" => module.type_alias_declarations.push(TypeAliasDeclaration {
            canonical: identity("Alias"),
            ty: IncanType::Named(key.clone()),
            named_type_identities: nominal(argument.clone(), "Packet", &[(&key, argument)]).named_type_identities,
        }),
        _ => return Err("unknown argument authority fixture".into()),
    }
    Ok(module)
}
