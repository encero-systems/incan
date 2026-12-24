//! Validate the producer's versioned Incan registration at the ordinary library publication boundary.

use std::path::PathBuf;

use serde::Deserialize;

use crate::error::{CliError, CliResult};
use crate::unit::UnitDescription;
use incan_frontend::library_manifest::{VocabDesugarerArtifact, VocabExports, VocabProvenance};
use incan_loaf_names::physical;

/// The existing registration DTO accompanied by its producer identity and entry module.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PreparedRegistration {
    /// Project-relative vocabulary entry module, retained under the legacy descriptor field spelling.
    crate_path: String,
    /// The Loaf publishing these descriptors.
    package_name: String,
    /// RFC 124 identity of the producer's complete native registration unit.
    unit_identity: String,
    /// Descriptors computed by the producer's native Incan entry.
    metadata: incan_vocab::VocabMetadata,
    /// Verified native worker compiled from this entry, when custom expansion was requested.
    #[serde(default)]
    worker: Option<VocabDesugarerArtifact>,
}

/// Read a prepared registration without running any producer code in the compiler or its consumers.
/// The published manifest retains the supported schema and validates descriptor contents through its normal reader.
pub(crate) fn prepared_registration(unit: &UnitDescription) -> CliResult<Option<VocabExports>> {
    let Some(path) = &unit.vocab else {
        return Ok(None);
    };
    let bytes = std::fs::read(path)
        .map_err(|error| CliError::failure(format!("cannot read vocabulary {}: {error}", path.display())))?;
    let prepared: PreparedRegistration = serde_json::from_slice(&bytes)
        .map_err(|error| CliError::failure(format!("invalid vocabulary {}: {error}", path.display())))?;
    require_schema_version(prepared.metadata.metadata_version)?;
    if prepared.package_name != unit.package {
        return Err(CliError::failure("vocabulary registration belongs to another Loaf"));
    }
    if prepared.unit_identity.len() != 64 || !prepared.unit_identity.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(CliError::failure("vocabulary unit identity must be a SHA-256 digest"));
    }
    if prepared.metadata.desugarer.is_some() && prepared.worker.is_none() {
        return Err(CliError::failure(
            "vocabulary registration requires a compiled native desugar export",
        ));
    }
    Ok(Some(registration_exports(
        prepared.metadata,
        VocabProvenance::Native {
            unit_identity: prepared.unit_identity,
        },
        prepared.crate_path,
        prepared.package_name,
        prepared.worker,
    )))
}

/// Require the registration schema understood by the manifest reader.
fn require_schema_version(version: u32) -> CliResult<()> {
    if version != incan_vocab::VOCAB_METADATA_VERSION {
        return Err(CliError::failure(format!(
            "vocabulary schema version {version}; supported version {}",
            incan_vocab::VOCAB_METADATA_VERSION,
        )));
    }
    Ok(())
}

/// Project the registration descriptors into the common manifest representation.
fn registration_exports(
    metadata: incan_vocab::VocabMetadata,
    provenance: VocabProvenance,
    crate_path: String,
    package_name: String,
    desugarer_artifact: Option<VocabDesugarerArtifact>,
) -> VocabExports {
    VocabExports {
        metadata_version: metadata.metadata_version,
        provenance,
        crate_path,
        package_name,
        keyword_registrations: metadata.keyword_registrations,
        dsl_surfaces: metadata.dsl_surfaces,
        provider_manifest: metadata.library_manifest,
        desugarer_artifact,
    }
}

/// Resolve an existing authored vocabulary under the package root before collection or capture.
pub(super) fn selected_vocabulary_source(unit: &UnitDescription) -> CliResult<Option<PathBuf>> {
    let Some(entry) = &unit.vocab_entry else {
        return Ok(None);
    };
    let root = physical(&unit.project_root).map_err(|error| {
        CliError::failure(format!(
            "cannot resolve project {}: {error}",
            unit.project_root.display()
        ))
    })?;
    let source = root.join(entry);
    let source = physical(&source).map_err(|error| {
        CliError::failure(format!(
            "cannot resolve vocabulary source {}: {error}",
            source.display()
        ))
    })?;
    if !source.starts_with(&root) || !source.is_file() || source.extension() != Some(std::ffi::OsStr::new("incn")) {
        return Err(CliError::failure(format!(
            "checked vocabulary source must be an Incan file in {}: {}",
            root.display(),
            source.display()
        )));
    }
    Ok(Some(source))
}
