//! Typed checked documentation reads, shared by compiler exchanges and individual Bakery modules.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use internal_models_bindings::{Description, IntegerValue, Value};

use crate::crumb_rows::{ModelField, model_description, required_value};
use crate::graph_crumb_fields::{decode_graph_row, encode_graph_row};
use crate::hex_text::{hexlify, unhexlify};
use crate::library_fact_archive::{SignatureDocumentation, SignatureDocumentationRead};

const SELECTOR: &[u8] = b"sigdoc\0";
const PROVIDERS: &[u8] = b"provdr";
const REVISIONS: &[u8] = b"revson";
const MODULES: &[u8] = b"module";
const ABSENT: &str = "absent";

static DESCRIPTION: LazyLock<Description> = LazyLock::new(|| {
    model_description(
        SELECTOR,
        "compiler.signature-documentation/2",
        &[
            ModelField::new(PROVIDERS, "providers", "list<string>"),
            ModelField::new(REVISIONS, "section_revisions", "list<option<binary>>"),
            ModelField::new(MODULES, "modules", "list<tuple<string,list<tuple<u32,string,u32>>>>"),
        ],
    )
});

/// Encode one ordered roster whose modules share provider and section-revision slots.
pub fn encode(reads: &SignatureDocumentation) -> Result<Vec<u8>, String> {
    let selected = reads.values().flatten();
    let providers = slots(selected.clone().map(|read| read.provider.as_str()))?;
    let revisions = slots(selected.map(|read| read.revision.as_str()))?;
    let module_values = reads
        .iter()
        .map(|(module, records)| {
            let entries = records
                .iter()
                .map(|read| {
                    Value::Tuple(vec![
                        unsigned(providers[read.provider.as_str()]),
                        Value::Text(read.anchor.clone()),
                        unsigned(revisions[read.revision.as_str()]),
                    ])
                })
                .collect();
            Value::Tuple(vec![Value::Text(module.clone()), Value::List(entries)])
        })
        .collect();
    encode_graph_row(
        SELECTOR,
        &DESCRIPTION,
        vec![
            required_value(
                PROVIDERS,
                Value::List(providers.into_keys().map(|key| Value::Text(key.into())).collect()),
            ),
            required_value(
                REVISIONS,
                Value::List(
                    revisions
                        .into_keys()
                        .map(revision_value)
                        .collect::<Result<Vec<_>, _>>()?,
                ),
            ),
            required_value(MODULES, Value::List(module_values)),
        ],
    )
}

/// Decode the Crumb roster or the exact earlier file format. Both use the same checked read semantics.
pub fn decode(bytes: &[u8]) -> Result<SignatureDocumentation, String> {
    if !bytes.starts_with(b"CRMB") {
        return serde_json::from_slice(bytes).map_err(|error| error.to_string());
    }
    let fields = decode_graph_row(bytes, SELECTOR, &DESCRIPTION, 3)?
        .into_iter()
        .map(|field| field.value)
        .collect::<Vec<_>>();
    let Ok([Value::List(modules), Value::List(providers), Value::List(revisions)]) = <[Value; 3]>::try_from(fields)
    else {
        return Err("invalid signature documentation record".into());
    };
    let providers = providers.into_iter().map(text).collect::<Result<Vec<_>, _>>()?;
    let revisions = revisions
        .into_iter()
        .map(revision_text)
        .collect::<Result<Vec<_>, _>>()?;
    if !strictly_ordered(&providers) || !strictly_ordered(&revisions) {
        return Err("unordered signature documentation dictionary".into());
    }
    let mut records = SignatureDocumentation::new();
    for module in modules {
        let Value::Tuple(module) = module else {
            return Err("invalid signature documentation module".into());
        };
        let Ok([Value::Text(path), Value::List(reads)]) = <[Value; 2]>::try_from(module) else {
            return Err("invalid signature documentation module fields".into());
        };
        if records.last_key_value().is_some_and(|(previous, _)| previous >= &path) {
            return Err("unordered signature documentation module".into());
        }
        let mut selected = BTreeSet::new();
        for read in reads {
            let read = decode_read(read, &providers, &revisions)?;
            if selected.last().is_some_and(|last| last >= &read) {
                return Err("unordered signature documentation reads".into());
            }
            selected.insert(read);
        }
        records.insert(path, selected);
    }
    Ok(records)
}

/// Encode an Oven roster. The tuple is used at the language boundary, while the stored shape is shared with rustc.
pub fn encode_signature_documentation_page(
    modules: Vec<(String, Vec<(String, String, String)>)>,
) -> Result<Vec<u8>, String> {
    let mut reads = SignatureDocumentation::new();
    for (module, values) in modules {
        let entries = values
            .into_iter()
            .map(|(provider, anchor, revision)| SignatureDocumentationRead {
                provider,
                anchor,
                revision,
            })
            .collect();
        if reads.insert(module, entries).is_some() {
            return Err("duplicate signature documentation module".into());
        }
    }
    encode(&reads)
}

/// Decode an exchange page for Oven using the same validation as the native reader.
pub fn decode_signature_documentation_page(
    bytes: Vec<u8>,
) -> Result<Vec<(String, Vec<(String, String, String)>)>, String> {
    decode(&bytes).map(|modules| {
        modules
            .into_iter()
            .map(|(module, reads)| {
                let reads = reads
                    .into_iter()
                    .map(|read| (read.provider, read.anchor, read.revision))
                    .collect();
                (module, reads)
            })
            .collect()
    })
}

/// Decode one Bakery row, retaining compatibility with the predecessor's per-module JSON array.
pub fn decode_signature_documentation_module(
    module: String,
    bytes: Vec<u8>,
) -> Result<Vec<(String, String, String)>, String> {
    let selected = if bytes.starts_with(b"CRMB") {
        let mut records = decode(&bytes)?;
        if records.len() != 1 {
            return Err("signature documentation module record contains other modules".into());
        }
        records
            .remove(&module)
            .ok_or("signature documentation module address differs from its value")?
    } else {
        serde_json::from_slice(&bytes).map_err(|error| error.to_string())?
    };
    Ok(selected
        .into_iter()
        .map(|read| (read.provider, read.anchor, read.revision))
        .collect())
}

/// Assign slots using the checked order without retaining copies of the input strings.
fn slots<'a>(keys: impl Iterator<Item = &'a str>) -> Result<BTreeMap<&'a str, u32>, String> {
    keys.collect::<BTreeSet<_>>()
        .into_iter()
        .enumerate()
        .map(|(slot, key)| Ok((key, u32::try_from(slot).map_err(|error| error.to_string())?)))
        .collect()
}

/// Preserve both the checked digest and the explicit observation that no section exists.
fn revision_value(revision: &str) -> Result<Value, String> {
    if revision == ABSENT {
        return Ok(Value::NoneValue);
    }
    let bytes = unhexlify(revision)?;
    if bytes.len() != 32 || hexlify(&bytes) != revision {
        return Err("invalid signature documentation revision".into());
    }
    Ok(Value::Some(vec![Value::Binary(bytes)]))
}

/// Return the earlier checked revision spelling from its typed representation.
fn revision_text(value: Value) -> Result<String, String> {
    match value {
        Value::NoneValue => Ok(ABSENT.into()),
        Value::Some(values) => match <[Value; 1]>::try_from(values) {
            Ok([Value::Binary(bytes)]) if bytes.len() == 32 => Ok(hexlify(&bytes)),
            _ => Err("invalid signature documentation digest".into()),
        },
        _ => Err("invalid signature documentation revision option".into()),
    }
}

/// Read one section witness after its module and dictionary have been admitted.
fn decode_read(value: Value, providers: &[String], revisions: &[String]) -> Result<SignatureDocumentationRead, String> {
    let Value::Tuple(fields) = value else {
        return Err("invalid signature documentation read".into());
    };
    let Ok([provider, Value::Text(anchor), revision]) = <[Value; 3]>::try_from(fields) else {
        return Err("invalid signature documentation read fields".into());
    };
    Ok(SignatureDocumentationRead {
        provider: lookup(provider, providers)?,
        anchor,
        revision: lookup(revision, revisions)?,
    })
}

/// Resolve one validated integer slot in its own dictionary.
fn lookup(value: Value, values: &[String]) -> Result<String, String> {
    let Value::Integer(IntegerValue::Unsigned(slot)) = value else {
        return Err("invalid signature documentation dictionary slot".into());
    };
    let slot = usize::try_from(slot).map_err(|error| error.to_string())?;
    values
        .get(slot)
        .cloned()
        .ok_or_else(|| "signature documentation slot is out of range".into())
}

/// Move one textual dictionary member out of the selected record.
fn text(value: Value) -> Result<String, String> {
    match value {
        Value::Text(text) => Ok(text),
        _ => Err("invalid signature documentation provider".into()),
    }
}

/// The writer sorts each dictionary before assigning slots.
fn strictly_ordered(values: &[String]) -> bool {
    values.windows(2).all(|pair| pair[0] < pair[1])
}

/// A dictionary slot has a fixed unsigned domain.
fn unsigned(value: u32) -> Value {
    Value::Integer(IntegerValue::Unsigned(u128::from(value)))
}

#[cfg(test)]
mod tests {
    use super::{
        SignatureDocumentation, SignatureDocumentationRead, decode, decode_signature_documentation_module, encode,
    };

    /// The exchange and the Bakery both retain exact observed revisions, including an explicit absence.
    #[test]
    fn signature_documentation_records_round_trip() -> Result<(), String> {
        let first = SignatureDocumentationRead {
            provider: "packages/prices".into(),
            anchor: "prices::price".into(),
            revision: "a1".repeat(32),
        };
        let absent = SignatureDocumentationRead {
            anchor: "prices::latest_price".into(),
            revision: "absent".into(),
            ..first.clone()
        };
        let module = "src/main.incn".to_owned();
        let reads = SignatureDocumentation::from([
            (module.clone(), [first.clone(), absent.clone()].into()),
            ("src/second.incn".into(), [first.clone()].into()),
        ]);
        let prior = serde_json::to_vec(&reads).map_err(|error| error.to_string())?;
        let typed = encode(&reads)?;
        assert_eq!(decode(&prior)?, reads);
        assert_eq!(decode(&typed)?, reads);
        assert!(decode(&typed[..typed.len() - 1]).is_err());
        let bakery = SignatureDocumentation::from([(module.clone(), [first, absent].into())]);
        let old_bakery = serde_json::to_vec(&bakery[&module]).map_err(|error| error.to_string())?;
        let new_bakery = encode(&bakery)?;
        assert_eq!(
            decode_signature_documentation_module(module.clone(), old_bakery.clone())?,
            decode_signature_documentation_module(module, new_bakery.clone())?,
        );
        assert!(decode_signature_documentation_module("wrong".to_owned(), new_bakery.clone()).is_err());
        println!(
            "signature documentation exchange bytes {} -> {}",
            prior.len(),
            typed.len()
        );
        println!(
            "signature documentation Bakery bytes {} -> {}",
            old_bakery.len(),
            new_bakery.len()
        );
        Ok(())
    }
}
