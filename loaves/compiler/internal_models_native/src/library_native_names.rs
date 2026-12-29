//! The native type-name model's archive binding; Incan owns its typed writer and reader.

use std::sync::LazyLock;

use internal_models_bindings::{Metadata, NativeAliasTarget, NativeTypeNames, Value};
use serde::Serialize;
use sha2::{Digest, Sha256};

/// Stable logical name of the independently selected native type-name index.
pub const TYPE_NAME_INDEX: &str = "native-type-names";
const MODEL: &str = "compiler.library.native-type-names/1";
static SCHEMA: LazyLock<Result<(Vec<u8>, Vec<u8>), String>> =
    LazyLock::new(|| crate::incan_call!(internal_models_bindings::native_type_names_schema()));
static ALIAS_SCHEMA: LazyLock<Result<(Vec<u8>, Vec<u8>), String>> =
    LazyLock::new(|| crate::incan_call!(internal_models_bindings::native_alias_target_schema()));
static NAME: LazyLock<[u8; 32]> = LazyLock::new(|| Sha256::digest(TYPE_NAME_INDEX).into());

/// The exact model the archive authenticates before reconstructing this selected row.
pub fn schema() -> Result<(&'static [u8], &'static [u8]), String> {
    SCHEMA
        .as_ref()
        .map(|(digest, selector)| (digest.as_slice(), selector.as_slice()))
        .map_err(Clone::clone)
}

/// Match the logical record name without reading its payload or any neighboring record.
pub fn name() -> &'static [u8; 32] {
    &NAME
}

/// Publish the already projected route cells under the fixed Incan model, preserving one traversal of each route.
pub fn encode<'a, P: Iterator<Item = (u64, u64, &'a str)>>(
    definitions: impl Iterator<Item = (&'a str, u64, u64)>,
    roots: impl Iterator<Item = (&'a str, u64, P)>,
) -> Result<Vec<u8>, String> {
    use internal_models_bindings::{IntegerValue, Value};
    let number = |value: u64| Value::Integer(IntegerValue::Unsigned(u128::from(value)));
    let definitions = Value::List(
        definitions
            .map(|(name, crate_id, local_id)| {
                Value::Tuple(vec![Value::Text(name.to_owned()), number(crate_id), number(local_id)])
            })
            .collect(),
    );
    let roots = Value::List(
        roots
            .map(|(name, crate_id, paths)| {
                let paths = paths
                    .map(|(owner, local, path)| {
                        Value::Tuple(vec![number(owner), number(local), Value::Text(path.to_owned())])
                    })
                    .collect();
                Value::Tuple(vec![Value::Text(name.to_owned()), number(crate_id), Value::List(paths)])
            })
            .collect(),
    );
    let mut encoded = schema()?.0.to_vec();
    encoded.extend(crate::incan_call!(internal_models_bindings::encode_native_type_names(
        definitions,
        roots
    ))?);
    Ok(encoded)
}

/// Admit an explicitly selected current index. Earlier generic and unknown forms have no decoder here.
pub fn decode(encoded: &[u8]) -> Result<NativeTypeNames, String> {
    let (expected, _) = schema()?;
    let Some(row) = encoded.strip_prefix(expected) else {
        let found = encoded.get(..32).unwrap_or(encoded);
        return Err(format!(
            "native type-name index has selected form {}; expected {MODEL} with form {}",
            crate::hex_text::hexlify(found),
            crate::hex_text::hexlify(expected),
        ));
    };
    crate::incan_call!(internal_models_bindings::decode_native_type_names(row.to_vec()))
}

/// The established semantic projection has named identities, even though its stored model uses typed routes.
#[derive(Serialize)]
struct Identity {
    crate_id: u64,
    local_id: u64,
}

/// Logical canonical facts only: this value has no publisher and is never retained in an archive.
#[derive(Serialize)]
struct SemanticNames {
    definitions: Vec<(String, Identity)>,
    roots: Vec<(String, u64, Vec<(Identity, String)>)>,
}

/// Restore the previous logical hashing contract for this model without accepting any earlier stored form.
pub(crate) fn metadata(encoded: &[u8]) -> Result<Option<Metadata>, String> {
    if !encoded.starts_with(schema()?.0) {
        return Ok(None);
    }
    let names = decode(encoded)?;
    let value = SemanticNames {
        definitions: names
            .definitions
            .into_iter()
            .map(|(name, crate_id, local_id)| (name, Identity { crate_id, local_id }))
            .collect(),
        roots: names
            .roots
            .into_iter()
            .map(|(name, crate_id, paths)| {
                let paths = paths
                    .into_iter()
                    .map(|(crate_id, local_id, path)| (Identity { crate_id, local_id }, path))
                    .collect();
                (name, crate_id, paths)
            })
            .collect(),
    };
    crate::library_fact_values::project(&value).map(Some)
}

/// The exact alias-target form selected by declaration storage; no predecessor metadata reader is retained.
pub fn alias_schema() -> Result<(&'static [u8], &'static [u8]), String> {
    ALIAS_SCHEMA
        .as_ref()
        .map(|(digest, selector)| (digest.as_slice(), selector.as_slice()))
        .map_err(Clone::clone)
}

/// Project the two alias facts once and let their Incan-owned model enforce their physical types.
pub fn encode_alias(type_params: &[String], target: &str) -> Result<Vec<u8>, String> {
    let binders = Value::List(type_params.iter().cloned().map(Value::Text).collect());
    let target = Value::Text(target.to_owned());
    let mut encoded = alias_schema()?.0.to_vec();
    encoded.extend(crate::incan_call!(
        internal_models_bindings::encode_native_alias_target(binders, target)
    )?);
    Ok(encoded)
}

/// Read the selected substitution facts without a generic metadata or earlier-payload fallback.
pub fn decode_alias(encoded: &[u8]) -> Result<NativeAliasTarget, String> {
    let (expected, _) = alias_schema()?;
    let Some(row) = encoded.strip_prefix(expected) else {
        return Err(format!(
            "native alias target has selected form {}; expected compiler.library.native-alias-target/1 with form {}",
            crate::hex_text::hexlify(encoded.get(..32).unwrap_or(encoded)),
            crate::hex_text::hexlify(expected),
        ));
    };
    crate::incan_call!(internal_models_bindings::decode_native_alias_target(row.to_vec()))
}
