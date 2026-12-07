use super::sha256_digest;
use crate::library_manifest::LibraryManifest;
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
    let absent = manifest.to_json_string()?;
    assert!(!absent.contains("record_package"));
    assert!(
        LibraryManifest::from_json_str(&absent)?
            .contract_metadata
            .record_package
            .is_none()
    );
    let package = RecordPackageIdentity {
        registry_id: "sha256:3d7781b11f6b80f950bab17238cffa7c1f77b5e1f0e0dbbaa656149d9ffbffb0".to_owned(),
        scoped_name: "example/catalog".to_owned(),
    };
    manifest.contract_metadata.record_package = Some(package.clone());
    let encoded = manifest.to_json_string()?;
    assert_eq!(
        LibraryManifest::from_json_str(&encoded)?
            .contract_metadata
            .record_package,
        Some(package.clone())
    );
    let retained = manifest.encode_retained()?;
    assert_eq!(
        LibraryManifest::decode_retained(&retained)?
            .contract_metadata
            .record_package,
        Some(package)
    );
    assert!(LibraryManifest::from_json_str(&encoded.replace("sha256:3d7781", "sha256:3D7781")).is_err());
    manifest.name = "consumer/alias".to_owned();
    assert!(
        manifest.to_json_string().is_err(),
        "consumer aliases cannot replace producer identity"
    );
    Ok(())
}

/// Keep native bytes while requiring one authenticated, non-executable provenance for checked source metadata.
#[test]
fn vocabulary_provenance_preserves_legacy_bytes_and_validates_checked_sources() -> Result<(), Box<dyn std::error::Error>>
{
    let manifest = LibraryManifest::new("catalog", "1.0.0");
    let mut document = serde_json::from_str::<serde_json::Value>(&manifest.to_json_string()?)?;
    let native = concat!(
        r#"{"metadata_version":1,"unit_identity":"native-registration","crate_path":"syntax/vocab.incn","#,
        r#""package_name":"catalog","keyword_registrations":[],"dsl_surfaces":[],"provider_manifest":{"format_version":"V1","modules":[]},"desugarer_artifact":null}"#
    );
    document["vocab"] = serde_json::from_str(native)?;
    let prior_native = LibraryManifest::encode_compiler_record_value(&document["vocab"])?;
    let legacy = LibraryManifest::from_json_str(&document.to_string())?;
    let legacy_vocab = legacy.vocab.as_ref().ok_or("legacy vocabulary disappeared")?;
    assert_eq!(legacy_vocab.to_json_string()?, native);
    assert_eq!(legacy_vocab.encode_compiler_record_value()?, prior_native);

    let original = document.clone();
    document["vocab"]["desugarer_artifact"] = serde_json::json!({
        "unit_identity": "a".repeat(64), "artifact_kind": "NativeWorker",
        "abi_version": incan_vocab::VOCAB_SYNTAX_VERSION, "relative_path": "vocabulary/desugar",
        "sha256": "b".repeat(64),
    });
    let worker = LibraryManifest::from_json_str(&document.to_string())?;
    assert!(
        worker
            .vocab
            .as_ref()
            .and_then(|vocab| vocab.desugarer_artifact.as_ref())
            .is_some(),
        "native worker disappeared"
    );
    let artifact = document["vocab"]["desugarer_artifact"].clone();
    document = original;
    document["vocab"]
        .as_object_mut()
        .ok_or("expected vocabulary object")?
        .remove("unit_identity");
    let neither = document.clone();
    document["vocab"]["checked_source"] = serde_json::json!({ "export_digest": "c".repeat(64) });
    let checked = LibraryManifest::from_json_str(&document.to_string())?;
    let roundtrip = serde_json::from_str::<serde_json::Value>(&checked.to_json_string()?)?;
    assert_eq!(roundtrip["vocab"], document["vocab"]);
    assert!(roundtrip["vocab"].get("unit_identity").is_none());

    let mut both = document.clone();
    both["vocab"]["unit_identity"] = serde_json::json!("native-registration");
    let mut with_worker = document.clone();
    with_worker["vocab"]["desugarer_artifact"] = artifact;
    let mut different_provider = document.clone();
    different_provider["vocab"]["package_name"] = serde_json::json!("elsewhere");
    let mut noncanonical_path = document.clone();
    noncanonical_path["vocab"]["crate_path"] = serde_json::json!("syntax//vocab.incn");
    let mut wrong_digest = document;
    wrong_digest["vocab"]["checked_source"]["export_digest"] = serde_json::json!("C".repeat(64));
    for (description, untrusted) in [
        ("neither provenance", neither),
        ("both provenances", both),
        ("checked source with a worker", with_worker),
        ("different provider", different_provider),
        ("noncanonical entry", noncanonical_path),
        ("noncanonical export digest", wrong_digest),
    ] {
        assert!(
            LibraryManifest::from_json_str(&untrusted.to_string()).is_err(),
            "admitted {description}"
        );
    }
    Ok(())
}
