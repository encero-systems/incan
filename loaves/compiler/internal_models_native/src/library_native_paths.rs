//! The native path index's declared model and its compiler-facing lookup facts.

use std::sync::LazyLock;

use incan_lang::interop::metadata::RustSizeEvidence;
use internal_models_bindings::{Metadata, NativeIndexAlias, Value};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::library_declaration_rows::LibraryDeclarationKind;

/// Stable logical record name; changing its stored model does not rename the lookup.
pub const NATIVE_PATH_INDEX: &str = "native-paths/4";
const MODEL: &str = "compiler.library.native-path-index/1";
static SCHEMA: LazyLock<Result<(Vec<u8>, Vec<u8>), String>> =
    LazyLock::new(|| crate::incan_call!(internal_models_bindings::native_paths_schema()));
static NAME: LazyLock<[u8; 32]> = LazyLock::new(|| Sha256::digest(NATIVE_PATH_INDEX).into());

/// Alias substitution and independently checked native layout evidence, without the nominal signature.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeAlias {
    /// Type binders in substitution order.
    pub type_params: Vec<String>,
    /// Native target before substituting the caller's arguments.
    pub target: String,
    /// Sized evidence for the alias before target expansion.
    pub native_sized: Option<RustSizeEvidence>,
    /// MetaSized evidence for the same alias.
    pub native_meta_sized: Option<RustSizeEvidence>,
}

/// The exact type-name index this native extraction selected.
#[derive(Debug, Deserialize, Serialize)]
pub struct NativeIndexReference {
    /// Library that publishes the shared type-name routes.
    pub library: String,
    /// Exact authenticated record revision within that library.
    pub revision: String,
}

/// Selected path-index facts. Native lookup maps take ownership after this single model admission.
#[derive(Serialize)]
pub struct NativePaths {
    /// Source path, registered kind, and distinct definition identity when the path is an alias.
    pub declarations: Vec<(String, LibraryDeclarationKind, Option<String>)>,
    /// Small alias projection, or explicit evidence that a known path is not a type alias.
    pub metadata: Vec<(String, Option<NativeAlias>)>,
    /// The extraction's selected type-name index.
    pub type_index: Option<NativeIndexReference>,
    /// Definition owners carried by this set.
    pub embedded_owners: Vec<String>,
    /// Physical owner selected for embedded definitions, when present.
    pub embedded_home: Option<String>,
    /// Record key and exact revision, in key order.
    pub revisions: Vec<(String, String)>,
}

/// The model and selector used both by publication and by archive reconstruction.
pub fn schema() -> Result<(&'static [u8], &'static [u8]), String> {
    SCHEMA
        .as_ref()
        .map(|(digest, selector)| (digest.as_slice(), selector.as_slice()))
        .map_err(Clone::clone)
}

/// Match this registered supplement without opening another record.
pub fn name() -> &'static [u8; 32] {
    &NAME
}

/// Bind six already projected groups to the Incan-owned model, without rewalking the native route lists.
fn encode_values([declarations, aliases, type_index, owners, home, revisions]: [Value; 6]) -> Result<Vec<u8>, String> {
    let mut encoded = schema()?.0.to_vec();
    encoded.extend(crate::incan_call!(internal_models_bindings::encode_native_paths(
        declarations,
        aliases,
        type_index,
        owners,
        home,
        revisions,
    ))?);
    Ok(encoded)
}

/// Restore only this declared model. An earlier generic form is never interpreted as a path index.
pub fn decode(encoded: &[u8]) -> Result<NativePaths, String> {
    let (expected, _) = schema()?;
    let Some(row) = encoded.strip_prefix(expected) else {
        return Err(format!(
            "native path index has selected form {}; expected {MODEL} with form {}",
            crate::hex_text::hexlify(encoded.get(..32).unwrap_or(encoded)),
            crate::hex_text::hexlify(expected),
        ));
    };
    let paths = crate::incan_call!(internal_models_bindings::decode_native_paths(row.to_vec()))?;
    let declarations = paths
        .declarations
        .into_iter()
        .map(|(path, slot, identity)| {
            let slot = usize::try_from(slot).map_err(|error| error.to_string())?;
            let kind = LibraryDeclarationKind::from_slot(slot).ok_or("unregistered native declaration kind")?;
            Ok((path, kind, identity))
        })
        .collect::<Result<_, String>>()?;
    let metadata = paths
        .metadata
        .into_iter()
        .map(|(path, alias)| Ok((path, alias.map(alias_facts).transpose()?)))
        .collect::<Result<_, String>>()?;
    Ok(NativePaths {
        declarations,
        metadata,
        type_index: paths
            .type_index
            .map(|(library, revision)| NativeIndexReference { library, revision }),
        embedded_owners: paths.embedded_owners,
        embedded_home: paths.embedded_home,
        revisions: paths.revisions,
    })
}

/// Keep the established logical facts digest while changing only the stored representation.
pub(crate) fn metadata(encoded: &[u8]) -> Result<Option<Metadata>, String> {
    if !encoded.starts_with(schema()?.0) {
        return Ok(None);
    }
    crate::library_fact_values::project(&decode(encoded)?).map(Some)
}

/// Restore the alias's independent layout obligations, refusing contradictory evidence.
fn alias_facts(alias: NativeIndexAlias) -> Result<NativeAlias, String> {
    Ok(NativeAlias {
        type_params: alias.type_params,
        target: alias.target,
        native_sized: size(alias.size_known, alias.size_required)?,
        native_meta_sized: size(alias.meta_known, alias.meta_required)?,
    })
}

/// An absent, closed, or dependent layout answer is one fact, never two competing authorities.
fn size(known: Option<bool>, required: Option<String>) -> Result<Option<RustSizeEvidence>, String> {
    match (known, required) {
        (None, None) => Ok(None),
        (Some(answer), None) => Ok(Some(RustSizeEvidence::Known(answer))),
        (None, Some(path)) => Ok(Some(RustSizeEvidence::Requires(path))),
        _ => Err("contradictory native alias layout evidence".into()),
    }
}

/// Project the selected native path groups directly into their declared Crumb fields, consuming owned spellings.
pub fn encode(
    declarations: Vec<(&str, LibraryDeclarationKind, Option<&str>)>,
    metadata: Vec<(&str, Option<NativeAlias>)>,
    type_index: Option<&NativeIndexReference>,
    owners: Vec<String>,
    home: Option<String>,
    revisions: Vec<(String, String)>,
) -> Result<Vec<u8>, String> {
    use internal_models_bindings::{IntegerValue, Value};

    let declarations = declarations
        .into_iter()
        .map(|(path, kind, definition)| {
            let slot = u64::try_from(kind.slot()).map_err(|error| error.to_string())?;
            Ok(Value::Tuple(vec![
                Value::Text(path.to_owned()),
                Value::Integer(IntegerValue::Unsigned(u128::from(slot))),
                native_option(definition.map(|value| Value::Text(value.to_owned()))),
            ]))
        })
        .collect::<Result<_, String>>()?;
    let aliases = metadata
        .into_iter()
        .map(|(path, alias)| {
            let alias = alias.map(|alias| {
                let (known, required) = native_size(alias.native_sized);
                let (meta_known, meta_required) = native_size(alias.native_meta_sized);
                Value::Tuple(vec![
                    Value::List(alias.type_params.into_iter().map(Value::Text).collect()),
                    Value::Text(alias.target),
                    known,
                    required,
                    meta_known,
                    meta_required,
                ])
            });
            Value::Tuple(vec![Value::Text(path.to_owned()), native_option(alias)])
        })
        .collect();
    let reference = type_index.map(|reference| {
        Value::Tuple(vec![
            Value::Text(reference.library.clone()),
            Value::Text(reference.revision.clone()),
        ])
    });
    let revisions = revisions
        .into_iter()
        .map(|(key, revision)| Value::Tuple(vec![Value::Text(key), Value::Text(revision)]))
        .collect();
    encode_values([
        Value::List(declarations),
        Value::List(aliases),
        native_option(reference),
        Value::List(owners.into_iter().map(Value::Text).collect()),
        native_option(home.map(Value::Text)),
        Value::List(revisions),
    ])
}

/// Carry an optional native fact without encoding absence as an empty string or tuple.
fn native_option(value: Option<internal_models_bindings::Value>) -> internal_models_bindings::Value {
    match value {
        Some(value) => internal_models_bindings::Value::Some(vec![value]),
        None => internal_models_bindings::Value::NoneValue,
    }
}

/// Keep a closed layout answer distinct from a dependent native obligation.
fn native_size(
    evidence: Option<incan_lang::interop::metadata::RustSizeEvidence>,
) -> (internal_models_bindings::Value, internal_models_bindings::Value) {
    use incan_lang::interop::metadata::RustSizeEvidence;
    use internal_models_bindings::Value;
    match evidence {
        Some(RustSizeEvidence::Known(answer)) => (native_option(Some(Value::Boolean(answer))), Value::NoneValue),
        Some(RustSizeEvidence::Requires(path)) => (Value::NoneValue, native_option(Some(Value::Text(path)))),
        None => (Value::NoneValue, Value::NoneValue),
    }
}
