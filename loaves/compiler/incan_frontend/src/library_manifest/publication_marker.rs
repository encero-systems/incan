//! Typed publication identity and transport receipts for a baked compiler record set.

use internal_models_native::library_fact_values::{
    LibraryDesugarer, LibraryHeader, encode_library_header, restore, select_library_header,
};
use serde::Deserialize;
use serde_json::Value;

use super::{LibraryManifest, LibraryManifestError};

/// Identity needed to open the associated compiler record set, independent of every declaration's facts.
#[derive(Deserialize)]
pub struct LibraryPublicationHeader {
    /// Name of the defining Loaf.
    pub name: String,
    /// Exact selected compilation install record, when this publication carries one.
    pub install_record_digest: Option<String>,
}

impl LibraryPublicationHeader {
    /// Admit the typed header before using its library identity.
    pub fn decode(bytes: &[u8]) -> Result<Self, LibraryManifestError> {
        let selectors = vec!["name".to_owned(), "install_record_digest".to_owned()];
        let fields = select_library_header(&bytes.to_vec(), &selectors).map_err(LibraryManifestError::Parse)?;
        let value: Self = restore(fields).map_err(LibraryManifestError::Parse)?;
        if value.name.is_empty() {
            return Err(LibraryManifestError::Invalid("library publication has no name".into()));
        }
        Ok(value)
    }
}

impl LibraryManifest {
    /// Write only package selection and worker logistics here. All checked type and contract facts live in records.
    pub fn publication_header(&self) -> Result<Vec<u8>, LibraryManifestError> {
        self.validate_contract()?;
        let surface = self.contract_metadata.api.is_none()
            || contains_rust_surface(&serde_json::to_value(&self.exports).map_err(serialization_error)?)
            || contains_rust_surface(&serde_json::to_value(&self.contract_metadata.api).map_err(serialization_error)?)
            || contains_rust_surface(
                &serde_json::to_value(&self.contract_metadata.identity_graph).map_err(serialization_error)?,
            );
        let desugarer = self
            .vocab
            .as_ref()
            .and_then(|vocab| vocab.desugarer_artifact.as_ref())
            .map(|artifact| {
                let Value::String(kind) = serde_json::to_value(artifact.artifact_kind).map_err(serialization_error)?
                else {
                    return Err(LibraryManifestError::Serialize(
                        "invalid desugarer artifact kind".into(),
                    ));
                };
                Ok(LibraryDesugarer {
                    unit_identity: Some(artifact.unit_identity.clone()),
                    artifact_kind: Some(kind),
                    abi_version: Some(i64::from(artifact.abi_version)),
                    relative_path: Some(artifact.relative_path.clone()),
                    sha256: Some(artifact.sha256.clone()),
                })
            })
            .transpose()?;
        let header = LibraryHeader {
            name: self.name.clone(),
            version: self.version.clone(),
            install_record_digest: self.contract_metadata.install_record_digest.clone(),
            executable_digest: self
                .contract_metadata
                .executable_representation
                .as_ref()
                .map(|value| value.content_digest.clone()),
            desugarer,
            vocabulary_version: self.vocab.as_ref().map(|value| i64::from(value.metadata_version)),
            rust_abi_digest: self.rust_abi.as_ref().and_then(|value| value.cache_digest.clone()),
            active_features: self
                .contract_metadata
                .provider
                .active_features
                .iter()
                .cloned()
                .collect(),
            public_rust_surface: surface,
        };
        encode_library_header(&header).map_err(LibraryManifestError::Serialize)
    }
}

/// Preserve the existing conservative Rust provenance test at the producer that owns the checked facts.
fn contains_rust_surface(value: &Value) -> bool {
    if let Some(fields) = value.as_object() {
        fields.contains_key("RustPath")
            || fields.get("kind").and_then(Value::as_str) == Some("rust_crate")
            || fields
                .get("target_path")
                .and_then(Value::as_array)
                .and_then(|path| path.first())
                .and_then(Value::as_str)
                == Some("rust")
            || fields.values().any(contains_rust_surface)
    } else {
        value
            .as_array()
            .is_some_and(|members| members.iter().any(contains_rust_surface))
    }
}

/// Report a marker projection that could not be encoded from its checked inputs.
fn serialization_error(error: serde_json::Error) -> LibraryManifestError {
    LibraryManifestError::Serialize(error.to_string())
}
