//! The private vocabulary cache's public-protocol adapter; Incan owns the concrete stored syntax model.
//!
//! A worker's helper token is itself JSON bytes. Store its canonical fields separately and replace that expression
//! with a unit literal at its preorder syntax ordinal. The inverse restores a public token only in memory, before
//! the ordinary response validator establishes the same expansion and helper bindings as a computed response.

use std::cell::OnceCell;
use std::fs::File;
use std::io::Read;
use std::iter::Peekable;
use std::path::{Path, PathBuf};

use incan_semantics_core::CanonicalSymbolId;
use internal_models::{StoredVocabularyHelper, VocabularyResponseCodec};
use serde_json::{Value, json};

use super::cache_identity;
use crate::ast;

thread_local! {
    static CODEC: OnceCell<Result<VocabularyResponseCodec, String>> = const { OnceCell::new() };
}

/// Retain only the current declared schema and bounded compatibility plans across this thread's cache operations.
fn with_codec<T>(run: impl FnOnce(&VocabularyResponseCodec) -> Result<T, String>) -> Result<T, String> {
    CODEC.with(|slot| {
        let codec = slot
            .get_or_init(|| incan_semantics_core::incan_call!(internal_models::prepare_vocabulary_response_codec()));
        match codec {
            Ok(codec) => run(codec),
            Err(reason) => Err(reason.clone()),
        }
    })
}

/// Only this suffix selects the declared current form; the former `.json` file is never read.
pub(super) const SUFFIX: &str = "response.crumb";
/// Bound a selected record before allocating its input buffer; the Incan codec owns the matching operation budget.
const MAXIMUM: u64 = 67_108_864;

/// The exact current record path for one complete request identity.
pub(super) fn path(directory: &Path, digest: &str) -> PathBuf {
    directory.join(format!("{digest}.{SUFFIX}"))
}

/// Consume the validated public reply, making its inherited source spans explicit before concrete-model encoding.
pub(super) fn encode(digest: &str, mut reply: Value, anchor: ast::Span) -> Result<Vec<u8>, String> {
    let mut response = reply
        .as_object_mut()
        .and_then(|fields| fields.remove("Ok"))
        .ok_or("vocabulary response cache requires the successful response; recompute the response")?;
    let mut normalization = Normalization {
        anchor,
        ordinal: 0,
        helpers: Vec::new(),
    };
    normalization.walk(&mut response)?;
    let response = serde_json::to_string(&response).map_err(|error| error.to_string())?;
    let helpers = normalization.helpers;
    // The stored reply owns this fixed-width request digest beyond the caller's borrow.
    let request_identity = digest.to_owned();
    with_codec(|codec| {
        incan_semantics_core::incan_call!(internal_models::encode_prepared_vocabulary_response_cache(
            codec,
            request_identity,
            response,
            helpers,
        ))
    })
}

/// Open the selected request's bounded current-form file once. Borrow its retained identity through the Incan
/// boundary rather than allocating another digest; no earlier-form file is a retry candidate.
pub(super) fn read(directory: &Path, request: &super::Pending) -> Result<Value, String> {
    let path = path(directory, &request.digest);
    let file = File::open(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    let length = file.metadata().map_err(|error| error.to_string())?.len();
    if length > MAXIMUM {
        return Err(format!(
            "{} exceeds the vocabulary response bound; recompute the response",
            path.display()
        ));
    }
    let mut bytes = Vec::new();
    file.take(MAXIMUM + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if u64::try_from(bytes.len()).map_err(|error| error.to_string())? > MAXIMUM {
        return Err(format!(
            "{} grew past the vocabulary response bound; recompute the response",
            path.display()
        ));
    }
    decode(request, bytes)
}

/// Recover only the selected request's typed response, borrowing its identity and restoring public helper tokens
/// transiently.
fn decode(request: &super::Pending, bytes: Vec<u8>) -> Result<Value, String> {
    let stored = with_codec(|codec| {
        incan_semantics_core::incan_call!(internal_models::decode_prepared_vocabulary_response_cache(
            codec,
            &request.digest,
            bytes,
        ))
    })?;
    let mut response: Value = serde_json::to_value(stored.response).map_err(|error| error.to_string())?;
    let mut restoration = Restoration {
        ordinal: 0,
        helpers: stored.helpers.into_iter().peekable(),
    };
    restoration.walk(&mut response)?;
    if restoration.helpers.next().is_some() {
        return Err("vocabulary response cache has an unbound helper; recompute the response".into());
    }
    Ok(json!({"Ok": response}))
}

/// Request-local traversal state consumes public helper tokens into declared helper identity fields.
struct Normalization {
    anchor: ast::Span,
    ordinal: u64,
    helpers: Vec<StoredVocabularyHelper>,
}

impl Normalization {
    /// Visit each public syntax node once, making inherited spans explicit before concrete Incan reconstruction.
    fn walk(&mut self, value: &mut Value) -> Result<(), String> {
        match value {
            Value::Object(fields) => {
                if let Some(kind) = fields.get_mut("kind") {
                    let selected = next_ordinal(&mut self.ordinal)?;
                    if let Some(token) = kind.as_object_mut().and_then(|fields| fields.remove("Helper")) {
                        let token: Vec<u8> = serde_json::from_value(token).map_err(|error| error.to_string())?;
                        let identity: CanonicalSymbolId =
                            serde_json::from_slice(&token).map_err(|error| error.to_string())?;
                        self.helpers.push(StoredVocabularyHelper {
                            ordinal: selected,
                            identity: cache_identity::capture(identity)?,
                        });
                        *kind = Value::String("NoneLiteral".into());
                    }
                }
                if (fields.contains_key("kind") || fields.contains_key("name")) && !fields.contains_key("span") {
                    fields.insert(
                        "span".into(),
                        json!({"start": self.anchor.start, "end": self.anchor.end}),
                    );
                }
                for child in fields.values_mut() {
                    self.walk(child)?;
                }
            }
            Value::Array(values) => {
                for child in values {
                    self.walk(child)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// Request-local traversal state restores public tokens only for their declared syntax ordinals.
struct Restoration {
    ordinal: u64,
    helpers: Peekable<std::vec::IntoIter<StoredVocabularyHelper>>,
}

impl Restoration {
    /// Restore helpers at explicit syntax ordinals, requiring the fixed unit-literal placeholder there.
    fn walk(&mut self, value: &mut Value) -> Result<(), String> {
        match value {
            Value::Object(fields) => {
                if let Some(kind) = fields.get_mut("kind") {
                    if kind.as_object().is_some_and(|fields| fields.contains_key("Helper")) {
                        return Err(
                            "vocabulary response cache contains an opaque helper token; recompute the response".into(),
                        );
                    }
                    let selected = next_ordinal(&mut self.ordinal)?;
                    if self.helpers.peek().is_some_and(|helper| helper.ordinal < selected) {
                        return Err("vocabulary response cache has a misplaced helper; recompute the response".into());
                    }
                    if self.helpers.peek().is_some_and(|helper| helper.ordinal == selected) {
                        let helper = self.helpers.next().ok_or("missing selected vocabulary helper")?;
                        if kind.as_str() != Some("NoneLiteral") {
                            return Err(
                                "vocabulary response cache helper has no placeholder; recompute the response".into(),
                            );
                        }
                        let identity = cache_identity::restore(helper.identity)?;
                        let token = serde_json::to_vec(&identity).map_err(|error| error.to_string())?;
                        *kind = json!({"Helper": token});
                    }
                }
                for child in fields.values_mut() {
                    self.walk(child)?;
                }
            }
            Value::Array(values) => {
                for child in values {
                    self.walk(child)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// Advance the operation-local syntax ordinal without allowing an overflowing helper address.
fn next_ordinal(ordinal: &mut u64) -> Result<u64, String> {
    let selected = *ordinal;
    *ordinal = ordinal
        .checked_add(1)
        .ok_or("vocabulary response cache syntax ordinal overflow")?;
    Ok(selected)
}

#[cfg(test)]
pub(super) mod tests;
