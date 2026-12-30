//! Typed two-name bindings in the library fact archive.

use std::sync::LazyLock;

use internal_models_bindings::{Description, IntegerValue, Value, crumb_message, description_hash};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::crumb_rows::{ModelField, entry, model_description, operation_budget, required_value};
use crate::graph_crumb_fields::{decode_graph_row, encode_graph_row};
use crate::library_declaration_rows::{LibraryDeclarationKey, LibraryDeclarationKind};
use crate::library_fact_families::RecordFamily;
use crate::library_fact_values::Metadata;

const KEYWORD: &[u8] = b"keywrd";
const NAMESPACE: &[u8] = b"nspace";
const ENUM: &[u8] = b"enum__";
const VARIANT: &[u8] = b"varant";
const DECLARATION_SOURCE: &[u8] = b"libsrc\0";
const TARGETS: &[u8] = b"target";

/// The existing archive address that owns one authored spelling.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub enum DeclarationSource {
    /// A declaration also exported directly at the Loaf root uses its checked root row.
    Root { kind: LibraryDeclarationKind, name: String },
    /// An authored declaration addressed by its checked declaration key.
    Scoped(LibraryDeclarationKey),
}

static SOURCE_DESCRIPTION: LazyLock<Description> = LazyLock::new(|| {
    model_description(
        DECLARATION_SOURCE,
        "compiler.library.declaration-source/1",
        &[ModelField::new(
            TARGETS,
            "declarations",
            "list<tuple<u8,string,boolean>>",
        )],
    )
});
static SOURCE_SCHEMA: LazyLock<Result<Vec<u8>, String>> = LazyLock::new(|| {
    description_hash(&SOURCE_DESCRIPTION.metadata, &mut operation_budget(0)?, false)
        .map(|hash| hash.digest)
        .map_err(|error| crumb_message(&error))
});

/// One versioned description for a pair of required source names.
struct Shape {
    selector: [u8; 7],
    hash: Vec<u8>,
    description: Description,
    fields: [&'static [u8]; 2],
}

static SOFT_KEYWORD: LazyLock<Result<Shape, String>> = LazyLock::new(|| {
    Shape::new(
        RecordFamily::SoftKeyword,
        [(KEYWORD, "keyword"), (NAMESPACE, "namespace")],
    )
});
static ENUM_VARIANT: LazyLock<Result<Shape, String>> =
    LazyLock::new(|| Shape::new(RecordFamily::EnumVariant, [(ENUM, "enum_name"), (VARIANT, "variant")]));

impl Shape {
    /// Derive the archive selector from the family's versioned model path.
    fn new(family: RecordFamily, fields: [(&'static [u8], &str); 2]) -> Result<Self, String> {
        let path = format!("compiler.library.{}/1", family.as_str());
        let mut selector = [0; 7];
        selector[..6].copy_from_slice(&Sha256::digest(path.as_bytes())[..6]);
        let description = model_description(
            &selector,
            &path,
            &fields.map(|(id, name)| ModelField::new(id, name, "string")),
        );
        let hash = description_hash(&description.metadata, &mut operation_budget(0)?, false)
            .map_err(|error| crumb_message(&error))?
            .digest;
        Ok(Self {
            selector,
            hash,
            description,
            fields: fields.map(|(id, _)| id),
        })
    }

    /// Store the exact pair under its two separately identified string fields.
    fn encode(&self, pair: [&str; 2]) -> Result<Vec<u8>, String> {
        let cells = self
            .fields
            .into_iter()
            .zip(pair)
            .map(|(field, name)| required_value(field, Value::Text(name.to_owned())))
            .collect();
        let mut bytes = self.hash.clone();
        bytes.extend(encode_graph_row(&self.selector, &self.description, cells)?);
        Ok(bytes)
    }

    /// Read the two checked fields in stable identity order.
    fn decode(&self, row: &[u8]) -> Result<[Metadata; 2], String> {
        let values = decode_graph_row(row, &self.selector, &self.description, 2)?
            .into_iter()
            .map(|field| field.value)
            .collect::<Vec<_>>();
        let Ok([Value::Text(first), Value::Text(second)]) = <[Value; 2]>::try_from(values) else {
            return Err("invalid library name facts".into());
        };
        Ok([Metadata::Text(first), Metadata::Text(second)])
    }
}

/// Supply the typed family's selector and schema proof for a single range admission.
pub fn schema(family: RecordFamily) -> Result<Option<(&'static [u8], &'static [u8])>, String> {
    let shape = match family {
        RecordFamily::SoftKeyword => &*SOFT_KEYWORD,
        RecordFamily::EnumVariant => &*ENUM_VARIANT,
        RecordFamily::DeclarationSource => {
            let schema = SOURCE_SCHEMA.as_ref().map_err(Clone::clone)?;
            return Ok(Some((schema, DECLARATION_SOURCE)));
        }
        _ => return Ok(None),
    };
    let shape = shape.as_ref().map_err(Clone::clone)?;
    Ok(Some((&shape.hash, &shape.selector)))
}

/// Encode one source-visible soft keyword under its matching namespace.
pub fn encode_soft_keyword(namespace: &str, keyword: &str) -> Result<Vec<u8>, String> {
    SOFT_KEYWORD
        .as_ref()
        .map_err(Clone::clone)?
        .encode([keyword, namespace])
}

/// Encode one root spelling's selected enum and variant.
pub fn encode_enum_variant(enum_name: &str, variant: &str) -> Result<Vec<u8>, String> {
    ENUM_VARIANT
        .as_ref()
        .map_err(Clone::clone)?
        .encode([enum_name, variant])
}

/// Store one spelling's ordered root and scoped addresses using their registered declaration slots.
pub fn encode_declaration_source(sources: &[DeclarationSource]) -> Result<Vec<u8>, String> {
    let rows = sources
        .iter()
        .map(|source| {
            let (kind, name, scoped) = match source {
                DeclarationSource::Root { kind, name } => (*kind, name, false),
                DeclarationSource::Scoped(key) => (key.kind, &key.identity, true),
            };
            let slot = u8::try_from(kind.slot()).map_err(|error| error.to_string())?;
            Ok(Value::Tuple(vec![
                Value::Integer(IntegerValue::Unsigned(u128::from(slot))),
                Value::Text(name.clone()),
                Value::Boolean(scoped),
            ]))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let mut bytes = SOURCE_SCHEMA.as_ref().map_err(Clone::clone)?.clone();
    bytes.extend(encode_graph_row(
        DECLARATION_SOURCE,
        &SOURCE_DESCRIPTION,
        vec![required_value(TARGETS, Value::List(rows))],
    )?);
    Ok(bytes)
}

/// Project the typed name fields for logical readers and the predecessor's canonical digest.
pub fn decode(bytes: &[u8]) -> Result<Metadata, String> {
    let keyword = SOFT_KEYWORD.as_ref().map_err(Clone::clone)?;
    if let Some(row) = bytes.strip_prefix(keyword.hash.as_slice()) {
        let [keyword, namespace] = keyword.decode(row)?;
        return Ok(Metadata::Map(vec![
            entry("namespace", namespace),
            entry("keyword", keyword),
        ]));
    }
    let variant = ENUM_VARIANT.as_ref().map_err(Clone::clone)?;
    if let Some(row) = bytes.strip_prefix(variant.hash.as_slice()) {
        let [owner, variant] = variant.decode(row)?;
        return Ok(Metadata::Map(vec![entry("enum", owner), entry("variant", variant)]));
    }
    let source = SOURCE_SCHEMA.as_ref().map_err(Clone::clone)?;
    let row = bytes
        .strip_prefix(source.as_slice())
        .ok_or("unsupported typed library name fact")?;
    let fields = decode_graph_row(row, DECLARATION_SOURCE, &SOURCE_DESCRIPTION, 1)?
        .into_iter()
        .map(|field| field.value)
        .collect::<Vec<_>>();
    let Ok([Value::List(rows)]) = <[Value; 1]>::try_from(fields) else {
        return Err("invalid library declaration source row".into());
    };
    let sources = rows
        .into_iter()
        .map(decode_declaration_source)
        .collect::<Result<Vec<_>, _>>()?;
    crate::library_fact_values::project(&sources)
}

/// Restore the checked declaration kind's registered slot and original addressing alternative.
fn decode_declaration_source(row: Value) -> Result<DeclarationSource, String> {
    let Value::Tuple(fields) = row else {
        return Err("invalid library declaration source item".into());
    };
    let Ok(
        [
            Value::Integer(IntegerValue::Unsigned(slot)),
            Value::Text(name),
            Value::Boolean(scoped),
        ],
    ) = <[Value; 3]>::try_from(fields)
    else {
        return Err("invalid library declaration source fields".into());
    };
    let kind = LibraryDeclarationKind::from_slot(usize::try_from(slot).map_err(|error| error.to_string())?)
        .ok_or("unregistered library declaration source kind")?;
    Ok(if scoped {
        DeclarationSource::Scoped(LibraryDeclarationKey { kind, identity: name })
    } else {
        DeclarationSource::Root { kind, name }
    })
}

/// Borrow a registered name-family model; its current fields remain owned by the ordinary codec.
pub(crate) fn publication_model(family: RecordFamily) -> Result<Option<(&'static [u8], &'static Description)>, String> {
    let shape = match family {
        RecordFamily::SoftKeyword => &*SOFT_KEYWORD,
        RecordFamily::EnumVariant => &*ENUM_VARIANT,
        RecordFamily::DeclarationSource => return Ok(Some((DECLARATION_SOURCE, &SOURCE_DESCRIPTION))),
        _ => return Ok(None),
    };
    let shape = shape.as_ref().map_err(Clone::clone)?;
    Ok(Some((&shape.selector, &shape.description)))
}

#[cfg(test)]
mod tests {
    use sha2::{Digest, Sha256};

    use super::{
        DeclarationSource, LibraryDeclarationKey, LibraryDeclarationKind, Metadata, decode, encode_declaration_source,
        encode_enum_variant, encode_soft_keyword, entry,
    };

    /// Converting addressed names changes bytes while retaining the legacy logical and digest inputs.
    #[test]
    fn typed_library_names_preserve_fact_values() -> Result<(), String> {
        let declarations = [DeclarationSource::Scoped(LibraryDeclarationKey {
            kind: LibraryDeclarationKind::Function,
            identity: "prices::price".into(),
        })];
        let cases = [
            (
                "soft-keyword",
                Metadata::Map(vec![
                    entry("namespace", Metadata::Text("sample::sets".into())),
                    entry("keyword", Metadata::Text("where".into())),
                ]),
                encode_soft_keyword("sample::sets", "where")?,
            ),
            (
                "enum-variant",
                Metadata::Map(vec![
                    entry("enum", Metadata::Text("Direction".into())),
                    entry("variant", Metadata::Text("North".into())),
                ]),
                encode_enum_variant("Direction", "North")?,
            ),
            (
                "declaration-source",
                crate::library_fact_values::project(&declarations)?,
                encode_declaration_source(&declarations)?,
            ),
        ];
        for (family, logical, typed) in cases {
            let prior = crate::library_fact_values::canonical_bytes(&logical)?;
            let restored = decode(&typed)?;
            assert_eq!(crate::library_fact_values::canonical_bytes(&restored)?, prior);
            assert_eq!(
                crate::library_fact_values::canonical_digest(restored)?,
                Sha256::digest(&prior).to_vec()
            );
            assert!(crate::library_fact_values::read_value(&prior).is_err());
            assert_eq!(
                crate::library_fact_values::decode::<serde_json::Value>(&typed)?,
                crate::library_fact_values::restore::<serde_json::Value>(logical)?
            );
            println!("{family} logical bytes {} -> {}", prior.len(), typed.len());
        }
        Ok(())
    }
}
