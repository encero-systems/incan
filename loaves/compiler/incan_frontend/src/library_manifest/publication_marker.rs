//! Typed publication identity and transport receipts for a baked compiler record set.

use internal_models_native::library_fact_values::{decode_library_header, encode_library_header, project, restore};
use serde::Deserialize;
use serde_json::{Value, json};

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
        let fields = decode_library_header(&bytes.to_vec()).map_err(LibraryManifestError::Parse)?;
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
        let vocabulary = self.vocab.as_ref().map(|value| {
            json!({
                "metadata_version": value.metadata_version,
                "desugarer_artifact": value.desugarer_artifact,
            })
        });
        let rust_abi = self
            .rust_abi
            .as_ref()
            .map(|value| json!({"cache_digest": value.cache_digest}));
        let fields = json!({
            "name": self.name,
            "version": self.version,
            "install_record_digest": self.contract_metadata.install_record_digest,
            "executable_digest": self.contract_metadata.executable_representation.as_ref().map(|value| &value.content_digest),
            "vocab": vocabulary,
            "rust_abi": rust_abi,
            "contract_metadata": {"provider": {"active_features": self.contract_metadata.provider.active_features}},
            "public_rust_surface": surface,
        });
        let value = project(&fields).map_err(LibraryManifestError::Serialize)?;
        encode_library_header(&value).map_err(LibraryManifestError::Serialize)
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
