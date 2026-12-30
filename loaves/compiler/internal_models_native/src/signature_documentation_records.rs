//! Typed checked documentation reads, shared by compiler exchanges and individual Bakery modules.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use internal_models_bindings::{Description, IntegerValue, Value};

use crate::crumb_rows::{ModelField, model_description, required_value};
use crate::graph_crumb_fields::{decode_graph_row, encode_graph_row};
use crate::hex_text::{hexlify, unhexlify};
use crate::library_fact_archive::{SignatureDocumentation, SignatureDocumentationRead};

/// Private current-pair member carrying the typed documentation roster.
pub const SIGNATURE_DOCUMENTATION_FILE: &str = ".incan-signature-documentation-v3.crumb";
/// Stored module rosters selected only with current typed namespace companions.
pub const SIGNATURE_DOCUMENTATION_MODULE_PROFILE: &str = "incan.signature-documentation-readers/3";

const SELECTOR: &[u8] = b"sigdoc\0";
const PROVIDERS: &[u8] = b"provdr";
const REVISIONS: &[u8] = b"revson";
const MODULES: &[u8] = b"module";
const SOURCES: &[u8] = b"srcdoc";
const ABSENT: &str = "absent";

static DESCRIPTION: LazyLock<Description> = LazyLock::new(|| {
    model_description(
        SELECTOR,
        "compiler.signature-documentation/3",
        &[
            ModelField::new(
                SOURCES,
                "source_reads",
                "list<tuple<string,list<tuple<string,string,option<binary>>>>>",
            ),
            ModelField::new(PROVIDERS, "providers", "list<string>"),
            ModelField::new(REVISIONS, "section_revisions", "list<option<binary>>"),
            ModelField::new(MODULES, "modules", "list<tuple<string,list<tuple<u32,string,u32>>>>"),
        ],
    )
});

/// One source selector, with a captured revision after Oven binds the compiler's read to its input snapshot.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct SourceSignatureRead {
    /// Project-relative source file selected by the compiler's module graph.
    pub source: String,
    /// Callable documentation owner within that file.
    pub owner: String,
    /// Absent only in fresh compiler output; a native replay requires an exact digest.
    pub revision: Option<String>,
}

/// The two independently typed kinds of documentation read by each compiled source module.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SignatureDocumentationPage {
    /// Authenticated documentation from selected Loaves.
    pub published: SignatureDocumentation,
    /// Source selectors bound to captured revisions before native publication.
    pub sources: BTreeMap<String, BTreeSet<SourceSignatureRead>>,
}

/// Carry only published witnesses when no signature queried a project source declaration.
pub fn encode(reads: &SignatureDocumentation) -> Result<Vec<u8>, String> {
    encode_page(reads, &BTreeMap::new())
}

/// Encode one ordered roster whose modules share provider and section-revision slots.
pub fn encode_page(
    reads: &SignatureDocumentation,
    sources: &BTreeMap<String, BTreeSet<SourceSignatureRead>>,
) -> Result<Vec<u8>, String> {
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
            required_value(SOURCES, source_values(sources)?),
        ],
    )
}

/// Decode only the current typed roster after its owning publication selected this form.
pub fn decode(bytes: &[u8]) -> Result<SignatureDocumentationPage, String> {
    let fields = decode_graph_row(bytes, SELECTOR, &DESCRIPTION, 4)?
        .into_iter()
        .map(|field| field.value)
        .collect::<Vec<_>>();
    let Ok(
        [
            Value::List(modules),
            Value::List(providers),
            Value::List(revisions),
            sources,
        ],
    ) = <[Value; 4]>::try_from(fields)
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
    Ok(SignatureDocumentationPage {
        published: records,
        sources: restore_sources(sources)?,
    })
}

/// Encode an Oven roster. The tuple is used at the language boundary, while the stored shape is shared with rustc.
pub fn encode_signature_documentation_page(
    modules: Vec<(String, Vec<(String, String, String)>)>,
    sources: SourceDocumentationRows,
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
    let mut source_reads = BTreeMap::new();
    for (module, rows) in sources {
        let values = rows
            .into_iter()
            .map(|(source, owner, revision)| SourceSignatureRead {
                source,
                owner,
                revision,
            })
            .collect();
        if source_reads.insert(module, values).is_some() {
            return Err("duplicate source documentation module".into());
        }
    }
    encode_page(&reads, &source_reads)
}

/// Source rows at the Incan boundary retain the selector and an optional captured revision.
pub type SourceDocumentationRows = Vec<(String, Vec<(String, String, Option<String>)>)>;

/// The published and source parts decoded together from one bounded typed page.
pub struct SignatureDocumentationRows {
    /// Published declaration revisions by reader module.
    pub published: Vec<(String, Vec<(String, String, String)>)>,
    /// Captured source revisions by reader module.
    pub sources: SourceDocumentationRows,
}

/// Decode both witness kinds once for Oven, retaining a pending source selector until native settlement.
pub fn decode_signature_documentation_page(bytes: Vec<u8>) -> Result<SignatureDocumentationRows, String> {
    let page = decode(&bytes)?;
    Ok(SignatureDocumentationRows {
        published: page
            .published
            .into_iter()
            .map(|(module, reads)| {
                (
                    module,
                    reads
                        .into_iter()
                        .map(|read| (read.provider, read.anchor, read.revision))
                        .collect(),
                )
            })
            .collect(),
        sources: page
            .sources
            .into_iter()
            .map(|(module, reads)| {
                (
                    module,
                    reads
                        .into_iter()
                        .map(|read| (read.source, read.owner, read.revision))
                        .collect(),
                )
            })
            .collect(),
    })
}

/// Decode one current module roster, refusing any row belonging to a different reader module.
pub fn decode_signature_documentation_module(
    module: String,
    bytes: Vec<u8>,
) -> Result<SignatureDocumentationRows, String> {
    let rows = decode_signature_documentation_page(bytes)?;
    if rows.published.iter().any(|(name, _)| name != &module)
        || rows.sources.iter().any(|(name, _)| name != &module)
        || rows.published.is_empty() && rows.sources.is_empty()
    {
        return Err("signature documentation module address differs from its value".into());
    }
    Ok(rows)
}

/// Encode source selectors in reader order and declaration order with the same bounded digest contract.
fn source_values(sources: &BTreeMap<String, BTreeSet<SourceSignatureRead>>) -> Result<Value, String> {
    Ok(Value::List(
        sources
            .iter()
            .map(|(module, reads)| {
                let rows = reads
                    .iter()
                    .map(|read| {
                        let revision = match &read.revision {
                            None => Value::NoneValue,
                            Some(value) => revision_value(value)?,
                        };
                        Ok(Value::Tuple(vec![
                            Value::Text(read.source.clone()),
                            Value::Text(read.owner.clone()),
                            revision,
                        ]))
                    })
                    .collect::<Result<Vec<_>, String>>()?;
                Ok(Value::Tuple(vec![Value::Text(module.clone()), Value::List(rows)]))
            })
            .collect::<Result<Vec<_>, String>>()?,
    ))
}

/// Restore current source witnesses, rejecting duplicate or unordered modules and declarations.
fn restore_sources(value: Value) -> Result<BTreeMap<String, BTreeSet<SourceSignatureRead>>, String> {
    let Value::List(modules) = value else {
        return Err("invalid source documentation modules".into());
    };
    let mut result = BTreeMap::new();
    for module in modules {
        let Value::Tuple(fields) = module else {
            return Err("invalid source documentation module".into());
        };
        let Ok([Value::Text(module), Value::List(rows)]) = <[Value; 2]>::try_from(fields) else {
            return Err("invalid source documentation module fields".into());
        };
        if result.last_key_value().is_some_and(|(previous, _)| previous >= &module) {
            return Err("unordered source documentation modules".into());
        }
        let mut reads = BTreeSet::new();
        for row in rows {
            let Value::Tuple(fields) = row else {
                return Err("invalid source documentation read".into());
            };
            let Ok([Value::Text(source), Value::Text(owner), revision]) = <[Value; 3]>::try_from(fields) else {
                return Err("invalid source documentation read fields".into());
            };
            let revision = if matches!(revision, Value::NoneValue) {
                None
            } else {
                Some(revision_text(revision)?)
            };
            let read = SourceSignatureRead {
                source,
                owner,
                revision,
            };
            if reads.last().is_some_and(|previous| previous >= &read) {
                return Err("unordered source documentation reads".into());
            }
            reads.insert(read);
        }
        result.insert(module, reads);
    }
    Ok(result)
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
        let typed = encode(&reads)?;
        assert_eq!(decode(&typed)?.published, reads);
        let source = super::SourceSignatureRead {
            source: "src/provider.incn".into(),
            owner: "counted".into(),
            revision: None,
        };
        let mut sources = std::collections::BTreeMap::from([(module.clone(), [source.clone()].into())]);
        let encoded = super::encode_page(&reads, &sources)?;
        assert_eq!(decode(&encoded)?.sources, sources);
        sources.insert(
            module.clone(),
            [super::SourceSignatureRead {
                revision: Some("b2".repeat(32)),
                ..source
            }]
            .into(),
        );
        let encoded = super::encode_page(&reads, &sources)?;
        assert_eq!(decode(&encoded)?.sources, sources);
        assert!(decode(&encoded[..encoded.len() - 1]).is_err());
        assert!(decode(&typed[..typed.len() - 1]).is_err());
        let bakery = SignatureDocumentation::from([(module.clone(), [first, absent].into())]);
        let new_bakery = encode(&bakery)?;
        assert_eq!(
            decode_signature_documentation_module(module, new_bakery.clone())?.published[0]
                .1
                .len(),
            2
        );
        assert!(decode_signature_documentation_module("wrong".to_owned(), new_bakery).is_err());
        Ok(())
    }
}
