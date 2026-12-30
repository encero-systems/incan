//! Frontend error boundary for typed library fact values.

use super::LibraryManifestError;
use internal_models_native::library_declaration_rows::{
    LibraryDeclarationKey, LibraryDeclarationKind, decode_library_declaration, decode_library_declaration_kind,
};
use internal_models_native::library_fact_families::RecordFamily;

/// Construct old-format bytes only inside existing preservation fixtures, never in a production publisher.
#[cfg(test)]
pub(crate) fn encode<T: serde::Serialize>(value: &T) -> Result<Vec<u8>, LibraryManifestError> {
    use internal_models_bindings::{
        RowRecord, Value, create_budget, crumb_message, empty_registry, encode_metadata,
        invocation_manifest_hash_projection_description, write_rows,
    };

    let fields =
        internal_models_native::library_fact_values::project(value).map_err(LibraryManifestError::Serialize)?;
    let encode = || -> Result<Vec<u8>, String> {
        let mut budget = create_budget(1_073_741_824, 16_777_216, 512).map_err(|error| crumb_message(&error))?;
        let encoded = encode_metadata(&fields, &mut budget).map_err(|error| crumb_message(&error))?;
        let registry = empty_registry(&mut budget).map_err(|error| crumb_message(&error))?;
        let row = RowRecord {
            key: b"libval\0".to_vec(),
            value: Value::Record(vec![internal_models_native::crumb_rows::required_value(
                b"value_",
                Value::Binary(encoded),
            )]),
        };
        write_rows(
            &vec![invocation_manifest_hash_projection_description()],
            &vec![row],
            &registry,
            false,
            &mut budget,
        )
        .map_err(|error| crumb_message(&error))
    };
    encode().map_err(LibraryManifestError::Serialize)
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
        let (identity, row) =
            decode_library_declaration_kind(kind, name, bytes).map_err(LibraryManifestError::Parse)?;
        return super::root_signature::read(kind, &row.signature, row.signature_positions.as_deref(), &identity)
            .map_err(LibraryManifestError::Parse);
    }
    if family == RecordFamily::InstallRecord.as_str() {
        let fields = super::install_record::project_typed_install_value(bytes)
            .map_err(LibraryManifestError::Parse)?
            .ok_or_else(|| super::install_record::unsupported_install_form(bytes))?;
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
