//! The two digests of a Loaf's installed compiler records (RFC 179).

use super::{FactDigests, FactSetReceipt, RecordContentVerification, RecordFamily, sha256_hex};
use crate::api_metadata::{
    CHECKED_API_METADATA_SCHEMA_VERSION, CheckedApiMetadataPackage, CheckedApiPackageIdentity,
    collect_checked_api_metadata, materialize_checked_api_public_namespaces,
};
use crate::library_exports::collect_checked_public_exports;
use crate::library_manifest::LibraryManifest;
use crate::library_manifest::fact_set::{FACT_SET_EXTENSION, PublishedFactSet};
use crate::library_manifest::install_record::read_published_install_record;
use crate::loaf_index::LoafIndex;
use crate::registry_metadata::{
    CHECKED_REGISTRY_METADATA_SCHEMA_VERSION, CheckedRegistryMetadataPackage, CheckedRegistryPackageIdentity,
};
use crate::{lexer, parser, typechecker};
use std::{fs, path::Path, sync::Arc};

/// The manifest a library publishing `source` as version `version` would carry, with its checked API.
fn manifest(source: &str, version: &str) -> Result<LibraryManifest, String> {
    let tokens = lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = typechecker::TypeChecker::new();
    checker.set_current_package_identity(Some("prices".to_owned()));
    checker.set_current_module_path(Some(vec!["prices".to_owned()]));
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
    let exports = collect_checked_public_exports(&program, &checker);
    let mut manifest = LibraryManifest::from_checked_exports("prices", version, &exports);
    manifest.contract_metadata.api = Some(CheckedApiMetadataPackage {
        schema_version: CHECKED_API_METADATA_SCHEMA_VERSION,
        package: Some(CheckedApiPackageIdentity {
            name: manifest.name.clone(),
            version: Some(version.to_owned()),
        }),
        modules: vec![collect_checked_api_metadata(
            &program,
            &checker,
            vec!["prices".to_owned()],
        )],
        public_namespaces: Vec::new(),
    });
    manifest.contract_metadata.registry = Some(CheckedRegistryMetadataPackage {
        schema_version: CHECKED_REGISTRY_METADATA_SCHEMA_VERSION,
        package: Some(CheckedRegistryPackageIdentity {
            name: manifest.name.clone(),
            version: Some(version.to_owned()),
        }),
        modules: Vec::new(),
    });
    Ok(manifest)
}

/// The digests of the records of `source` published as `version`; `manifest_digest` stands for its file's digest.
fn digests(source: &str, version: &str, manifest_digest: &str) -> Result<FactDigests, String> {
    let set = manifest(source, version)?
        .compiler_records(manifest_digest)
        .map_err(|error| error.to_string())?;
    Ok(set.digests)
}

const PRICE: &str = "pub def price() -> int:\n    \"\"\"The list price.\"\"\"\n    return 1999\n";
// The same length as `PRICE`'s docstring: declaration identities carry source spans, so a longer docstring moves them.
const PRICE_REDOCUMENTED: &str = "pub def price() -> int:\n    \"\"\"The sale price.\"\"\"\n    return 1999\n";
const PRICE_AS_TEXT: &str = "pub def price() -> str:\n    \"\"\"The list price.\"\"\"\n    return \"1999\"\n";
const FIRST_FILE: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const SECOND_FILE: &str = "2222222222222222222222222222222222222222222222222222222222222222";

/// A checked interface can omit install facts. A compiled Loaf publishes the same named bytes the consumer admits,
/// and refuses a declared record that fails authentication.
#[test]
fn path_install_record_publication_and_compatibility() -> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("prices.incnlib");
    let sidecar = path.with_extension("incnfacts");
    let open = || LoafIndex::deferred([("pricing".into(), "prices".into(), root.path().to_owned(), false)]);
    let mut manifest = namespaced("pub model Price:\n    pub cents: int\n")?;
    manifest.write_checked_interface(&path)?;
    let checking = open()?;
    assert!(
        checking.install_record("pricing")?.is_none(),
        "checked interface without an install record"
    );
    let sources = checking
        .declaration_sources("pricing", "money::Price")?
        .ok_or("missing declaration source")?;
    assert!(matches!(
        sources.as_slice(),
        [crate::library_manifest::declaration_records::DeclarationSource::Scoped(
            _
        )]
    ));
    let without_install = manifest.publication_header()?;

    let checked = typechecker::TypeChecker::new().loaf_install_record("prices", &manifest);
    assert!(checked.modules.iter().any(|module| {
        module
            .declarations
            .iter()
            .any(|declaration| declaration.name == "Price")
    }));
    let record = manifest.prepare_install_record(&checked, false)?;
    let value = record.record.value.clone();
    let key = record.record.key();
    let revision = sha256_hex(&value);
    let encoded = manifest.publication_header()?;
    assert_ne!(without_install, encoded);
    let marker = super::super::fact_set::LibraryPublicationHeader::decode(&encoded)?;
    assert_eq!(marker.install_record_digest.as_deref(), Some(revision.as_str()));
    fs::write(&path, &encoded)?;
    let prepared = manifest.prepare_loaf_facts(&encoded, Some(record))?;
    fs::write(path.with_extension(FACT_SET_EXTENSION), &prepared.records)?;
    let facts = prepared.receipt;
    fs::write(&sidecar, &facts)?;

    let manifest_digest = sha256_hex(&encoded);
    let record = read_published_install_record(&path, "prices", &manifest_digest, &revision)?;
    let converted = manifest.compiler_records_with_install(&manifest_digest, Some(record))?;
    let selected = converted
        .records
        .iter()
        .find(|record| record.family == RecordFamily::InstallRecord)
        .ok_or("converter omitted the install family")?;
    assert_eq!(selected.key(), key);
    assert_eq!(selected.value, value);
    assert!(facts.starts_with(b"CRMB"));
    let published = FactSetReceipt::decode(&facts)?;
    assert_eq!(published.record_set_payload, sha256_hex(&prepared.records));
    let mut baked = PublishedFactSet::open(&path)?;
    assert_eq!(baked.keys().len(), converted.records.len());
    let (_, named_digest) = baked.named_lookup()?;
    let mut legacy = serde_json::to_value(&checked)?;
    legacy["path_lookup_digest"] = named_digest.into();
    let before = crate::library_manifest::fact_value::encode(&legacy)?;
    assert_eq!(
        super::canonical_value(RecordFamily::InstallRecord, &before)?,
        super::canonical_value(RecordFamily::InstallRecord, &value)?,
    );
    assert!(value.len() < before.len());
    println!("Loaf install record logical bytes {} -> {}", before.len(), value.len());
    let legacy_records = converted.records.iter().cloned().map(|mut record| {
        if record.family == RecordFamily::InstallRecord {
            record.value = before.clone();
        }
        record
    });
    let legacy_path = root.path().join("legacy.incnlib");
    let (legacy_archive, _) = crate::library_manifest::fact_set::encode(legacy_records.collect())?;
    fs::write(legacy_path.with_extension(FACT_SET_EXTENSION), legacy_archive)?;
    let from_legacy = PublishedFactSet::open(&legacy_path)?
        .read(&key)?
        .ok_or("predecessor archive omitted its install record")?;
    let unpacked: super::super::install_record::LoafInstallRecord = crate::library_manifest::fact_value::decode_named(
        RecordFamily::InstallRecord.as_str(),
        "prices",
        &from_legacy,
    )?;
    assert_eq!(unpacked, checked);
    for record in &converted.records {
        assert_eq!(baked.read(&record.key())?.as_deref(), Some(record.value.as_slice()));
    }
    assert!(baked.read("absent")?.is_none());
    let export = internal_models_native::library_fact_archive::FactExport::open(&path, &manifest_digest)?;
    let mut verification = RecordContentVerification::default();
    let receipt = export.stage_records(|key, value, _| -> Result<(), Box<dyn std::error::Error>> {
        verification.record(&key, &value)?;
        Ok(())
    })?;
    verification.verify(&receipt.record_content)?;
    assert_eq!(published.record_content, converted.digests.record_content);
    assert_eq!(published.semantic_facts, converted.digests.semantic_facts);
    check_schema_refusals(&converted.records)?;
    check_named_install_views(&open()?, &manifest, &checked)?;
    check_install_refusals(&path, &sidecar, &converted.records, &published, open)
}

/// Check exact named admission and reuse of the compiled install row and scoped declarations.
fn check_named_install_views(
    index: &LoafIndex,
    manifest: &LibraryManifest,
    checked: &super::super::install_record::LoafInstallRecord,
) -> Result<(), Box<dyn std::error::Error>> {
    let read = index
        .install_record("pricing")?
        .ok_or("indexed path lost its named row")?;
    assert_eq!(read.as_ref(), checked);
    let repeated = index
        .install_record("pricing")?
        .ok_or("indexed path lost its admitted row")?;
    assert!(Arc::ptr_eq(&read, &repeated));
    let sources = index
        .declaration_sources("pricing", "money::Price")?
        .ok_or("missing declaration source")?;
    assert!(matches!(
        sources.as_slice(),
        [crate::library_manifest::declaration_records::DeclarationSource::Scoped(
            _
        )]
    ));
    assert!(index.declaration_sources("pricing", "money::Unpublished")?.is_none());
    assert!(index.public_namespace("pricing", &["money".into()])?.is_some());
    let canonical = manifest
        .contract_metadata
        .identity_graph
        .canonical_for_public_path(&["prices".into(), "money".into(), "Price".into()])
        .ok_or("missing model identity")?;
    let key = crate::library_manifest::declaration_key(&canonical, None).ok_or("missing stable declaration key")?;
    let model = index
        .scoped_declaration("pricing", &key)?
        .ok_or("missing keyed model record")?;
    let same = index
        .scoped_declaration("pricing", &key)?
        .ok_or("missing retained model record")?;
    assert!(Arc::ptr_eq(&model, &same));
    let crate::api_metadata::ApiDeclaration::Model(model) = model.as_ref() else {
        return Err("scoped record restored another declaration kind".into());
    };
    assert_eq!(model.name, "Price");
    Ok(())
}

/// A corrupt or missing declared product must refuse even when the publication marker is readable.
fn check_install_refusals(
    path: &Path,
    sidecar: &Path,
    records: &[super::CompilerRecord],
    published: &FactSetReceipt,
    open: impl Fn() -> Result<LoafIndex, crate::loaf_index::LoafIndexError>,
) -> Result<(), Box<dyn std::error::Error>> {
    let archive_path = path.with_extension(FACT_SET_EXTENSION);
    replace_record_set(
        &archive_path,
        sidecar,
        records,
        published,
        RecordFamily::DeclarationSource,
    )?;
    let fresh = open()?;
    assert!(
        fresh.install_record("pricing").is_err(),
        "corrupt named API was admitted"
    );
    assert!(
        fresh.validate_demands().is_err(),
        "the named API refusal was not retained"
    );

    replace_record_set(&archive_path, sidecar, records, published, RecordFamily::InstallRecord)?;
    let fresh = open()?;
    assert!(fresh.install_record("pricing").is_err(), "corrupt value was admitted");
    assert!(fresh.validate_demands().is_err(), "the refusal was not retained");
    fs::remove_file(sidecar)?;
    assert!(
        open().and_then(|index| index.install_record("pricing")).is_err(),
        "declared but missing sidecar was admitted"
    );
    Ok(())
}

/// Rewrite the outer directory evidence to test the install row's independent binding to named records.
fn replace_record_set(
    archive_path: &Path,
    receipt_path: &Path,
    records: &[super::CompilerRecord],
    published: &FactSetReceipt,
    omitted: RecordFamily,
) -> Result<(), Box<dyn std::error::Error>> {
    let changed = records
        .iter()
        .filter(|record| record.family != omitted)
        .cloned()
        .collect();
    let (archive, directory) = crate::library_manifest::fact_set::encode(changed)?;
    let mut receipt = published.clone();
    receipt.record_directory = directory;
    receipt.record_set_payload = sha256_hex(&archive);
    fs::write(archive_path, archive)?;
    fs::write(receipt_path, receipt.encode()?)?;
    Ok(())
}

/// A wrong schema or an unregistered kind is refused with the exact selected address and the observed schema.
fn check_schema_refusals(records: &[super::CompilerRecord]) -> Result<(), Box<dyn std::error::Error>> {
    let record = records
        .iter()
        .find(|record| record.family == RecordFamily::Metadata)
        .ok_or("missing library record")?;
    let expected = hex::encode(&record.value[..32]);
    let mut changed = record.value.clone();
    changed[..32].fill(42);
    let observed = "2a".repeat(32);
    let key = record.key();
    let error = RecordContentVerification::default()
        .record(&key, &changed)
        .err()
        .ok_or("accepted wrong library schema")?
        .to_string();
    for detail in [key.as_str(), expected.as_str(), observed.as_str()] {
        assert!(error.contains(detail), "{error}");
    }
    let unknown = format!("unknown{}", &key[record.family.as_str().len()..]);
    let error = RecordContentVerification::default()
        .record(&unknown, &changed)
        .err()
        .ok_or("accepted unknown record kind")?
        .to_string();
    for detail in [unknown.as_str(), observed.as_str(), "unregistered"] {
        assert!(error.contains(detail), "{error}");
    }
    Ok(())
}

/// Documentation changes record content without changing the declarations a consumer checks.
#[test]
fn a_documentation_only_change_keeps_the_semantic_facts_digest() -> Result<(), String> {
    let before = digests(PRICE, "0.1.0", FIRST_FILE)?;
    let after = digests(PRICE_REDOCUMENTED, "0.1.0", SECOND_FILE)?;
    assert_eq!(
        before.semantic_facts, after.semantic_facts,
        "a docstring edit changes no compile fact"
    );
    assert_ne!(
        before.record_content, after.record_content,
        "the records' content did change"
    );
    Ok(())
}

/// The checked API and registry package identities contain the version supplied by normal Loaf publication.
#[test]
fn republishing_under_another_version_keeps_the_semantic_facts_digest() -> Result<(), String> {
    let before = digests(PRICE, "0.1.0", FIRST_FILE)?;
    let after = digests(PRICE, "0.2.0", SECOND_FILE)?;
    assert_eq!(
        before.semantic_facts, after.semantic_facts,
        "a version is a publication field"
    );
    assert_ne!(
        before.record_content, after.record_content,
        "the metadata record's content did change"
    );
    Ok(())
}

/// A changed signature changes both the exact publication and its checking meaning.
#[test]
fn a_signature_change_changes_both_digests() -> Result<(), String> {
    let before = digests(PRICE, "0.1.0", FIRST_FILE)?;
    let after = digests(PRICE_AS_TEXT, "0.1.0", FIRST_FILE)?;
    assert_ne!(
        before.semantic_facts, after.semantic_facts,
        "a return type is a compile fact"
    );
    assert_ne!(before.record_content, after.record_content);
    Ok(())
}

/// Publishing equal inputs produces identical record bytes and fact identities.
#[test]
fn equal_manifests_give_equal_records_and_digests() -> Result<(), String> {
    let first = manifest(PRICE, "0.1.0")?
        .compiler_records(FIRST_FILE)
        .map_err(|error| error.to_string())?;
    let second = manifest(PRICE, "0.1.0")?
        .compiler_records(FIRST_FILE)
        .map_err(|error| error.to_string())?;
    assert_eq!(first.records, second.records);
    assert_eq!(first.digests, second.digests);
    let families = first.records.iter().map(|record| record.family).collect::<Vec<_>>();
    assert_eq!(
        families,
        [
            RecordFamily::Metadata,
            RecordFamily::Function,
            RecordFamily::ContractMetadata,
            RecordFamily::DeclarationSource,
            RecordFamily::TypeScope,
            RecordFamily::Documentation,
            RecordFamily::PublicIdentities,
            RecordFamily::RuntimeBindings
        ],
        "one metadata record, one record per declaration, the contract facts, the declaration's signature, its module's type scope, their documentation, the public identities and the runtime bindings"
    );
    check_shared_archive_schema().map_err(|error| error.to_string())?;
    check_shared_archive_identities().map_err(|error| error.to_string())?;
    check_typed_signature_transport().map_err(|error| error.to_string())?;
    Ok(())
}

/// A packed directory requires its admitted atlas locator and retains the original logical declaration bytes.
fn check_typed_signature_transport() -> Result<(), Box<dyn std::error::Error>> {
    use internal_models_native::library_fact_archive::encode_shared;
    use internal_models_native::shared_signature_extents::{SIGNATURE_EXTENTS_FILE, SignatureExtentWriter};

    let root = tempfile::tempdir()?;
    let loaves = root.path().join("loaves");
    let profile = loaves
        .join(incan_semantics_core::generated_names::component("prices"))
        .join("release");
    fs::create_dir_all(&profile)?;
    let path = profile.join("prices.incnlib");
    let library = manifest(PRICES, "0.1.0")?;
    let marker = library.publication_header()?;
    let publication = sha256_hex(&marker);
    let set = library.compiler_records(&publication)?;
    let mut atlas = SignatureExtentWriter::create(&loaves)?;
    let (archive, directory, external) = encode_shared(
        set.records
            .iter()
            .map(|record| (record.key(), record.family, record.value.clone()))
            .collect(),
        &mut atlas,
    )?;
    assert!(external, "fixture did not publish positioned signatures");
    atlas.finish()?;
    fs::write(&path, marker)?;
    fs::write(path.with_extension(FACT_SET_EXTENSION), &archive)?;
    let receipt_path = path.with_extension("incnfacts");
    let mut receipt = FactSetReceipt {
        manifest_digest: publication.clone(),
        record_set_payload: sha256_hex(&archive),
        record_directory: directory,
        record_content: set.digests.record_content,
        semantic_facts: set.digests.semantic_facts,
        codegen_facts: set.digests.codegen_facts,
        signature_atlas: String::new(),
    };
    fs::write(&receipt_path, receipt.encode()?)?;
    assert!(
        PublishedFactSet::open_for_read(&path, &publication)
            .is_err_and(|error| error.to_string().contains("missing its admitted atlas locator"))
    );
    receipt.signature_atlas = SIGNATURE_EXTENTS_FILE.into();
    fs::write(&receipt_path, receipt.encode()?)?;
    let (mut verified, _) = PublishedFactSet::open_for_read(&path, &publication)?;
    for record in set.records {
        assert_eq!(verified.read(&record.key())?, Some(record.value));
    }
    Ok(())
}

/// Two functions share one archive schema. An altered directory hash must refuse before admitting a row.
fn check_shared_archive_schema() -> Result<(), Box<dyn std::error::Error>> {
    let set = manifest(PRICES, "0.1.0")?.compiler_records(FIRST_FILE)?;
    let functions = set
        .records
        .iter()
        .filter(|record| record.family == RecordFamily::Function)
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(functions.len(), 2);
    let kind = internal_models_native::library_declaration_rows::LibraryDeclarationKind::Function;
    let schema = internal_models_native::library_declaration_rows::library_declaration_schema_hash(kind)?;
    assert!(functions.iter().all(|record| record.value.starts_with(schema)));
    let (mut bytes, _) = crate::library_manifest::fact_set::encode(set.records)?;
    let schema_slots = bytes
        .windows(schema.len())
        .enumerate()
        .filter_map(|(offset, window)| (window == schema).then_some(offset))
        .collect::<Vec<_>>();
    let &[schema_slot] = schema_slots.as_slice() else {
        return Err(format!("expected one stored function schema, found {}", schema_slots.len()).into());
    };
    let temp = tempfile::tempdir()?;
    let marker = temp.path().join("prices.incnlib");
    let archive = marker.with_extension(FACT_SET_EXTENSION);
    fs::write(&archive, &bytes)?;
    let mut published = PublishedFactSet::open(&marker)?;
    for record in functions {
        assert_eq!(published.read(&record.key())?, Some(record.value));
    }
    bytes[schema_slot] ^= 1;
    fs::write(&archive, bytes)?;
    let error = PublishedFactSet::open(&marker)
        .err()
        .ok_or("admitted an unknown function schema")?;
    assert!(
        error
            .to_string()
            .contains("unknown schema for library fact kind `function`")
    );
    assert!(error.to_string().contains(&hex::encode(schema)));
    check_shared_surface_archive_schema()?;
    check_shared_implementation_signatures()?;
    check_typed_rust_callable_signature()?;
    check_typed_rust_constant_signatures()?;
    Ok(())
}

/// Rust value types preserve exact predecessor hashes for present and absent definition paths.
fn check_typed_rust_constant_signatures() -> Result<(), Box<dyn std::error::Error>> {
    use incan_lang::interop::RustItemKind;
    use internal_models_native::library_declaration_rows::{
        LibraryDeclarationKey, LibraryDeclarationKind, LibraryDeclarationRow, encode_library_declaration,
        library_declaration_hash,
    };
    use internal_models_native::{library_fact_values, library_native_constant};

    let digest = [7; 32];
    let name = "prices::MAPPING";
    let type_display = "&'static [(&'static str, usize)]";
    for (kind, path) in [
        (LibraryDeclarationKind::Const, None),
        (LibraryDeclarationKind::Static, Some(name)),
    ] {
        let legacy = serde_json::json!({
            "path": path,
            "kind": RustItemKind::Constant { type_display: type_display.to_owned() },
            "signature_digest": hex::encode(digest),
        });
        let prior = library_fact_values::encode_embedded(&library_fact_values::project(&legacy)?)?;
        let typed = library_native_constant::encode(path, type_display, &digest)?;
        assert_eq!(
            library_fact_values::encode_embedded(&library_native_constant::read_metadata(typed.clone())?)?,
            prior
        );
        assert!(typed.len() < prior.len());
        println!(
            "Rust {} signature logical bytes {} -> {}",
            kind.name(),
            prior.len(),
            typed.len()
        );
        let key = LibraryDeclarationKey {
            kind,
            identity: name.into(),
        };
        let row = |signature| LibraryDeclarationRow {
            language: "rust".into(),
            library: "prices".into(),
            exported: true,
            signature,
            signature_positions: None,
            references: Vec::new(),
            storage: Some(vec![1, 2, 3]),
            body_digest: None,
        };
        assert_eq!(
            library_declaration_hash(kind, name, &encode_library_declaration(&key, row(prior))?, true)?,
            library_declaration_hash(kind, name, &encode_library_declaration(&key, row(typed))?, true)?,
        );
    }
    Ok(())
}

/// A typed native callable preserves its previous canonical meaning and its exact checked receiver and generic facts.
fn check_typed_rust_callable_signature() -> Result<(), Box<dyn std::error::Error>> {
    use incan_lang::interop::metadata::{
        RustAssociatedTypeBinding, RustFunctionSig, RustItemKind, RustParam, RustReceiverContract, RustTraitBound,
    };
    use internal_models_native::library_declaration_rows::{
        LibraryDeclarationKey, LibraryDeclarationKind, LibraryDeclarationRow, encode_library_declaration,
        library_declaration_hash,
    };
    use internal_models_native::{library_fact_values, library_native_function};

    let signature = RustFunctionSig {
        receiver_contract: Some(RustReceiverContract {
            shared: true,
            returns_receiver_borrow: true,
        }),
        type_params: vec!["ResultItem".to_owned()],
        bounds: vec![RustTraitBound {
            self_type: "ResultItem".into(),
            path: "core::iter::Iterator".into(),
            type_arguments: Vec::new(),
            associated_type_bindings: vec![RustAssociatedTypeBinding {
                name: "Item".into(),
                value_path: "&str".into(),
            }],
        }],
        params: vec![
            RustParam {
                name: Some("receiver".into()),
                type_display: "&Self".into(),
            },
            RustParam {
                name: None,
                type_display: "ResultItem".into(),
            },
        ],
        return_type: "Option<&str>".into(),
        is_async: false,
        is_unsafe: false,
    };
    let path = "prices::next";
    let digest = [7; 32];
    let legacy = serde_json::json!({
        "path": path,
        "kind": RustItemKind::Function(signature.clone()),
        "signature_digest": hex::encode(digest),
    });
    let prior = library_fact_values::encode_embedded(&library_fact_values::project(&legacy)?)?;
    let typed = library_native_function::encode(Some(path), &signature, &digest)?;
    let fields = library_native_function::read_metadata(typed.clone())?;
    assert_eq!(library_fact_values::encode_embedded(&fields)?, prior);
    assert!(typed.len() < prior.len());
    println!(
        "Rust callable signature logical bytes {} -> {}",
        prior.len(),
        typed.len()
    );
    let key = LibraryDeclarationKey {
        kind: LibraryDeclarationKind::Function,
        identity: path.into(),
    };
    let row = |signature| LibraryDeclarationRow {
        language: "rust".into(),
        library: "prices".into(),
        exported: true,
        signature,
        signature_positions: None,
        references: Vec::new(),
        storage: None,
        body_digest: None,
    };
    let before = encode_library_declaration(&key, row(prior))?;
    let after = encode_library_declaration(&key, row(typed))?;
    assert_eq!(
        library_declaration_hash(key.kind, path, &before, true)?,
        library_declaration_hash(key.kind, path, &after, true)?,
    );
    Ok(())
}

/// Byte-equal Rust templates keep independently addressable rows and one typed signature in the archive.
fn check_shared_implementation_signatures() -> Result<(), Box<dyn std::error::Error>> {
    use incan_lang::interop::metadata::{
        RustAssociatedTypeBinding, RustImplPredicateEvidence, RustImplTemplate, RustNativePredicate,
        RustNativePredicateRequirement, RustTraitBound,
    };
    use internal_models_native::library_declaration_rows::{
        LibraryDeclarationKey, LibraryDeclarationKind, LibraryDeclarationRow, encode_library_declaration,
        library_declaration_hash,
    };
    use internal_models_native::library_fact_values::{encode_embedded, project};
    use internal_models_native::library_trait_implementation;

    let template = RustImplTemplate {
        definition: None,
        path: "core::iter::Iterator".into(),
        mutable_reference: false,
        self_type: "prices::Drain<'a>".into(),
        type_params: vec!["T".into()],
        const_params: vec!["LENGTH".into()],
        type_arguments: Vec::new(),
        bounds: vec![RustTraitBound {
            self_type: "T".into(),
            path: "core::marker::Copy".into(),
            type_arguments: Vec::new(),
            associated_type_bindings: Vec::new(),
        }],
        predicate_evidence: Some(RustImplPredicateEvidence {
            static_types: vec!["T".into()],
            native_predicates: vec![RustNativePredicate {
                clause: "'a: 'b".into(),
                satisfied: None,
                requirement: Some(RustNativePredicateRequirement::RegionOutlives {
                    longer: "'a".into(),
                    shorter: "'b".into(),
                }),
            }],
            native_reference: Some("prices::Drain<'a>".into()),
            self_regions: Some(vec!["'a".into()]),
            complete: true,
        }),
        associated_type_bindings: vec![RustAssociatedTypeBinding {
            name: "Item".into(),
            value_path: "T".into(),
        }],
    };
    let prior = encode_embedded(&project(&template)?)?;
    let typed = library_trait_implementation::encode(&template)?;
    assert_eq!(
        encode_embedded(&library_trait_implementation::read_metadata(typed.clone())?)?,
        prior,
    );
    let row = |index, signature| {
        let key = LibraryDeclarationKey {
            kind: LibraryDeclarationKind::TraitImplementation,
            identity: format!("prices::implementation_{index}"),
        };
        let value = encode_library_declaration(
            &key,
            LibraryDeclarationRow {
                language: "rust".into(),
                library: "prices".into(),
                exported: false,
                signature,
                signature_positions: None,
                references: Vec::new(),
                storage: None,
                body_digest: None,
            },
        )?;
        Ok::<_, String>(super::CompilerRecord {
            family: RecordFamily::TraitImplementation,
            index,
            name: key.identity,
            value,
        })
    };
    let predecessors = (0..5)
        .map(|index| row(index, prior.clone()))
        .collect::<Result<Vec<_>, _>>()?;
    let current = (0..5)
        .map(|index| row(index, typed.clone()))
        .collect::<Result<Vec<_>, _>>()?;
    for (old, new) in predecessors.iter().zip(&current) {
        let kind = LibraryDeclarationKind::TraitImplementation;
        assert_eq!(
            library_declaration_hash(kind, &old.name, &old.value, true)?,
            library_declaration_hash(kind, &new.name, &new.value, true)?,
        );
    }
    let (old_archive, _) = crate::library_manifest::fact_set::encode(predecessors)?;
    let (new_archive, _) = crate::library_manifest::fact_set::encode(current.clone())?;
    assert_eq!(
        new_archive
            .windows(typed.len())
            .filter(|window| *window == typed)
            .count(),
        1
    );
    assert!(new_archive.len() < old_archive.len());
    let temp = tempfile::tempdir()?;
    let marker = temp.path().join("prices.incnlib");
    fs::write(marker.with_extension(FACT_SET_EXTENSION), &new_archive)?;
    let mut published = PublishedFactSet::open(&marker)?;
    for record in current {
        assert_eq!(published.read(&record.key())?, Some(record.value));
    }
    println!(
        "Rust implementation signature logical bytes {} -> {}",
        prior.len(),
        typed.len()
    );
    println!(
        "five-row implementation archive bytes {} -> {}",
        old_archive.len(),
        new_archive.len()
    );
    Ok(())
}

/// One definition and two references share one archive symbol while selected readers receive the original bytes.
fn check_shared_archive_identities() -> Result<(), Box<dyn std::error::Error>> {
    use super::CompilerRecord;
    use internal_models_native::library_declaration_rows::{
        LibraryDeclarationKey, LibraryDeclarationKind, LibraryDeclarationRow, encode_library_declaration,
    };

    let target = LibraryDeclarationKey {
        kind: LibraryDeclarationKind::Function,
        identity: "prices::rates::shared_rate|fn()".into(),
    };
    let mut records = Vec::new();
    for (index, name) in [target.identity.as_str(), "gross", "net"].into_iter().enumerate() {
        let key = LibraryDeclarationKey {
            kind: LibraryDeclarationKind::Function,
            identity: name.to_owned(),
        };
        let references = if key == target {
            Vec::new()
        } else {
            vec![target.clone()]
        };
        let row = LibraryDeclarationRow {
            language: "incan".into(),
            library: "prices".into(),
            exported: true,
            signature: vec![1; 600],
            signature_positions: None,
            references,
            storage: None,
            body_digest: None,
        };
        records.push(CompilerRecord {
            family: RecordFamily::Function,
            index,
            name: name.to_owned(),
            value: encode_library_declaration(&key, row)?,
        });
    }

    let (archive, _) = crate::library_manifest::fact_set::encode(records.clone())?;
    let symbol = target.identity.as_bytes();
    assert_eq!(
        archive.windows(symbol.len()).filter(|window| *window == symbol).count(),
        1
    );
    let temp = tempfile::tempdir()?;
    let marker = temp.path().join("prices.incnlib");
    fs::write(marker.with_extension(FACT_SET_EXTENSION), archive)?;
    let mut published = PublishedFactSet::open(&marker)?;
    for record in records.into_iter().rev() {
        assert_eq!(published.read(&record.key())?, Some(record.value));
    }
    Ok(())
}

/// A typed contract and the native adjuncts in its family share one roster and retain their exact logical rows.
fn check_shared_surface_archive_schema() -> Result<(), Box<dyn std::error::Error>> {
    use internal_models_native::library_fact_archive::{surface_schema, surface_schema_roster};

    let mut manifest = manifest(PRICES, "0.1.0")?;
    let registry = serde_json::from_value(serde_json::json!({
        "schema_version": 1,
        "modules": [{
            "module_path": ["prices"],
            "registries": [],
            "entries": [{
                "registry_identity": "prices::catalog",
                "registry_public": true,
                "key": {"kind": "string", "value": "price"},
                "descriptor": {"kind": "model", "value": {
                    "name": "Price", "fields": [{
                        "name": "cents", "value": {"kind": "option", "value": {"kind": "int", "value": 1999}}
                    }]
                }},
                "subject_kind": "function",
                "subject_identity": "prices::price",
                "registration_anchor": {"id": "entry", "start": 210, "end": 244},
                "subject_anchor": {"id": "function", "start": 0, "end": 50},
                "provenance": "checked_declaration"
            }]
        }]
    }))?;
    manifest.contract_metadata.registry = Some(registry);
    let set = manifest.compiler_records(FIRST_FILE)?;
    let typed = set
        .records
        .iter()
        .find(|record| record.family == RecordFamily::ContractMetadata)
        .ok_or("missing typed contract metadata record")?;
    let (stripped, _) = manifest.contract_metadata.split_documentation();
    let expected = crate::typechecker::contract_projection::PublishedContract {
        metadata: stripped,
        package_internal: None,
    };
    let prior = crate::library_manifest::fact_value::encode(&expected)?;
    assert_eq!(
        super::canonical_value(RecordFamily::ContractMetadata, &prior)?,
        super::canonical_value(RecordFamily::ContractMetadata, &typed.value)?,
    );
    assert_eq!(
        crate::typechecker::contract_projection::registry(&typed.value)?,
        Some(expected.metadata.registry),
    );
    assert!(typed.value.len() < prior.len());
    println!("Loaf contract logical bytes {} -> {}", prior.len(), typed.value.len());
    let mut values = set
        .records
        .into_iter()
        .filter(|record| {
            matches!(
                record.family,
                RecordFamily::DeclarationSource | RecordFamily::TypeScope | RecordFamily::ContractMetadata
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(values.len(), 4);
    for record in &values {
        let schema = match surface_schema(record.family)? {
            Some((schema, _)) => schema,
            None => internal_models_native::library_fact_values::library_fact_value_schema()?.0,
        };
        assert!(record.value.windows(schema.len()).any(|window| window == schema));
    }
    values.push(super::CompilerRecord {
        family: RecordFamily::ContractMetadata,
        index: super::REACHABLE_DECLARATION_ORDINAL,
        name: "native-overlay".into(),
        value: crate::library_manifest::fact_value::encode(&["native", "binding"])?,
    });
    let (mut archive, _) = crate::library_manifest::fact_set::encode(values.clone())?;
    let roster = surface_schema_roster()?;
    let slots = archive
        .windows(roster.len())
        .enumerate()
        .filter_map(|(offset, window)| (window == roster).then_some(offset))
        .collect::<Vec<_>>();
    let &[slot] = slots.as_slice() else {
        return Err("the archive must store exactly one surface-schema roster".into());
    };
    let temp = tempfile::tempdir()?;
    let marker = temp.path().join("prices.incnlib");
    let path = marker.with_extension(FACT_SET_EXTENSION);
    fs::write(&path, &archive)?;
    let mut published = PublishedFactSet::open(&marker)?;
    for record in values {
        assert_eq!(published.read(&record.key())?, Some(record.value));
    }
    archive[slot] ^= 1;
    fs::write(&path, archive)?;
    let error = PublishedFactSet::open(&marker)
        .err()
        .ok_or("admitted an unknown surface-schema roster")?;
    assert!(error.to_string().contains(&hex::encode(roster)));
    Ok(())
}

const PRICES: &str = "pub def price() -> int:\n    \"\"\"The list price.\"\"\"\n    return 1999\n\npub def discount() -> int:\n    return 10\n";
// A longer docstring moves every later declaration's source span.
const PRICES_LONGER_DOCUMENTATION: &str = "pub def price() -> int:\n    \"\"\"The list price before any discount.\"\"\"\n    return 1999\n\npub def discount() -> int:\n    return 10\n";

/// Moving later declarations through a longer docstring preserves checking meaning.
#[test]
fn a_longer_docstring_keeps_the_semantic_facts_digest() -> Result<(), String> {
    let with_default_docs = |source: &str, digest| {
        let source = source.replace(
            "discount() -> int:\n    return 10",
            "discount(value: int = 10) -> int:\n    return value",
        );
        let mut published = manifest(&source, "0.1.0")?;
        let identity = published
            .contract_metadata
            .identity_graph
            .canonical_for_public_name("discount")
            .ok_or("missing checked discount declaration")?;
        let anchor = incan_semantics_core::encode_checked_declaration_property(&identity);
        published
            .contract_metadata
            .caller_default_docs
            .insert(anchor, vec!["value defaults to 10".into()]);
        let set = published.compiler_records(digest).map_err(|error| error.to_string())?;
        Ok::<_, String>(set.digests)
    };
    let before = with_default_docs(PRICES, FIRST_FILE)?;
    let after = with_default_docs(PRICES_LONGER_DOCUMENTATION, SECOND_FILE)?;
    assert_eq!(
        before.semantic_facts, after.semantic_facts,
        "source positions are not compile facts"
    );
    assert_ne!(before.record_content, after.record_content);
    Ok(())
}

// The same length as `ALIASED_RESULT`: only the written spelling of the return type differs.
const ALIASED_RESULT: &str = "pub type Cents = int\n\npub def price() -> Cents:\n    return 1999\n";
const DIRECT_RESULT: &str = "pub type Cents = int\n\npub def price() -> int  :\n    return 1999\n";

/// Equivalent checked return types preserve facts independently of authored spelling.
#[test]
fn a_return_type_spelling_keeps_the_semantic_facts_digest() -> Result<(), String> {
    let aliased = digests(ALIASED_RESULT, "0.1.0", FIRST_FILE)?;
    let direct = digests(DIRECT_RESULT, "0.1.0", FIRST_FILE)?;
    assert_eq!(
        aliased.semantic_facts, direct.semantic_facts,
        "a written alias is presentation, not a compile fact"
    );
    assert_ne!(
        aliased.record_content, direct.record_content,
        "the record keeps the spelling it displays"
    );
    Ok(())
}

/// Treat a decorator's embedded anchor like the span of its source declaration.
#[test]
fn a_decorator_anchor_is_a_source_position() -> Result<(), Box<dyn std::error::Error>> {
    // Decorator metadata names its source location `anchor`, a span without the `span` name; Oven's own
    // `incan_platform` carries five of them, and a longer docstring above one moved it.
    let value = serde_json::json!({
        "name": "traced",
        "decorators": [{"path": ["probe"], "anchor": {"start": 10, "end": 16, "expansion": null}}],
        "anchor": {"id": "probe::traced", "span": {"start": 0, "end": 40, "expansion": null}},
    });
    let encoded = crate::library_manifest::fact_value::encode(&value)?;
    let canonical = super::canonical_value(super::RecordFamily::DeclarationSource, &encoded)?;
    let normalized: serde_json::Value = crate::library_manifest::fact_value::decode(&canonical)?;
    assert_eq!(
        normalized,
        serde_json::json!({
            "name": "traced",
            "decorators": [{"path": ["probe"]}],
            "anchor": {"id": "probe::traced"},
        }),
        "every source position is left out, whatever field holds it"
    );
    Ok(())
}

/// The digests of `PRICE`'s records when its governed bodies sidecar has `content_digest` under `version`.
fn digests_with_bodies(version: u32, content_digest: &str) -> Result<FactDigests, String> {
    let mut manifest = manifest(PRICE, "0.1.0")?;
    manifest.contract_metadata.executable_representation =
        Some(crate::library_manifest::ExecutableRepresentationExport {
            representation_version: version,
            content_digest: content_digest.to_owned(),
            receiver_section: None,
        });
    Ok(manifest
        .compiler_records(FIRST_FILE)
        .map_err(|error| error.to_string())?
        .digests)
}

/// Body positions and generic implementations remain separate from consumer checking facts.
#[test]
fn moved_governed_bodies_keep_the_semantic_facts_digest() -> Result<(), String> {
    // A longer docstring in Oven's `incan_platform` moved the spans its Body IR carries, so its `.incnbody` bytes, and
    // the descriptor's digest of them, changed while every other compile fact stayed.
    let before = digests_with_bodies(55, FIRST_FILE)?;
    let after = digests_with_bodies(55, SECOND_FILE)?;
    assert_eq!(
        before.semantic_facts, after.semantic_facts,
        "the bodies' byte digest is not a compile fact"
    );
    assert_ne!(
        before.record_content, after.record_content,
        "the records name the bodies' bytes"
    );
    let other_version = digests_with_bodies(56, FIRST_FILE)?;
    assert_ne!(
        before.semantic_facts, other_version.semantic_facts,
        "the bodies' representation version is a compile fact"
    );
    Ok(())
}

const PRICED: &str = "pub model Price:\n    \"\"\"A price.\"\"\"\n    pub cents: int = 0\n\npub def total(price: Price, count: int = 1) -> int:\n    \"\"\"The total.\"\"\"\n    return price.cents * count\n";
// A longer docstring on each declaration moves every later span.
const PRICED_LONGER_DOCUMENTATION: &str = "pub model Price:\n    \"\"\"A price, in cents.\"\"\"\n    pub cents: int = 0\n\npub def total(price: Price, count: int = 1) -> int:\n    \"\"\"The total of `count` prices.\"\"\"\n    return price.cents * count\n";

/// One typed declaration carries its signature, layout, and defaults while its declaration digest excludes docs.
#[test]
fn declaration_rows_keep_defaults_and_layout_with_the_signature() -> Result<(), Box<dyn std::error::Error>> {
    use crate::api_metadata::ApiDeclaration;
    use crate::library_manifest::declaration_records::DeclarationSource;
    use crate::library_manifest::fact_value::{decode, decode_scoped};

    let before = namespaced(PRICED)?.compiler_records(FIRST_FILE)?;
    let after = namespaced(PRICED_LONGER_DOCUMENTATION)?.compiler_records(FIRST_FILE)?;
    for name in ["Price", "total"] {
        let qualified = format!("money::{name}");
        let source = before
            .records
            .iter()
            .find(|row| row.family == RecordFamily::DeclarationSource && row.name == qualified)
            .ok_or("missing declaration address")?;
        let addresses: Vec<DeclarationSource> = decode(&source.value)?;
        let [DeclarationSource::Scoped(key)] = addresses.as_slice() else {
            return Err("ambiguous scoped declaration".into());
        };
        let address = super::scoped_record_address(key);
        let left = before
            .records
            .iter()
            .find(|row| row.key() == address)
            .ok_or("missing checked row")?;
        let right = after
            .records
            .iter()
            .find(|row| row.key() == address)
            .ok_or("changed declaration address")?;
        use internal_models_native::library_declaration_rows::library_declaration_hash;
        assert_eq!(
            library_declaration_hash(key.kind, name, &left.value, true)?,
            library_declaration_hash(key.kind, name, &right.value, true)?,
        );
        match decode_scoped(key, &left.value)? {
            ApiDeclaration::Model(model) => {
                assert_eq!(model.name, "Price");
                assert_eq!(model.fields[0].name, "cents");
                assert!(model.fields[0].has_default);
                assert!(model.docstring.is_none());
            }
            ApiDeclaration::Function(function) => {
                assert_eq!(function.name, "total");
                assert_eq!(function.params[1].name, "count");
                assert!(function.params[1].has_default);
                assert!(function.docstring.is_none());
            }
            _ => return Err("unexpected checked declaration".into()),
        }
    }
    Ok(())
}

/// The manifest of a Loaf `prices` whose one module, `money`, publishes `source`, with its public namespaces and
/// declaration identities materialized as an installed Loaf carries them.
fn namespaced(source: &str) -> Result<LibraryManifest, String> {
    let tokens = lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let module = vec!["money".to_owned()];
    let mut checker = typechecker::TypeChecker::new();
    checker.set_current_package_identity(Some("prices".into()));
    checker.set_current_module_path(Some(module.clone()));
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
    let exports = collect_checked_public_exports(&program, &checker);
    let mut api = CheckedApiMetadataPackage {
        schema_version: CHECKED_API_METADATA_SCHEMA_VERSION,
        package: None,
        modules: vec![collect_checked_api_metadata(&program, &checker, module.clone())],
        public_namespaces: Vec::new(),
    };
    materialize_checked_api_public_namespaces(&mut api).map_err(|error| error.to_string())?;
    let mut manifest = LibraryManifest::new("prices", "0.1.0");
    manifest
        .contract_metadata
        .identity_graph
        .extend_checked_api_exports("prices", &api, &[(module, exports)])
        .map_err(|error| error.to_string())?;
    manifest.contract_metadata.api = Some(api);
    Ok(manifest)
}

/// A namespace locates independently published declarations, and its own value excludes source positions.
#[test]
fn each_public_namespace_is_a_record_of_its_own() -> Result<(), String> {
    let manifest = namespaced(PRICED)?;
    use sha2::{Digest, Sha256};

    let authored = super::AuthoredDeclarationSources::from([(
        vec!["money".into()],
        super::AuthoredSource {
            path: "src/money.incn".into(),
            digest: Sha256::digest(PRICED.as_bytes()).into(),
        },
    )]);
    let set = manifest
        .compiler_records_with_named_install(FIRST_FILE, None, None, Vec::new(), None, Some(&authored))
        .map_err(|error| error.to_string())?;
    let contract = manifest.contract_metadata.split_documentation().0;
    let api = contract.api.as_ref().ok_or("missing checked declarations")?;
    let mut locations_bytes = 0;
    let mut full_signature_bytes = 0;
    for (kind, name) in [
        (
            internal_models_native::library_declaration_rows::LibraryDeclarationKind::Model,
            "Price",
        ),
        (
            internal_models_native::library_declaration_rows::LibraryDeclarationKind::Function,
            "total",
        ),
    ] {
        let record = set
            .records
            .iter()
            .find(|record| record.family.as_str() == kind.name())
            .ok_or_else(|| format!("missing scoped declaration {name}"))?;
        let (identity, row) = internal_models_native::library_declaration_rows::decode_library_declaration_kind(
            kind,
            name,
            &record.value,
        )?;
        assert_eq!(record.name, identity);
        assert!(row.exported);
        locations_bytes += row
            .signature_positions
            .as_ref()
            .ok_or("missing source locations")?
            .len();
        let positions = row.signature_positions.as_deref().ok_or("missing source locations")?;
        assert!(internal_models_native::library_signature_positions::decode(positions, "other::declaration").is_err());
        let declaration: crate::api_metadata::ApiDeclaration =
            crate::library_manifest::signature_positions::decode(row.signature, row.signature_positions, &identity)?;
        let expected = api
            .modules
            .iter()
            .flat_map(|module| &module.declarations)
            .find(|declaration| declaration.name() == name)
            .ok_or("missing checked declaration")?;
        assert_eq!(&declaration, expected);
        full_signature_bytes += crate::library_manifest::fact_value::encode(expected)
            .map_err(|error| error.to_string())?
            .len();
    }
    assert!(
        locations_bytes < full_signature_bytes,
        "{locations_bytes} location bytes against {full_signature_bytes} repeated signature bytes"
    );
    let records = |source: &str| -> Result<Vec<super::CompilerRecord>, String> {
        Ok(namespaced(source)?
            .compiler_records(FIRST_FILE)
            .map_err(|error| error.to_string())?
            .records
            .into_iter()
            .filter(|record| record.family.as_str() == "public-namespace")
            .collect())
    };
    let before = records(PRICED)?;
    assert_eq!(
        before.iter().map(|record| record.name.as_str()).collect::<Vec<_>>(),
        ["money"],
        "one `public-namespace` record, named by the namespace's path"
    );
    let value: serde_json::Value =
        crate::library_manifest::fact_value::decode(&before[0].value).map_err(|error| error.to_string())?;
    let mut members = value["members"]
        .as_array()
        .ok_or("the record lists the namespace's members")?
        .iter()
        .map(|member| member["name"].as_str().unwrap_or_default())
        .collect::<Vec<_>>();
    members.sort_unstable();
    assert_eq!(members, ["Price", "total"], "{value}");
    let identities = value["identities"]
        .as_array()
        .ok_or("the record carries the identities of its public paths")?;
    assert!(
        identities
            .iter()
            .any(|identity| identity["public_path"] == serde_json::json!(["prices", "money", "total"])),
        "the identity of `prices.money.total`: {value}"
    );
    // Positions and documentation stay out of its digest, as for every other record.
    let after = records(PRICED_LONGER_DOCUMENTATION)?;
    assert_eq!(
        super::canonical_value(before[0].family, &before[0].value).map_err(|error| error.to_string())?,
        super::canonical_value(after[0].family, &after[0].value).map_err(|error| error.to_string())?,
        "a namespace's record is digested without documentation or positions"
    );
    Ok(())
}

const TWICE: &str = "pub def twice[T](_value: T, count: int) -> int:\n    return count * 2\n";
// The same body under another parameter type: a signature edit.
const TWICE_OF_TEXT: &str = "pub def twice[T](_value: T, count: str) -> int:\n    return 2\n";

/// The digests of `source`'s records after its function records name `body` as the digest of the body consumers
/// compile.
fn digests_with_compiled_body(source: &str, body: u8) -> Result<FactDigests, String> {
    let mut set = manifest(source, "0.1.0")?
        .compiler_records(FIRST_FILE)
        .map_err(|error| error.to_string())?;
    for record in set
        .records
        .iter_mut()
        .filter(|record| record.family == RecordFamily::Function)
    {
        let kind = internal_models_native::library_declaration_rows::LibraryDeclarationKind::Function;
        let (identity, mut row) = internal_models_native::library_declaration_rows::decode_library_declaration_kind(
            kind,
            "twice",
            &record.value,
        )?;
        row.body_digest = Some(vec![body; 32]);
        let key = internal_models_native::library_declaration_rows::LibraryDeclarationKey { kind, identity };
        record.value = internal_models_native::library_declaration_rows::encode_library_declaration(&key, row)?;
    }
    super::digests(&set.records).map_err(|error| error.to_string())
}

/// A generic function's body is an input to lowering the instances a consumer makes, not to the consumer's check: a
/// new body keeps the semantic facts its consumers are checked against, and a signature edit changes them.
#[test]
fn a_compiled_body_digest_is_not_a_compile_fact() -> Result<(), String> {
    let before = digests_with_compiled_body(TWICE, 1)?;
    let after = digests_with_compiled_body(TWICE, 2)?;
    assert_eq!(
        before.semantic_facts, after.semantic_facts,
        "the body digest is not a compile fact"
    );
    assert_ne!(
        before.record_content, after.record_content,
        "the record still binds the body it names"
    );
    assert_ne!(
        before.codegen_facts, after.codegen_facts,
        "consumer code changes without rechecking"
    );
    let moved = digests_with_compiled_body(&format!("# moved\n{TWICE}"), 1)?;
    assert_eq!(
        before.codegen_facts, moved.codegen_facts,
        "positions are not code-generation inputs"
    );
    let retyped = digests_with_compiled_body(TWICE_OF_TEXT, 1)?;
    assert_ne!(
        before.semantic_facts, retyped.semantic_facts,
        "a signature edit is a compile fact"
    );
    Ok(())
}
