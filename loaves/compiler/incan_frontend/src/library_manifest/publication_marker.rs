//! The small transport marker Oven reads before it selects a baked compiler record set.

use serde::Deserialize;
use serde_json::{Value, json};

use super::{LibraryManifest, LibraryManifestError};

const SCHEMA: &str = "incan.library-publication/2";

/// Identity needed to open the associated compiler record set, independent of every declaration's facts.
#[derive(Deserialize)]
pub struct PublishedLibraryMarker {
    schema: String,
    /// Name of the defining Loaf.
    pub name: String,
}

impl PublishedLibraryMarker {
    /// Accept only the producer's publication marker at a compiled-library boundary.
    pub fn decode(bytes: &[u8]) -> Result<Self, LibraryManifestError> {
        let value: Self =
            serde_json::from_slice(bytes).map_err(|error| LibraryManifestError::Parse(error.to_string()))?;
        if value.schema != SCHEMA || value.name.is_empty() {
            return Err(LibraryManifestError::Invalid(
                "unsupported library publication marker".into(),
            ));
        }
        Ok(value)
    }
}

impl LibraryManifest {
    /// Write only package selection and worker logistics here. All checked type and contract facts live in records.
    pub fn encode_publication_marker(&self) -> Result<String, LibraryManifestError> {
        self.marker_with_native_cache_header(None)
    }

    /// State which independently shipped Rust ABI cache version the standard native reader still accepts.
    pub(super) fn marker_with_native_cache_header(
        &self,
        native_cache_header: Option<String>,
    ) -> Result<String, LibraryManifestError> {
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
        let mut marker = json!({
            "schema": SCHEMA,
            "name": self.name,
            "version": self.version,
            "install_record_digest": self.contract_metadata.install_record_digest,
            "executable_digest": self.contract_metadata.executable_representation.as_ref().map(|value| &value.content_digest),
            "vocab": vocabulary,
            "rust_abi": rust_abi,
            "contract_metadata": {"provider": {"active_features": self.contract_metadata.provider.active_features}},
            "public_rust_surface": surface,
        });
        if let Some(header) = native_cache_header {
            marker["rust_abi_cache_header"] = Value::String(header);
        }
        serde_json::to_string(&marker).map_err(serialization_error)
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
