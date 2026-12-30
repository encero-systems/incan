//! The compiler's library record and its independent publication fields (RFC 179).

use std::collections::BTreeSet;
use std::sync::LazyLock;

use internal_models_bindings::{
    Description, IntegerValue, Projection, Value, ValueField, description_hash, value_hash,
};

use crate::crumb_rows::{ModelField, field_value, model_description, operation_budget, required_value};
use crate::graph_crumb_fields::{decode_graph_row, encode_graph_row};

const ROOT: &[u8] = b"libmet\0";
const CACHE: &[u8] = b"cache_";
const CRATE: &[u8] = b"crate_";
const DECLARED: &[u8] = b"cached";
const FORMAT: &[u8] = b"format";
const NAME: &[u8] = b"name__";
const UNIONS: &[u8] = b"native";
const OPERATIONS: &[u8] = b"oper__";
const MANIFEST: &[u8] = b"payloa";
const RUST_PATHS: &[u8] = b"rpaths";
const TOOLCHAIN: &[u8] = b"toolch";
const VERSION: &[u8] = b"vers__";
const VOCABULARY: &[u8] = b"vocab_";

static DESCRIPTION: LazyLock<Description> = LazyLock::new(|| {
    model_description(
        ROOT,
        "compiler.library.library/2",
        &[
            ModelField::new(CACHE, "rust_abi_cache_digest", "option<string>"),
            ModelField::new(DECLARED, "rust_abi_cache_declared", "boolean"),
            ModelField::new(CRATE, "native_crate", "string"),
            ModelField::new(FORMAT, "manifest_format", "u32"),
            ModelField::new(NAME, "name", "string"),
            ModelField::new(UNIONS, "native_unions", "boolean"),
            ModelField::new(OPERATIONS, "provider_operations", "boolean"),
            ModelField::non_canonical(MANIFEST, "manifest_digest", "string"),
            ModelField::new(RUST_PATHS, "rust_paths", "list<string>"),
            ModelField::non_canonical(TOOLCHAIN, "incan_version", "string"),
            ModelField::non_canonical(VERSION, "version", "string"),
            ModelField::new(VOCABULARY, "vocabulary", "boolean"),
        ],
    )
});
static SCHEMA: LazyLock<Result<Vec<u8>, String>> = LazyLock::new(|| {
    description_hash(&DESCRIPTION.metadata, &mut operation_budget(0)?, false)
        .map(|hash| hash.digest)
        .map_err(|error| internal_models_bindings::crumb_message(&error))
});

/// The library-level inventory kept independent of its declaration, body and documentation records.
pub struct LibraryMetadata {
    /// The defining library identity.
    pub name: String,
    /// The native crate the library was compiled as, which consumers bind and name its items by.
    pub native_crate: String,
    /// Publication version supplied by the Loaf manifest.
    pub version: String,
    /// Toolchain that checked the publication.
    pub incan_version: String,
    /// Ownership and declaration contract version used by existing semantic readers.
    pub manifest_format: u32,
    /// Exact companion artifact generation named in the portable publication receipt.
    pub manifest_digest: String,
    /// This library contributes parser vocabulary.
    pub vocabulary: bool,
    /// This library contributes compiled provider operations.
    pub provider_operations: bool,
    /// This library owns a native union layout.
    pub native_unions: bool,
    /// Native public item paths indexed by this publisher.
    pub rust_paths: BTreeSet<String>,
    /// This publication names an indexed native declaration set.
    pub rust_abi_cache_declared: bool,
    /// The independently authenticated native declaration set selected by this library.
    pub rust_abi_cache_digest: Option<String>,
}

/// Write the typed library record, binding it to the full description hash used by admission.
pub fn encode_library_metadata(value: LibraryMetadata) -> Result<Vec<u8>, String> {
    let mut encoded = library_metadata_schema_hash()?.to_vec();
    encoded.extend(encode_graph_row(ROOT, &DESCRIPTION, value.into_fields())?);
    Ok(encoded)
}

/// Decode one library record under its expected full schema and read no declaration records.
pub fn decode_library_metadata(encoded: &[u8], key: &str) -> Result<LibraryMetadata, String> {
    LibraryMetadata::from_fields(admitted_fields(encoded, key)?)
}

/// Return the library's exact admitted fields and model to the COMIC view.
pub fn inspect_library_metadata(
    encoded: &[u8],
    key: &str,
) -> Result<(Description, internal_models_bindings::RowRecord), String> {
    Ok((
        DESCRIPTION.clone(),
        internal_models_bindings::RowRecord {
            key: ROOT.to_vec(),
            value: Value::Record(admitted_fields(encoded, key)?),
        },
    ))
}

/// Hash the actual typed library value, separately binding its model description for both projections.
pub fn library_metadata_hash(encoded: &[u8], key: &str, canonical: bool) -> Result<(&'static [u8], Vec<u8>), String> {
    let fields = admitted_fields(encoded, key)?;
    let projection = if canonical {
        Projection::Canonical
    } else {
        Projection::Object
    };
    let hash = value_hash(Value::Record(fields), &projection, &mut operation_budget(0)?, false)
        .map_err(|error| internal_models_bindings::crumb_message(&error))?;
    Ok((library_metadata_schema_hash()?, hash.digest))
}

/// Authenticate the full declared shape before projecting any library fields.
fn admitted_fields(encoded: &[u8], key: &str) -> Result<Vec<ValueField>, String> {
    let expected = library_metadata_schema_hash()?;
    let (actual, encoded) = encoded.split_at_checked(expected.len()).ok_or_else(|| {
        format!(
            "truncated schema for record `{key}` (library), expected {}",
            crate::hex_text::hexlify(expected)
        )
    })?;
    if actual != expected {
        return Err(format!(
            "unknown schema for record `{key}` (library): recorded {}, expected {}",
            crate::hex_text::hexlify(actual),
            crate::hex_text::hexlify(expected)
        ));
    }
    decode_graph_row(encoded, ROOT, &DESCRIPTION, 12)
}

/// Reuse the registered library description hash across all publications and lookups.
pub fn library_metadata_schema_hash() -> Result<&'static [u8], String> {
    SCHEMA.as_ref().map(Vec::as_slice).map_err(Clone::clone)
}

/// Return the selector of the library metadata description used in a Crumb reference envelope.
pub fn library_metadata_schema_selector() -> &'static [u8] {
    ROOT
}

impl LibraryMetadata {
    /// Preserve all publication fields while omitting them from the canonical projection.
    fn into_fields(self) -> Vec<ValueField> {
        vec![
            required_value(
                CACHE,
                self.rust_abi_cache_digest
                    .map_or(Value::NoneValue, |digest| Value::Some(vec![Value::Text(digest)])),
            ),
            required_value(DECLARED, Value::Boolean(self.rust_abi_cache_declared)),
            required_value(CRATE, Value::Text(self.native_crate)),
            required_value(
                FORMAT,
                Value::Integer(IntegerValue::Unsigned(u128::from(self.manifest_format))),
            ),
            required_value(NAME, Value::Text(self.name)),
            required_value(UNIONS, Value::Boolean(self.native_unions)),
            required_value(OPERATIONS, Value::Boolean(self.provider_operations)),
            field_value(MANIFEST, Value::Text(self.manifest_digest), false),
            required_value(
                RUST_PATHS,
                Value::List(self.rust_paths.into_iter().map(Value::Text).collect()),
            ),
            field_value(TOOLCHAIN, Value::Text(self.incan_version), false),
            field_value(VERSION, Value::Text(self.version), false),
            required_value(VOCABULARY, Value::Boolean(self.vocabulary)),
        ]
    }

    /// Move the independently admitted library fields into the compiler's inventory projection.
    fn from_fields(fields: Vec<ValueField>) -> Result<Self, String> {
        let values = fields.into_iter().map(|field| field.value).collect::<Vec<_>>();
        let Ok(
            [
                cache,
                Value::Boolean(rust_abi_cache_declared),
                Value::Text(native_crate),
                Value::Integer(IntegerValue::Unsigned(format)),
                Value::Text(name),
                Value::Boolean(native_unions),
                Value::Boolean(provider_operations),
                Value::Text(manifest_digest),
                Value::List(rust_paths),
                Value::Text(incan_version),
                Value::Text(version),
                Value::Boolean(vocabulary),
            ],
        ) = <[Value; 12]>::try_from(values)
        else {
            return Err("invalid library record fields".into());
        };
        let rust_abi_cache_digest = match cache {
            Value::NoneValue => None,
            Value::Some(items) => {
                let Ok([Value::Text(digest)]) = <[Value; 1]>::try_from(items) else {
                    return Err("invalid Rust ABI cache digest".into());
                };
                Some(digest)
            }
            _ => return Err("invalid Rust ABI cache digest field".into()),
        };
        let rust_paths = rust_paths
            .into_iter()
            .map(|path| match path {
                Value::Text(path) => Ok(path),
                _ => Err("invalid library native path".to_owned()),
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            name,
            native_crate,
            version,
            incan_version,
            manifest_digest,
            manifest_format: u32::try_from(format).map_err(|error| error.to_string())?,
            vocabulary,
            provider_operations,
            native_unions,
            rust_paths,
            rust_abi_cache_declared,
            rust_abi_cache_digest,
        })
    }
}

/// Borrow the registered current root and its exact description for publication field-index admission.
pub(crate) fn publication_model() -> Result<(&'static [u8], &'static Description), String> {
    Ok((ROOT, &DESCRIPTION))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A library record names the crate its producer compiled, and a record of the earlier form, which named none, is
    /// not this record: its schema is unknown to the reader, so the library it belongs to is built again.
    #[test]
    fn the_native_crate_is_recorded_and_an_earlier_form_is_not_read() -> Result<(), String> {
        let record = || LibraryMetadata {
            name: "duo".to_owned(),
            native_crate: "__incan_lib_duo".to_owned(),
            version: "0.1.0".to_owned(),
            incan_version: "test".to_owned(),
            manifest_format: 1,
            manifest_digest: "digest".to_owned(),
            vocabulary: false,
            provider_operations: false,
            native_unions: false,
            rust_paths: BTreeSet::new(),
            rust_abi_cache_declared: false,
            rust_abi_cache_digest: None,
        };
        let decoded = decode_library_metadata(&encode_library_metadata(record())?, "duo")?;
        assert_eq!(decoded.native_crate, "__incan_lib_duo");
        let earlier = model_description(ROOT, "compiler.library.library/1", &fields_before_the_crate());
        let schema = description_hash(&earlier.metadata, &mut operation_budget(0)?, false)
            .map_err(|error| internal_models_bindings::crumb_message(&error))?
            .digest;
        let fields = record()
            .into_fields()
            .into_iter()
            .filter(|field| field.identity != CRATE)
            .collect();
        let mut encoded = schema;
        encoded.extend(encode_graph_row(ROOT, &earlier, fields)?);
        let refused = decode_library_metadata(&encoded, "duo").err().unwrap_or_default();
        assert!(refused.contains("unknown schema"), "{refused}");
        Ok(())
    }

    /// The fields of the earlier library record, which named no native crate.
    fn fields_before_the_crate() -> Vec<ModelField> {
        vec![
            ModelField::new(CACHE, "rust_abi_cache_digest", "option<string>"),
            ModelField::new(DECLARED, "rust_abi_cache_declared", "boolean"),
            ModelField::new(FORMAT, "manifest_format", "u32"),
            ModelField::new(NAME, "name", "string"),
            ModelField::new(UNIONS, "native_unions", "boolean"),
            ModelField::new(OPERATIONS, "provider_operations", "boolean"),
            ModelField::non_canonical(MANIFEST, "manifest_digest", "string"),
            ModelField::new(RUST_PATHS, "rust_paths", "list<string>"),
            ModelField::non_canonical(TOOLCHAIN, "incan_version", "string"),
            ModelField::non_canonical(VERSION, "version", "string"),
            ModelField::new(VOCABULARY, "vocabulary", "boolean"),
        ]
    }
}
