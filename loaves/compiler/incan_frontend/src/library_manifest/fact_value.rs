//! Frontend error boundary for typed library fact values.

use super::LibraryManifestError;
use internal_models_native::library_declaration_rows::{
    LibraryDeclarationKey, LibraryDeclarationKind, decode_library_declaration, decode_library_declaration_kind,
};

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
        let (_, row) = decode_library_declaration_kind(kind, name, bytes).map_err(LibraryManifestError::Parse)?;
        let names = (row.language == "incan" && kind == LibraryDeclarationKind::Enum)
            .then_some(row.storage.as_deref())
            .flatten();
        return super::signature_positions::decode_enum(row.signature, row.signature_positions, names)
            .map_err(LibraryManifestError::Parse);
    }
    decode(bytes)
}

/// Admit the scoped declaration's identity and restore its selected typed signature.
pub(crate) fn decode_scoped(
    key: &LibraryDeclarationKey,
    bytes: &[u8],
) -> Result<crate::api_metadata::ApiDeclaration, LibraryManifestError> {
    use crate::api_metadata::ApiDeclaration;
    use internal_models_native::library_error_declarations::{decode_error_alias_role, decode_error_case_path};

    let row = decode_library_declaration(key, bytes).map_err(LibraryManifestError::Parse)?;
    let names = (row.language == "incan" && key.kind == LibraryDeclarationKind::Enum)
        .then_some(row.storage.as_deref())
        .flatten();
    let mut declaration = super::signature_positions::decode_enum(row.signature, row.signature_positions, names)
        .map_err(LibraryManifestError::Parse)?;
    if row.language == "incan"
        && let Some(storage) = row.storage
    {
        match &mut declaration {
            ApiDeclaration::Enum(_) => {}
            ApiDeclaration::Model(model) => {
                model.error_path = decode_error_case_path(&storage).map_err(LibraryManifestError::Parse)?;
            }
            ApiDeclaration::TypeAlias(alias) => {
                alias.type_alias.is_error_case =
                    Some(decode_error_alias_role(&storage).map_err(LibraryManifestError::Parse)?);
            }
            _ => {
                return Err(LibraryManifestError::Parse(
                    "unexpected authored declaration adjunct".into(),
                ));
            }
        }
    }
    Ok(declaration)
}
