//! Frontend error boundary for typed library fact values.

use super::LibraryManifestError;
use internal_models_native::library_declaration_rows::{LibraryDeclarationKind, decode_library_declaration_kind};

/// Write a selected checked value under the compiler's library fact schema.
pub(crate) fn encode<T: serde::Serialize>(value: &T) -> Result<Vec<u8>, LibraryManifestError> {
    internal_models_native::library_fact_values::encode(value).map_err(LibraryManifestError::Serialize)
}

/// Restore a selected checked value under the compiler's library fact schema.
pub(crate) fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, LibraryManifestError> {
    internal_models_native::library_fact_values::decode(bytes).map_err(LibraryManifestError::Parse)
}

/// Admit the registered declaration model before opening its signature; other families have their own value row.
pub(crate) fn decode_named<T: serde::de::DeserializeOwned>(
    family: &str,
    name: &str,
    bytes: &[u8],
) -> Result<T, LibraryManifestError> {
    if let Some(kind) = LibraryDeclarationKind::from_name(family) {
        let (_, row) = decode_library_declaration_kind(kind, name, bytes).map_err(LibraryManifestError::Parse)?;
        return decode(row.positioned_signature.as_deref().unwrap_or(&row.signature));
    }
    decode(bytes)
}
