//! Frontend error boundary for typed library fact values.

use super::LibraryManifestError;
use internal_models_native::library_declaration_rows::{
    LibraryDeclarationKey, LibraryDeclarationKind, decode_library_declaration, decode_library_declaration_kind,
};
use internal_models_native::library_fact_families::RecordFamily;

/// Write a selected checked value under the compiler's library fact schema.
pub(crate) fn encode<T: serde::Serialize>(value: &T) -> Result<Vec<u8>, LibraryManifestError> {
    internal_models_native::library_fact_values::encode(value).map_err(LibraryManifestError::Serialize)
}

/// Restore a selected checked value under the compiler's library fact schema.
pub(crate) fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, LibraryManifestError> {
    internal_models_native::library_fact_values::decode(bytes).map_err(LibraryManifestError::Parse)
}

/// Write a nested checked value under its declaring record's model.
pub(crate) fn encode_embedded<T: serde::Serialize>(value: &T) -> Result<Vec<u8>, LibraryManifestError> {
    use internal_models_native::library_fact_values::{encode_embedded, project};
    let fields = project(value).map_err(LibraryManifestError::Serialize)?;
    encode_embedded(&fields).map_err(LibraryManifestError::Serialize)
}

/// Restore a nested value after the declaring record has been admitted.
pub(crate) fn decode_embedded<T: serde::de::DeserializeOwned>(bytes: Vec<u8>) -> Result<T, LibraryManifestError> {
    use internal_models_native::library_fact_values::{read_embedded, restore};
    let fields = read_embedded(bytes).map_err(LibraryManifestError::Parse)?;
    restore(fields).map_err(LibraryManifestError::Parse)
}

/// Admit the registered declaration model before opening its signature; other families have their own value row.
pub(crate) fn decode_named<T: serde::de::DeserializeOwned>(
    family: &str,
    name: &str,
    bytes: &[u8],
) -> Result<T, LibraryManifestError> {
    if let Some(kind) = LibraryDeclarationKind::from_name(family) {
        let (identity, row) =
            decode_library_declaration_kind(kind, name, bytes).map_err(LibraryManifestError::Parse)?;
        if internal_models_native::library_checked_signature::is_typed(&row.signature) {
            return super::root_signature::read(kind, &row.signature, row.signature_positions.as_deref(), &identity)
                .map_err(LibraryManifestError::Parse);
        }
        return super::signature_positions::decode(row.signature, row.signature_positions, &identity)
            .map_err(LibraryManifestError::Parse);
    }
    if family == RecordFamily::InstallRecord.as_str()
        && let Some(fields) =
            super::install_record::project_typed_install_value(bytes).map_err(LibraryManifestError::Parse)?
    {
        return internal_models_native::library_fact_values::restore(fields).map_err(LibraryManifestError::Parse);
    }
    decode(bytes)
}

/// Admit the scoped declaration's identity and restore its selected typed signature.
pub(crate) fn decode_scoped<T: serde::de::DeserializeOwned>(
    key: &LibraryDeclarationKey,
    bytes: &[u8],
) -> Result<T, LibraryManifestError> {
    let row = decode_library_declaration(key, bytes).map_err(LibraryManifestError::Parse)?;
    super::signature_positions::decode(row.signature, row.signature_positions, &key.identity)
        .map_err(LibraryManifestError::Parse)
}
