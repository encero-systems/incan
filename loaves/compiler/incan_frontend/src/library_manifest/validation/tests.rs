use super::sha256_digest;
use crate::library_manifest::{
    LibraryManifest, LibraryRustAbi, NATIVE_RECORD_REVISION, RUST_ABI_SCHEMA_VERSION, VocabExports, fact_value,
};
use incan_semantics_core::record_identity::RecordPackageIdentity;

/// Digest validation and producer namespace round trips share the canonical lowercase spelling.
#[test]
fn digests_accept_only_the_lowercase_form_writers_emit() -> Result<(), Box<dyn std::error::Error>> {
    let lower = "a".repeat(64);
    let upper = "A".repeat(64);
    assert!(sha256_digest("rust_abi.cache_digest", &format!("sha256:{lower}"), true).is_ok());
    assert!(sha256_digest("vocab desugarer_artifact.sha256", &lower, false).is_ok());
    let refused = sha256_digest(
        "provider dependency `p` artifact digest",
        &format!("sha256:{upper}"),
        true,
    );
    assert_eq!(
        refused,
        Err(
            "provider dependency `p` artifact digest must be a SHA-256 digest: `sha256:` and 64 lowercase \
                 hexadecimal characters"
                .to_owned()
        )
    );
    assert!(sha256_digest("rust_abi.cache_digest", &lower, true).is_err());
    let mut manifest = LibraryManifest::new("example/catalog", "1.0.0");
    let mut abi = LibraryRustAbi {
        schema_version: RUST_ABI_SCHEMA_VERSION,
        items: Vec::new(),
        cache_digest: Some(format!("{NATIVE_RECORD_REVISION}{upper}")),
        binding_paths: Default::default(),
        declarations: Default::default(),
    };
    manifest.rust_abi = Some(abi.clone());
    assert!(manifest.validate_contract().is_err());
    abi.cache_digest = Some(format!("{NATIVE_RECORD_REVISION}{lower}"));
    manifest.rust_abi = Some(abi);
    manifest.validate_contract()?;
    assert!(
        manifest
            .round_trip_checked_interface()?
            .contract_metadata
            .record_package
            .is_none()
    );
    let package = RecordPackageIdentity {
        registry_id: "sha256:3d7781b11f6b80f950bab17238cffa7c1f77b5e1f0e0dbbaa656149d9ffbffb0".to_owned(),
        scoped_name: "example/catalog".to_owned(),
    };
    manifest.contract_metadata.record_package = Some(package.clone());
    assert_eq!(
        manifest
            .round_trip_checked_interface()?
            .contract_metadata
            .record_package,
        Some(package.clone())
    );
    let mut invalid = manifest.clone();
    invalid
        .contract_metadata
        .record_package
        .as_mut()
        .ok_or("missing record package")?
        .registry_id = package.registry_id.to_ascii_uppercase();
    assert!(invalid.validate_contract().is_err());
    manifest.name = "consumer/alias".to_owned();
    assert!(
        manifest.validate_contract().is_err(),
        "consumer aliases cannot replace producer identity"
    );
    Ok(())
}

/// Keep vocabulary provenance and the predecessor semantic hash while refusing the retired record envelope.
#[test]
fn vocabulary_records_preserve_native_and_checked_provenance() -> Result<(), Box<dyn std::error::Error>> {
    use crate::library_manifest::LibraryManifestError;
    use internal_models_native::{library_fact_values, library_vocabulary_facts};
    use sha2::{Digest, Sha256};

    let decode = |value: &serde_json::Value| -> Result<VocabExports, LibraryManifestError> {
        let fields = library_fact_values::project(value).map_err(LibraryManifestError::Serialize)?;
        let typed = library_vocabulary_facts::encode(fields).map_err(LibraryManifestError::Serialize)?;
        VocabExports::decode_fact_value(&typed, "catalog")
    };
    let mut document = serde_json::json!({
        "metadata_version": 1,
        "unit_identity": "native-registration",
        "crate_path": "syntax/vocab.incn",
        "package_name": "catalog",
        "keyword_registrations": [],
        "dsl_surfaces": [],
        "provider_manifest": {"format_version": "V1", "modules": []},
        "desugarer_artifact": null,
    });
    let prior_native = fact_value::encode(&document)?;
    assert!(VocabExports::decode_fact_value(&prior_native, "catalog").is_err());
    let native = decode(&document)?;
    let native_typed = native.encode_fact_value()?;
    assert_eq!(VocabExports::decode_fact_value(&native_typed, "catalog")?, native);
    let restored = internal_models_native::library_fact_values::read_value(&native_typed)?;
    assert_eq!(
        library_fact_values::canonical_digest(restored)?,
        Sha256::digest(&prior_native).to_vec()
    );

    let mut rich = native.clone();
    rich.dsl_surfaces.push(
        incan_vocab::DslSurface::on_import("catalog").with_declaration(
            incan_vocab::DeclarationSurface::new("catalog")
                .with_declaration(incan_vocab::DeclarationSurface::new("row").in_block("catalog")),
        ),
    );
    rich.provider_manifest.modules.push(incan_vocab::ModuleExport {
        path: "catalog".into(),
        functions: vec![incan_vocab::FunctionExport {
            name: "rows".into(),
            return_type: Some(incan_vocab::TypeRef::Optional(Box::new(incan_vocab::TypeRef::Generic(
                "list".into(),
                vec![incan_vocab::TypeRef::Union(vec![
                    incan_vocab::TypeRef::Named("str".into()),
                    incan_vocab::TypeRef::Named("int".into()),
                ])],
            )))),
            ..incan_vocab::FunctionExport::default()
        }],
        ..incan_vocab::ModuleExport::default()
    });
    let prior_rich = fact_value::encode(&crate::library_manifest::wire::RawVocabExports::from_semantic(&rich))?;
    let typed_rich = rich.encode_fact_value()?;
    assert_eq!(VocabExports::decode_fact_value(&typed_rich, "catalog")?, rich);
    let restored = internal_models_native::library_fact_values::read_value(&typed_rich)?;
    assert_eq!(
        library_fact_values::canonical_digest(restored)?,
        Sha256::digest(&prior_rich).to_vec()
    );
    println!("vocabulary logical bytes {} -> {}", prior_rich.len(), typed_rich.len());

    let original = document.clone();
    document["desugarer_artifact"] = serde_json::json!({
        "unit_identity": "a".repeat(64), "artifact_kind": "NativeWorker",
        "abi_version": incan_vocab::VOCAB_SYNTAX_VERSION, "relative_path": "vocabulary/desugar",
        "sha256": "b".repeat(64),
    });
    let worker = decode(&document)?;
    assert!(worker.desugarer_artifact.is_some(), "native worker disappeared");
    assert_eq!(
        VocabExports::decode_fact_value(&worker.encode_fact_value()?, "catalog")?,
        worker
    );
    let artifact = document["desugarer_artifact"].clone();
    document = original;
    document
        .as_object_mut()
        .ok_or("expected vocabulary object")?
        .remove("unit_identity");
    let neither = document.clone();
    document["checked_source"] = serde_json::json!({ "export_digest": "c".repeat(64) });
    let checked = decode(&document)?;
    let roundtrip: serde_json::Value = fact_value::decode(&checked.encode_fact_value()?)?;
    assert_eq!(roundtrip, document);
    assert!(roundtrip.get("unit_identity").is_none());

    let mut both = document.clone();
    both["unit_identity"] = serde_json::json!("native-registration");
    let mut with_worker = document.clone();
    with_worker["desugarer_artifact"] = artifact;
    let mut different_provider = document.clone();
    different_provider["package_name"] = serde_json::json!("elsewhere");
    let mut noncanonical_path = document.clone();
    noncanonical_path["crate_path"] = serde_json::json!("syntax//vocab.incn");
    let mut wrong_digest = document;
    wrong_digest["checked_source"]["export_digest"] = serde_json::json!("C".repeat(64));
    for (description, untrusted) in [
        ("neither provenance", neither),
        ("both provenances", both),
        ("checked source with a worker", with_worker),
        ("different provider", different_provider),
        ("noncanonical entry", noncanonical_path),
        ("noncanonical export digest", wrong_digest),
    ] {
        assert!(decode(&untrusted).is_err(), "admitted {description}");
    }
    Ok(())
}
