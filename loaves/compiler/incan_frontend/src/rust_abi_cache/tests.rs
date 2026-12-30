use crate::loaf_index::LoafIndex;
use crate::test_rows::{MutRow, run_mut_rows};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use incan_lang::interop::{
    RustAssociatedTypeBinding, RustImplTemplate, RustImplementedTrait, RustItemKind, RustItemMetadata, RustModuleChild,
    RustModuleChildKind, RustModuleInfo, RustTypeInfo, RustVisibility,
};

use super::{
    LibraryDeclarationKey, LibraryDeclarationKind, NativeDeclaration, NativeFacts, NoAdmittedSets,
    RUST_ABI_CACHE_VERSION, RustAbiCache, RustAbiCacheError,
};

/// A re-export published for one crate reads its definition and the type names in the sets the unit admitted.
#[test]
fn a_reexport_reads_its_definition_in_the_admitted_sets() -> Result<(), String> {
    let path = "provider::VALUE".to_owned();
    let key = LibraryDeclarationKey {
        kind: LibraryDeclarationKind::Const,
        identity: path.clone(),
    };
    let mut facts = NativeFacts::from([(
        path.clone(),
        RustItemMetadata {
            canonical_path: path.clone(),
            definition_path: None,
            visibility: RustVisibility::Public,
            kind: RustItemKind::Constant {
                type_display: "i64".to_owned(),
            },
        },
    )]);
    facts.declarations.insert(
        path.clone(),
        NativeDeclaration {
            definition: key.clone(),
            defining_library: "provider".to_owned(),
            alias: None,
            exporting_library: None,
            signature_digest: None,
            body_digest: None,
            references: Vec::new(),
            fields: Vec::new(),
        },
    );
    assert!(
        RustAbiCache::from_facts("provider", &facts)?
            .get(&path, &NoAdmittedSets)?
            .is_some()
    );

    let alias = "facade::VALUE".to_owned();
    let mut exported = facts.items.get(&path).ok_or("missing checked constant")?.clone();
    exported.canonical_path = alias.clone();
    exported.definition_path = Some(path.clone());
    facts.items.insert(alias.clone(), exported.clone());
    let mut declaration = facts
        .declarations
        .get(&path)
        .ok_or("missing native definition")?
        .clone();
    declaration.alias = Some(LibraryDeclarationKey {
        kind: LibraryDeclarationKind::Alias,
        identity: alias.clone(),
    });
    declaration.exporting_library = Some("facade".into());
    facts.declarations.insert(alias.clone(), declaration.clone());
    let type_identity = super::RustTypeIdentity {
        crate_id: u64::MAX,
        local_id: u64::MAX - 1,
    };
    facts
        .type_names
        .definitions
        .insert("provider::Type".into(), type_identity);
    facts.type_names.roots.insert(
        "facade".into(),
        super::RustPublicRoot {
            crate_id: 12,
            paths: BTreeMap::from([(type_identity, "Type".into())]),
        },
    );
    let scratch = tempfile::tempdir().map_err(|error| error.to_string())?;
    let publications = scratch.path().join("native-records");
    crate::library_manifest::write_rust_library_records(&publications, &BTreeSet::from(["facade".into()]), &facts)
        .map_err(|error| error.to_string())?;
    let library = Arc::new(RustAbiCache::open(&publications.join("facade/facade.incnlib"))?);
    assert!(library.publishes_library("facade"));
    assert!(!library.publishes_library("provider"));
    let provider = Arc::new(RustAbiCache::open(&publications.join("provider/provider.incnlib"))?);
    // The re-export's definition, and the type names, are read in the sets the unit admitted, never beside them.
    let sets = vec![Arc::clone(&library), Arc::clone(&provider)];
    let facade_names = library
        .type_names(&sets)?
        .ok_or("missing native names in the re-exporting crate")?;
    let provider_names = provider
        .type_names(&sets)?
        .ok_or("missing native names in the defining crate")?;
    assert!(std::ptr::eq(facade_names, provider_names));
    assert_eq!(facade_names.definitions.get("provider::Type"), Some(&type_identity));
    // Without the defining set, the re-export is not answered here and is left for extraction.
    assert!(library.get_with_origin(&alias, &NoAdmittedSets)?.is_none());
    let lookup = library
        .get_with_origin(&alias, &sets)?
        .ok_or("published Rust alias disappeared")?;
    assert_eq!(lookup.item, exported);
    declaration.signature_digest = Some(declaration.digest_signature(true, &exported.kind)?);
    assert_eq!(lookup.declaration, Some(declaration));

    check_authored_alias_record(facts, key)
}

/// The authored alias names the same native constant definition the checked reader selected.
fn check_authored_alias_record(facts: NativeFacts, key: LibraryDeclarationKey) -> Result<(), String> {
    use crate::library_manifest::{AliasExport, LibraryManifest, LibraryRustAbi, RUST_ABI_SCHEMA_VERSION};
    let mut loaf = LibraryManifest::new("authored", "0.1.0");
    loaf.exports.aliases.push(AliasExport {
        name: "VALUE".into(),
        target_path: vec!["rust".into(), "provider".into(), "VALUE".into()],
        projected_function: None,
        projected_type: None,
    });
    loaf.rust_abi = Some(LibraryRustAbi {
        schema_version: RUST_ABI_SCHEMA_VERSION,
        items: facts.items.into_values().collect(),
        cache_digest: None,
        binding_paths: Default::default(),
        declarations: facts.declarations,
    });
    let records = loaf.compiler_records("authored").map_err(|error| error.to_string())?;
    let row = records
        .records
        .iter()
        .find(|row| row.family.as_str() == "alias")
        .ok_or("missing authored alias")?;
    let authored = LibraryDeclarationKey {
        kind: LibraryDeclarationKind::Alias,
        identity: "authored::VALUE".into(),
    };
    let row = internal_models_native::library_declaration_rows::decode_library_declaration(&authored, &row.value)?;
    assert_eq!(row.references, [key]);
    assert_eq!(row.language, "incan");
    Ok(())
}

/// A module item whose children repeat the same names, as crate facts do.
fn module(path: &str, children: usize) -> RustItemMetadata {
    RustItemMetadata {
        canonical_path: path.to_owned(),
        definition_path: Some(format!("{path}::inner")),
        visibility: RustVisibility::Public,
        kind: RustItemKind::Module(RustModuleInfo {
            children: (0..children)
                .map(|child| RustModuleChild {
                    name: format!("child_{}", child % 7),
                    kind_hint: RustModuleChildKind::Function,
                })
                .collect(),
        }),
    }
}

/// A type item carrying deliberately large trait facts that an alias-only read must skip.
fn type_item(path: &str, alias_target: Option<&str>, implementations: usize) -> RustItemMetadata {
    RustItemMetadata {
        canonical_path: path.to_owned(),
        definition_path: None,
        visibility: RustVisibility::Public,
        kind: RustItemKind::Type(RustTypeInfo {
            type_params: vec!["T".to_owned()],
            alias_target: alias_target.map(str::to_owned),
            implemented_traits: (0..implementations)
                .map(|index| RustImplTemplate {
                    definition: None,
                    predicate_evidence: None,
                    path: format!("demo::Trait{index}"),
                    mutable_reference: false,
                    self_type: format!("{path}<T>"),
                    type_params: vec!["T".to_owned()],
                    const_params: Vec::new(),
                    type_arguments: vec!["T".to_owned()],
                    bounds: Vec::new(),
                    associated_type_bindings: vec![RustAssociatedTypeBinding {
                        name: "Output".to_owned(),
                        value_path: "T".to_owned(),
                    }],
                })
                .map(Into::into)
                .collect(),
            ..RustTypeInfo::default()
        }),
    }
}

/// Enough items to span several record blocks.
fn items() -> BTreeMap<String, RustItemMetadata> {
    (0..3000)
        .map(|item| {
            let path = format!("demo::module_{item:04}");
            (path.clone(), module(&path, 40))
        })
        .collect()
}

#[test]
fn a_type_alias_lookup_answers_from_its_alias_payload() -> Result<(), String> {
    let alias_path = "demo::Result";
    let nominal_path = "demo::Container";
    let items = BTreeMap::from([
        (
            alias_path.to_owned(),
            type_item(alias_path, Some("core::result::Result<T, std::io::Error>"), 10_000),
        ),
        (nominal_path.to_owned(), type_item(nominal_path, None, 10_000)),
    ]);
    let cache = RustAbiCache::from_facts("demo", &NativeFacts::from(items))?;

    let alias = cache
        .get_type_alias(alias_path, &NoAdmittedSets)?
        .ok_or_else(|| "the cache omitted its alias item".to_owned())?
        .into_alias()
        .ok_or_else(|| "the type alias was classified as another item".to_owned())?;

    assert_eq!(alias.type_params, ["T"]);
    assert_eq!(alias.target, "core::result::Result<T, std::io::Error>");
    let nominal = cache
        .get_type_alias(nominal_path, &NoAdmittedSets)?
        .ok_or_else(|| "the cache omitted its nominal item".to_owned())?;
    assert_eq!(nominal, super::RustTypeAliasLookup::NotAlias);
    assert!(cache.get(nominal_path, &NoAdmittedSets)?.is_some());
    let object_path = "dyn demo::Owner";
    let mut facts = NativeFacts::from([
        (alias_path.to_owned(), type_item(alias_path, Some(&alias.target), 2)),
        (nominal_path.to_owned(), type_item(nominal_path, None, 2)),
        (object_path.to_owned(), type_item(object_path, None, 0)),
    ]);
    let alias_item = facts.items.get_mut(alias_path).ok_or("missing alias fixture")?;
    let RustItemKind::Type(info) = &mut alias_item.kind else {
        return Err("expected an alias type fixture".into());
    };
    info.implemented_traits[0].make_mut().definition = Some("demo::baked-implementation".to_owned());
    let stored = super::NativeStoredField {
        field: incan_lang::interop::metadata::RustStoredField {
            variant: Some("Payload".into()),
            name: "secret".into(),
            type_display: "demo::Container<T>".into(),
            visibility: RustVisibility::Restricted,
        },
        type_records: vec![LibraryDeclarationKey {
            kind: LibraryDeclarationKind::Class,
            identity: nominal_path.into(),
        }],
    };
    for (path, kind) in [
        (alias_path, LibraryDeclarationKind::TypeAlias),
        (nominal_path, LibraryDeclarationKind::Class),
    ] {
        facts.declarations.insert(
            path.into(),
            NativeDeclaration {
                definition: LibraryDeclarationKey {
                    kind,
                    identity: path.into(),
                },
                defining_library: "demo".into(),
                exporting_library: None,
                alias: None,
                signature_digest: None,
                body_digest: None,
                references: Vec::new(),
                fields: if path == nominal_path {
                    vec![stored.clone()]
                } else {
                    Vec::new()
                },
            },
        );
    }
    let temporary = tempfile::tempdir().map_err(|error| error.to_string())?;
    let output = temporary.path().join("libraries");
    let libraries = BTreeSet::from(["demo".into()]);
    crate::library_manifest::write_rust_library_records(&output, &libraries, &facts)
        .map_err(|error| error.to_string())?;
    let native = Arc::new(RustAbiCache::open(&output.join("demo/demo.incnlib"))?);
    // The implementations a fixture names by content are published as the crate `synthetic`'s, which the unit admits.
    let synthetic = Arc::new(RustAbiCache::open(&output.join("synthetic/synthetic.incnlib"))?);
    let sets = vec![Arc::clone(&native), synthetic];
    assert_eq!(
        native
            .get_type_alias(alias_path, &sets)?
            .and_then(super::RustTypeAliasLookup::into_alias),
        Some(alias)
    );
    assert_eq!(native.get_type_alias(nominal_path, &sets)?, Some(nominal));
    let selected_storage = native
        .get_with_origin(nominal_path, &sets)?
        .and_then(|lookup| lookup.declaration)
        .ok_or("the native nominal declaration was not selected")?;
    assert_eq!(selected_storage.fields, vec![stored]);
    assert_eq!(native.get(alias_path, &sets)?.as_ref(), facts.items.get(alias_path));
    assert_eq!(native.get(object_path, &sets)?.as_ref(), facts.items.get(object_path));
    let bounded = RustAbiCache::from_facts("demo", &facts)?;
    assert_eq!(
        bounded.get(alias_path, &NoAdmittedSets)?.as_ref(),
        facts.items.get(alias_path)
    );
    let alias_item = facts.items.get_mut(alias_path).ok_or("missing alias fixture")?;
    let original = serde_json::to_vec(&alias_item).map_err(|error| error.to_string())?;
    let RustItemKind::Type(info) = &mut alias_item.kind else {
        return Err("expected an alias type fixture".into());
    };
    info.implemented_traits[0].make_mut().definition = Some("demo::rebaked-implementation".to_owned());
    assert_eq!(
        serde_json::to_vec(alias_item).map_err(|error| error.to_string())?,
        original
    );
    Ok(())
}

/// A mixed Loaf resolves re-exports and exact implementation spellings from its own records, without sibling
/// publications. Two checked views of a template keep one implementation row and one spelling alias. Both
/// views keep their own spellings after the reader has memoized the selected rows.
#[test]
fn a_mixed_loaf_reads_its_reexports_from_its_own_records() -> Result<(), String> {
    use crate::library_manifest::{LibraryManifest, LibraryRustAbi, RUST_ABI_SCHEMA_VERSION, fact_set};
    let path = "demo::Shape";
    let carrier_path = "demo::Carrier";
    let alias = "facade::PublicShape";
    let definition = NativeDeclaration {
        definition: LibraryDeclarationKey {
            kind: LibraryDeclarationKind::Class,
            identity: path.to_owned(),
        },
        defining_library: "demo".into(),
        exporting_library: None,
        alias: None,
        references: Vec::new(),
        fields: Vec::new(),
        signature_digest: None,
        body_digest: None,
    };
    let exported = NativeDeclaration {
        exporting_library: Some("facade_native".into()),
        alias: Some(LibraryDeclarationKey {
            kind: LibraryDeclarationKind::Alias,
            identity: alias.to_owned(),
        }),
        ..definition.clone()
    };
    let mut reexport = type_item(alias, None, 0);
    reexport.definition_path = Some(path.to_owned());
    let mut shape = type_item(path, None, 1);
    let RustItemKind::Type(info) = &mut shape.kind else {
        return Err("expected a type fixture".into());
    };
    let template = info.implemented_traits.first_mut().ok_or("missing fixture template")?;
    let signature = template.make_mut();
    signature.definition = Some("demo::shared_implementation".into());
    signature.self_type = "&T".into();
    signature.path = "std::os::fd::AsFd".into();
    let mut alternate = template.clone();
    alternate.make_mut().path = "rustix::fd::AsFd".into();
    let signature = definition.digest_signature(true, &shape.kind)?;
    let mut carrier = type_item(carrier_path, None, 0);
    let RustItemKind::Type(info) = &mut carrier.kind else {
        return Err("expected a type fixture".into());
    };
    info.implemented_traits.push(alternate);
    let carrier_declaration = NativeDeclaration {
        definition: LibraryDeclarationKey {
            kind: LibraryDeclarationKind::Class,
            identity: carrier_path.into(),
        },
        ..definition.clone()
    };
    let mut loaf = LibraryManifest::new("authored", "0.1.0");
    loaf.rust_abi = Some(LibraryRustAbi {
        schema_version: RUST_ABI_SCHEMA_VERSION,
        items: vec![shape, reexport, carrier],
        cache_digest: None,
        binding_paths: Default::default(),
        declarations: BTreeMap::from([
            (path.to_owned(), definition),
            (alias.to_owned(), exported),
            (carrier_path.to_owned(), carrier_declaration),
        ]),
    });
    let native = loaf.prepare_native_records().map_err(|error| error.to_string())?;
    check_mixed_publication_records(&native)?;
    let revision = loaf
        .rust_abi
        .as_ref()
        .and_then(|abi| abi.cache_digest.clone())
        .ok_or("the mixed Loaf has no native revision")?;
    let header = loaf.publication_header().map_err(|error| error.to_string())?;
    let facts = loaf
        .prepare_loaf_publication_facts(&header, None, None, None, native)
        .map_err(|error| error.to_string())?;
    let scratch = tempfile::tempdir().map_err(|error| error.to_string())?;
    let directory = scratch.path().join("authored");
    std::fs::create_dir(&directory).map_err(|error| error.to_string())?;
    let publication = directory.join("authored.incnlib");
    std::fs::write(publication.with_extension(fact_set::FACT_SET_EXTENSION), facts.records)
        .map_err(|error| error.to_string())?;
    std::fs::write(publication.with_extension("incnfacts"), facts.receipt).map_err(|error| error.to_string())?;
    std::fs::write(&publication, header).map_err(|error| error.to_string())?;
    let library = RustAbiCache::open_mixed(&publication, &revision)?;
    assert!(library.get(alias, &NoAdmittedSets)?.is_some());
    let expected_authority = Some(Some((
        "demo".to_owned(),
        LibraryDeclarationKey {
            kind: LibraryDeclarationKind::Class,
            identity: path.to_owned(),
        },
    )));
    assert_eq!(library.declaration_identity(path)?, expected_authority);
    assert_eq!(library.declaration_identity(alias)?, expected_authority);
    assert_eq!(library.declaration_identity("demo::Missing")?, None);
    for spelling in [path, alias] {
        let declaration = library
            .get_with_origin(spelling, &NoAdmittedSets)?
            .and_then(|lookup| lookup.declaration)
            .ok_or("missing published Rust declaration")?;
        assert_eq!(declaration.signature_digest, Some(signature));
    }
    let spellings = [(path, "std::os::fd::AsFd"), (carrier_path, "rustix::fd::AsFd")];
    for (spelling, expected) in spellings.into_iter().chain(spellings) {
        let item = library.get(spelling, &NoAdmittedSets)?.ok_or("missing checked type")?;
        let RustItemKind::Type(info) = item.kind else {
            return Err("expected a checked type".into());
        };
        assert_eq!(
            info.implemented_traits.first().map(|template| template.path.as_str()),
            Some(expected)
        );
    }

    check_shared_native_templates(library, path, alias, carrier_path)
}

/// Check that the mixed publication emits one definition and one versioned alternate spelling.
fn check_mixed_publication_records(
    native: &[crate::library_manifest::compiler_records::CompilerRecord],
) -> Result<(), String> {
    assert_eq!(
        native
            .iter()
            .filter(|row| row.family.as_str() == "trait-implementation")
            .count(),
        1,
    );
    assert_eq!(native.iter().filter(|row| row.family.as_str() == "alias").count(), 2);
    let spelling = native
        .iter()
        .find(|row| row.name.starts_with("demo::shared_implementation#spelling-2:"))
        .ok_or("missing versioned implementation spelling")?;
    let key = LibraryDeclarationKey {
        kind: LibraryDeclarationKind::Alias,
        identity: spelling.name.clone(),
    };
    let spelling = internal_models_native::library_declaration_rows::decode_library_declaration(&key, &spelling.value)?;
    let changes = internal_models_native::library_trait_implementation::decode_spellings(&spelling.signature)?;
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].1, "std::os::fd::AsFd");
    Ok(())
}

/// Share a projected implementation through its exact reader until the unit releases its checking facts.
fn check_shared_native_templates(
    library: RustAbiCache,
    path: &str,
    alias: &str,
    carrier_path: &str,
) -> Result<(), String> {
    use super::{CheckedImplementations, RustSignatureView};

    let library = Arc::new(library);
    let select = |name: &str| (name == "std::os::fd::AsFd").then(|| "facade::AsFd".to_owned());
    let mut implementations = CheckedImplementations::default();
    let view = RustSignatureView::Witness(implementations.for_reader(&library));
    for spelling in [path, alias] {
        let lookup = library
            .get_projected(spelling, Some(&select), view, &NoAdmittedSets)?
            .ok_or("missing projected type")?;
        let (RustItemKind::Type(projected), Some(RustItemKind::Type(defining))) =
            (lookup.item.kind, lookup.defining_kind)
        else {
            return Err("a projected template must retain its defining type".into());
        };
        assert_eq!(projected.implemented_traits[0].path, "facade::AsFd");
        assert_eq!(defining.implemented_traits[0].path, "std::os::fd::AsFd");
    }

    let mut index = LoafIndex::default();
    index.add_rust_abi_cache(library);
    let shape = checked_implementation(&index, path)?;
    let reexport = checked_implementation(&index, alias)?;
    let carrier = checked_implementation(&index, carrier_path)?;
    assert!(std::ptr::eq(&*shape, &*reexport));
    assert_eq!(shape.path, "std::os::fd::AsFd");
    assert_eq!(carrier.path, "rustix::fd::AsFd");
    assert!(!std::ptr::eq(&*shape, &*carrier));
    index.release_resolved_rust_items();
    let restored = checked_implementation(&index, path)?;
    assert_eq!(shape, restored);
    assert!(!std::ptr::eq(&*shape, &*restored));
    Ok(())
}

/// Read a type's first projected implementation while keeping its checked allocation.
fn checked_implementation(index: &LoafIndex, path: &str) -> Result<RustImplementedTrait, String> {
    let item = index.rust_abi_item(path).ok_or("missing checked Rust item")?;
    let RustItemKind::Type(info) = &item.kind else {
        return Err("expected a checked type".into());
    };
    info.implemented_traits
        .first()
        .cloned()
        .ok_or("missing implementation".into())
}

/// A template warmed by a different selector must still report its projected names.
#[test]
fn rust_witness_projection_survives_a_shared_template_hit() -> Result<(), Box<dyn std::error::Error>> {
    use super::{CheckedImplementations, RustSignatureView};

    let paths = ["demo::First", "demo::Second"];
    let mut facts = NativeFacts::new();
    for path in paths {
        let mut item = type_item(path, None, 1);
        let RustItemKind::Type(info) = &mut item.kind else {
            return Err("expected a class fixture".into());
        };
        let template = info.implemented_traits.first_mut().ok_or("missing fixture template")?;
        let signature = template.make_mut();
        signature.definition = Some("demo::shared_implementation".into());
        signature.path = "demo::Original".into();
        signature.self_type = "&T".into();
        facts.items.insert(path.to_owned(), item);
        facts.declarations.insert(
            path.to_owned(),
            NativeDeclaration {
                definition: LibraryDeclarationKey {
                    kind: LibraryDeclarationKind::Class,
                    identity: path.to_owned(),
                },
                defining_library: "demo".into(),
                exporting_library: None,
                alias: None,
                references: Vec::new(),
                signature_digest: None,
                body_digest: None,
                fields: Vec::new(),
            },
        );
    }

    let cache = Arc::new(RustAbiCache::from_facts("demo", &facts)?);
    let select = |name: &str| (name == "demo::Original").then(|| "facade::Public".to_owned());
    let mut implementations = CheckedImplementations::default();
    let view = RustSignatureView::Witness(implementations.for_reader(&cache));
    for path in paths {
        let found = cache
            .get_projected(path, Some(&select), view, &NoAdmittedSets)?
            .ok_or("the declared test selector is missing")?;
        assert_eq!(
            found.defining_kind,
            facts.items.get(path).map(|item| item.kind.clone()),
            "{path} must retain the defining form alongside the projected implementation"
        );
        let RustItemKind::Type(info) = found.item.kind else {
            return Err("expected a checked class".into());
        };
        assert_eq!(info.implemented_traits[0].path, "facade::Public");
    }
    Ok(())
}

/// A re-export names the same declaration as its defining library without restoring the full metadata item.
#[test]
fn native_layout_identity_follows_the_definition_row() -> Result<(), RustAbiCacheError> {
    let path = "demo::Shape";
    let alias = "facade::PublicShape";
    let key = LibraryDeclarationKey {
        kind: LibraryDeclarationKind::Class,
        identity: path.to_owned(),
    };
    let definition = NativeDeclaration {
        definition: key.clone(),
        defining_library: "demo".into(),
        exporting_library: None,
        alias: None,
        references: Vec::new(),
        fields: Vec::new(),
        signature_digest: None,
        body_digest: None,
    };
    let exported = NativeDeclaration {
        exporting_library: Some("facade".into()),
        alias: Some(LibraryDeclarationKey {
            kind: LibraryDeclarationKind::Alias,
            identity: alias.to_owned(),
        }),
        ..definition.clone()
    };
    let facts = NativeFacts {
        items: BTreeMap::from([
            (path.to_owned(), type_item(path, None, 10_000)),
            (alias.to_owned(), type_item(alias, None, 0)),
            ("demo::Projection".into(), type_item("demo::Projection", None, 0)),
        ]),
        declarations: BTreeMap::from([(path.to_owned(), definition), (alias.to_owned(), exported)]),
        type_names: super::RustTypeNames::default(),
        forwards: BTreeMap::new(),
        producer: None,
    };
    let cache = RustAbiCache::from_facts("demo", &facts)?;
    let selected = Some(Some(("demo".to_owned(), key)));
    assert_eq!(cache.declaration_identity(path)?, selected);
    assert_eq!(cache.declaration_identity(alias)?, selected);
    assert_eq!(cache.declaration_identity("demo::Projection")?, Some(None));
    assert_eq!(cache.declaration_identity("demo::Missing")?, None);
    let mut index = LoafIndex::default();
    index.add_rust_abi_cache(Arc::new(cache));
    let definition = checked_implementation(&index, path).map_err(RustAbiCacheError::Record)?;
    let alias = checked_implementation(&index, alias).map_err(RustAbiCacheError::Record)?;
    assert!(std::ptr::eq(&*definition, &*alias));
    Ok(())
}

#[test]
fn abi_items_cases() {
    run_mut_rows(ABI_ITEMS_CASES, items);
}

/// A library manifest with inline Rust facts carries the old boolean independently of its indexed cache version.
#[test]
fn legacy_inline_rust_sizes_remain_known() -> Result<(), serde_json::Error> {
    use incan_lang::interop::metadata::RustSizeEvidence;
    for sized in [true, false] {
        let mut legacy = serde_json::to_value(RustTypeInfo::default())?;
        legacy["native_sized"] = serde_json::Value::Bool(sized);
        let info: RustTypeInfo = serde_json::from_value(legacy)?;
        assert_eq!(info.native_sized, Some(RustSizeEvidence::Known(sized)));
    }
    Ok(())
}

const ABI_ITEMS_CASES: &[MutRow<BTreeMap<String, RustItemMetadata>, String>] = &[
    MutRow {
        name: "a_publication_round_trips_its_items",
        check: |items| {
            let cache = RustAbiCache::from_facts("demo", &NativeFacts::from(items.clone()))?;
            assert_eq!(cache.len(), items.len());
            assert_eq!(
                cache.get("demo::module_1500", &NoAdmittedSets)?,
                items.get("demo::module_1500").cloned()
            );
            assert_eq!(cache.get("demo::absent", &NoAdmittedSets)?, None);
            assert!(cache.publishes_library("demo"));
            assert_eq!(cache.into_items(&NoAdmittedSets)?, items);
            Ok(())
        },
    },
    MutRow {
        name: "a_file_backed_publication_reads_records_on_demand",
        check: |items| {
            let directory = std::env::temp_dir().join(format!("incan-abi-cache-test-{}", std::process::id()));
            std::fs::create_dir_all(&directory).map_err(|error| {
                format!(
                    "cannot create test ABI cache directory {}: {error}",
                    directory.display()
                )
            })?;
            let marker = directory.join("demo.incnlib");
            crate::library_manifest::write_rust_fact_set(&marker, "demo", &NativeFacts::from(items.clone()))
                .map_err(|error| format!("cannot write test Rust facts {}: {error}", marker.display()))?;
            let path = marker.with_extension("incnrecords");
            let cache = RustAbiCache::open(&marker)?;
            for probe in ["demo::module_0000", "demo::module_2999", "demo::module_0001"] {
                assert_eq!(cache.get(probe, &NoAdmittedSets)?, items.get(probe).cloned());
            }
            let changed_cache = RustAbiCache::open(&marker)?;
            std::fs::write(&path, b"changed")
                .map_err(|error| format!("cannot replace test ABI cache {}: {error}", path.display()))?;
            let changed = changed_cache
                .get("demo::module_0000", &NoAdmittedSets)
                .err()
                .ok_or_else(|| "a changed file-backed cache was accepted".to_owned())?
                .to_string();
            if !changed.contains("read") || !changed.contains(&path.display().to_string()) {
                return Err(format!("changed ABI cache error lacks operation or path: {changed}"));
            }
            std::fs::remove_dir_all(&directory).map_err(|error| {
                format!(
                    "cannot remove test ABI cache directory {}: {error}",
                    directory.display()
                )
            })?;
            Ok(())
        },
    },
];

#[test]
fn a_graphs_fact_set_file_names_the_layout_it_holds() {
    // A toolchain looks only for the file of the layout it reads: an earlier one finds none and extracts.
    let set = super::graph_fact_set(std::path::Path::new("published/numbers.incngraph"));
    assert_eq!(
        set,
        std::path::Path::new(&format!("published/numbers.incngraph.{RUST_ABI_CACHE_VERSION}.incnlib"))
    );
}
