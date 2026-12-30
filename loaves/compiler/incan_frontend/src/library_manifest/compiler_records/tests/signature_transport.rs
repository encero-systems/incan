//! Typed signature transport and explicit selected-form admission.

use std::fs;

use super::super::authored_record;
use super::{FACT_SET_EXTENSION, FactSetReceipt, PRICES, PublishedFactSet, manifest, sha256_hex};
use crate::library_manifest::{checked_signature, fact_value, root_signature};

/// A packed directory requires its admitted atlas locator and retains the original logical declaration bytes.
pub(super) fn check_typed_signature_transport() -> Result<(), Box<dyn std::error::Error>> {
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
        assert_eq!(verified.read(&record.key())?, Some(record.value.clone()));
        let Some(kind) =
            internal_models_native::library_declaration_rows::LibraryDeclarationKind::from_name(record.family.as_str())
        else {
            continue;
        };
        let (identity, row) = internal_models_native::library_declaration_rows::decode_library_declaration_kind(
            kind,
            &record.name,
            &record.value,
        )?;
        if row.signature.len() < 40 || !row.signature.starts_with(b"INC") {
            continue;
        }
        let known = hex::encode(&row.signature[8..40]);
        let mut unknown = row.signature.clone();
        unknown[8] ^= 1;
        let found = hex::encode(&unknown[8..40]);
        let refusal = if row.signature.starts_with(b"INCEXP01") {
            root_signature::read::<serde_json::Value>(kind, &unknown, row.signature_positions.as_deref(), &identity)
                .err()
                .ok_or("an unknown root signature model was accepted")?
        } else {
            checked_signature::restore::<serde_json::Value>(&unknown, row.signature_positions.as_deref(), &identity)
                .err()
                .ok_or("an unknown checked signature model was accepted")?
        };
        assert!(
            refusal.contains(&found) && refusal.contains(&known) && refusal.contains("expected"),
            "{refusal}"
        );
        if row.signature.starts_with(b"INCSIG01") {
            use crate::typechecker::CheckedCellProjection;
            let cell = crate::typechecker::to_cell(internal_models_native::library_checked_signature::decode(
                &row.signature,
            )?)?;
            let declaration = crate::api_metadata::ApiDeclaration::restore(cell)?;
            let key = internal_models_native::library_declaration_rows::LibraryDeclarationKey { kind, identity };
            let unpositioned =
                authored_record("prices", key.clone(), Some(&declaration), None, true, Vec::new(), None)?;
            let restored: crate::api_metadata::ApiDeclaration = fact_value::decode_scoped(&key, &unpositioned.value)?;
            assert_eq!(serde_json::to_value(&restored)?, serde_json::to_value(&declaration)?);
        }
    }
    Ok(())
}
