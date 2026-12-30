//! Typed public namespace membership and projected export identities for one addressed Loaf namespace.

use std::sync::LazyLock;

use incan_semantics_core::CanonicalSymbolId;
use incan_semantics_core::stable_identity::source_signature::SOURCE_SIGNATURE_PROFILE;
use internal_models_bindings::{Description, IntegerValue, Metadata, Value, crumb_message, description_hash};
use serde::Serialize;

use crate::crumb_rows::{ModelField, model_description, operation_budget, required_value};
use crate::graph_crumb_fields::{decode_graph_row, encode_graph_row};
use crate::library_type_scope::{LegacyIdentity, path, read_identity, read_path};

const SELECTOR: &[u8] = b"libnsp\0";
const CHILDREN: &[u8] = b"childs";
const IDENTITIES: &[u8] = b"idents";
const MEMBERS: &[u8] = b"member";
const PARENT: &[u8] = b"parent";
const PATH: &[u8] = b"path__";
const EXPORT_KINDS: [&str; 11] = [
    "function",
    "partial",
    "alias",
    "type_alias",
    "model",
    "class",
    "trait",
    "enum",
    "newtype",
    "const",
    "static",
];
const TARGET_KINDS: [&str; 6] = [
    "function",
    "model_constructor",
    "class_constructor",
    "newtype_constructor",
    "partial",
    "unknown",
];

static SHAPE: LazyLock<Result<(Description, Vec<u8>), String>> = LazyLock::new(|| {
    let description = model_description(
        SELECTOR,
        "compiler.library.public-namespace/2",
        &[
            ModelField::new(CHILDREN, "child_modules", "list<string>"),
            ModelField::new(
                IDENTITIES,
                "identities",
                "list<tuple<string,list<string>,list<string>,u8,tuple<u8,option<list<string>>,option<u8>>,option<binary>,option<binary>>>",
            ),
            ModelField::new(MEMBERS, "members", "list<tuple<string,list<string>>>"),
            ModelField::new(PARENT, "parent_members", "option<list<tuple<string,list<string>>>>"),
            ModelField::new(PATH, "path", "list<string>"),
        ],
    );
    let hash = description_hash(&description.metadata, &mut operation_budget(0)?, false)
        .map_err(|error| crumb_message(&error))?
        .digest;
    Ok((description, hash))
});

/// A checked declaration visible in the selected public namespace.
#[derive(Serialize)]
pub struct NamespaceMember {
    /// Public spelling in the selector's namespace.
    pub name: String,
    /// Producer-local path of the declaration that supplies it.
    pub source_path: Vec<String>,
}

/// The single namespace returned by one path lookup, with its independently selected parent binding.
pub struct NamespaceRecord {
    /// Path within the producer Loaf.
    pub path: Vec<String>,
    /// Public member declarations in materialization order.
    pub members: Vec<NamespaceMember>,
    /// Immediate public child namespaces.
    pub child_modules: Vec<String>,
    /// The public exports exposed directly beneath this namespace.
    pub identities: Vec<NamespaceExport>,
    /// Matches for this namespace's own spelling in the parent directory, when it has one.
    pub parent_members: Option<Vec<NamespaceMember>>,
}

/// One checked identity and projection from the producer's public surface.
pub struct NamespaceExport {
    /// The name under which the export is visible.
    pub public_name: String,
    /// Its package-qualified public path.
    pub public_path: Vec<String>,
    /// Path of the producer-owned declaration.
    pub source_path: Vec<String>,
    /// Export category from the shared symbol vocabulary.
    pub kind: &'static str,
    /// The semantic projection applied to the source declaration.
    pub projection: NamespaceProjection,
    /// The canonical declaration identity when supplied by the producer.
    pub canonical: Option<CanonicalSymbolId>,
    /// The validated source signature authority, if recorded.
    pub source_signature: Option<String>,
}

/// How a public spelling relates to its checked declaration.
#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NamespaceProjection {
    /// Direct publication of a declaration.
    Direct,
    /// Alias of a declaration using its provider-local path.
    Alias { target_path: Vec<String> },
    /// A declaration forwarded through a public facade.
    Reexport { target_path: Vec<String> },
    /// A partial preset with the declared target category.
    Partial {
        target_path: Vec<String>,
        target_kind: &'static str,
    },
}

/// Return the description registered for a named public namespace's exact indexed range.
pub fn schema() -> Result<(&'static [u8], &'static [u8]), String> {
    let (_, hash) = SHAPE.as_ref().map_err(Clone::clone)?;
    Ok((hash.as_slice(), SELECTOR))
}

/// Store stable namespace paths, ordered member lists and the explicit parent-match alternative.
pub fn encode(record: NamespaceRecord) -> Result<Vec<u8>, String> {
    let (description, hash) = SHAPE.as_ref().map_err(Clone::clone)?;
    let identities = record
        .identities
        .into_iter()
        .map(export)
        .collect::<Result<Vec<_>, _>>()?;
    let fields = vec![
        required_value(CHILDREN, path(record.child_modules)),
        required_value(IDENTITIES, Value::List(identities)),
        required_value(MEMBERS, members(record.members)),
        required_value(PARENT, optional(record.parent_members.map(members))),
        required_value(PATH, path(record.path)),
    ];
    let row = encode_graph_row(SELECTOR, description, fields)?;
    let mut encoded = Vec::with_capacity(hash.len() + row.len());
    encoded.extend_from_slice(hash);
    encoded.extend(row);
    Ok(encoded)
}

/// Restore the selected namespace in the predecessor projection used by existing importer and semantic receipts.
pub(crate) fn decode(bytes: &[u8]) -> Result<Option<Metadata>, String> {
    let (description, hash) = SHAPE.as_ref().map_err(Clone::clone)?;
    let Some(row) = bytes.strip_prefix(hash.as_slice()) else {
        return Ok(None);
    };
    let fields = decode_graph_row(row, SELECTOR, description, 5)?;
    let Ok([children, identities, members, parent, path]) =
        <[Value; 5]>::try_from(fields.into_iter().map(|field| field.value).collect::<Vec<_>>())
    else {
        return Err("invalid namespace row shape".into());
    };
    let Value::List(identities) = identities else {
        return Err("invalid public namespace identities".into());
    };
    crate::library_fact_values::project(&LegacyNamespace {
        path: read_path(path)?,
        members: read_members(members)?,
        child_modules: read_path(children)?,
        identities: identities.into_iter().map(read_export).collect::<Result<Vec<_>, _>>()?,
        parent_members: read_optional(parent)?.map(read_members).transpose()?,
    })
    .map(Some)
}

/// Store an ordered list of public spellings and selected declaration paths.
fn members(bindings: Vec<NamespaceMember>) -> Value {
    Value::List(
        bindings
            .into_iter()
            .map(|member| Value::Tuple(vec![Value::Text(member.name), path(member.source_path)]))
            .collect(),
    )
}

/// Restore the exact two fields of each declared namespace member.
fn read_members(value: Value) -> Result<Vec<NamespaceMember>, String> {
    let Value::List(members) = value else {
        return Err("invalid public namespace members".into());
    };
    members
        .into_iter()
        .map(|member| match member {
            Value::Tuple(fields) => {
                let Ok([Value::Text(name), source_path]) = <[Value; 2]>::try_from(fields) else {
                    return Err("invalid public namespace member fields".into());
                };
                Ok(NamespaceMember {
                    name,
                    source_path: read_path(source_path)?,
                })
            }
            _ => Err("invalid public namespace member".into()),
        })
        .collect()
}

/// Preserve the closed export kind, projection and checked identity without storing its map field names.
fn export(binding: NamespaceExport) -> Result<Value, String> {
    let canonical = binding.canonical.map(|identity| {
        Value::Binary(incan_semantics_core::emitted_symbol::encode_checked_declaration_bytes(
            &identity,
        ))
    });
    let signature = binding
        .source_signature
        .map(|value| {
            let digest = value
                .strip_prefix(SOURCE_SIGNATURE_PROFILE)
                .and_then(|value| value.strip_prefix(":sha256:"))
                .ok_or("invalid namespace source signature profile")?;
            let bytes = crate::hex_text::unhexlify(digest)?;
            if bytes.len() != 32 || crate::hex_text::hexlify(&bytes) != digest {
                return Err("invalid namespace source signature digest".into());
            }
            Ok::<_, String>(Value::Binary(bytes))
        })
        .transpose()?;
    Ok(Value::Tuple(vec![
        Value::Text(binding.public_name),
        path(binding.public_path),
        path(binding.source_path),
        slot(binding.kind, &EXPORT_KINDS)?,
        projection(binding.projection)?,
        optional(canonical),
        optional(signature),
    ]))
}

/// Read one exact export variant and restore the old signature spelling for the importing frontend.
fn read_export(value: Value) -> Result<LegacyExport, String> {
    let Value::Tuple(fields) = value else {
        return Err("invalid public namespace export".into());
    };
    let Ok(
        [
            Value::Text(public_name),
            public_path,
            source_path,
            kind,
            projection,
            identity,
            signature,
        ],
    ) = <[Value; 7]>::try_from(fields)
    else {
        return Err("invalid public namespace export fields".into());
    };
    let source_signature = read_optional(signature)?
        .map(|value| {
            let Value::Binary(bytes) = value else {
                return Err("invalid public namespace signature field");
            };
            if bytes.len() != 32 {
                return Err("invalid public namespace signature width");
            }
            Ok(format!(
                "{SOURCE_SIGNATURE_PROFILE}:sha256:{}",
                crate::hex_text::hexlify(&bytes)
            ))
        })
        .transpose()?;
    Ok(LegacyExport {
        public_name,
        public_path: read_path(public_path)?,
        source_path: read_path(source_path)?,
        kind: spelling(kind, &EXPORT_KINDS)?,
        projection: read_projection(projection)?,
        canonical: read_optional(identity)?.map(read_identity).transpose()?,
        source_signature,
    })
}

/// Select a closed projection alternative and only the fields it owns.
fn projection(value: NamespaceProjection) -> Result<Value, String> {
    let (kind, target, target_kind) = match value {
        NamespaceProjection::Direct => (0, None, None),
        NamespaceProjection::Alias { target_path } => (1, Some(path(target_path)), None),
        NamespaceProjection::Reexport { target_path } => (2, Some(path(target_path)), None),
        NamespaceProjection::Partial {
            target_path,
            target_kind,
        } => (3, Some(path(target_path)), Some(slot(target_kind, &TARGET_KINDS)?)),
    };
    Ok(Value::Tuple(vec![
        Value::Integer(IntegerValue::Unsigned(kind)),
        optional(target),
        optional(target_kind),
    ]))
}

/// Require all and only the fields of the stored projection variant.
fn read_projection(value: Value) -> Result<NamespaceProjection, String> {
    let Value::Tuple(fields) = value else {
        return Err("invalid public namespace projection".into());
    };
    let Ok([Value::Integer(IntegerValue::Unsigned(kind)), target, target_kind]) = <[Value; 3]>::try_from(fields) else {
        return Err("invalid public namespace projection fields".into());
    };
    match (kind, read_optional(target)?, read_optional(target_kind)?) {
        (0, None, None) => Ok(NamespaceProjection::Direct),
        (1, Some(target), None) => Ok(NamespaceProjection::Alias {
            target_path: read_path(target)?,
        }),
        (2, Some(target), None) => Ok(NamespaceProjection::Reexport {
            target_path: read_path(target)?,
        }),
        (3, Some(target), Some(target_kind)) => Ok(NamespaceProjection::Partial {
            target_path: read_path(target)?,
            target_kind: spelling(target_kind, &TARGET_KINDS)?,
        }),
        _ => Err("public namespace projection fields disagree with its alternative".into()),
    }
}

/// Encode a validated spelling as its stable, model-local alternative slot.
fn slot(value: &str, values: &[&str]) -> Result<Value, String> {
    let slot = values
        .iter()
        .position(|known| *known == value)
        .ok_or("unknown public namespace category")?;
    Ok(Value::Integer(IntegerValue::Unsigned(slot as u128)))
}

/// Resolve one category within the exact shape's checked alternative list.
fn spelling(value: Value, values: &[&'static str]) -> Result<&'static str, String> {
    let Value::Integer(IntegerValue::Unsigned(value)) = value else {
        return Err("invalid public namespace category field".into());
    };
    usize::try_from(value)
        .ok()
        .and_then(|index| values.get(index))
        .copied()
        .ok_or_else(|| "unknown public namespace category".into())
}

/// Encode the absent versus present distinction, including an empty present list.
fn optional(value: Option<Value>) -> Value {
    value.map_or(Value::NoneValue, |value| Value::Some(vec![value]))
}

/// Admit only the shape's exact optional field framing.
fn read_optional(value: Value) -> Result<Option<Value>, String> {
    match value {
        Value::NoneValue => Ok(None),
        Value::Some(values) => {
            let Ok([value]) = <[Value; 1]>::try_from(values) else {
                return Err("invalid public namespace optional value".into());
            };
            Ok(Some(value))
        }
        _ => Err("invalid public namespace option".into()),
    }
}

#[derive(Serialize)]
struct LegacyNamespace {
    path: Vec<String>,
    members: Vec<NamespaceMember>,
    child_modules: Vec<String>,
    identities: Vec<LegacyExport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent_members: Option<Vec<NamespaceMember>>,
}

#[derive(Serialize)]
struct LegacyExport {
    public_name: String,
    public_path: Vec<String>,
    source_path: Vec<String>,
    kind: &'static str,
    projection: NamespaceProjection,
    #[serde(skip_serializing_if = "Option::is_none")]
    canonical: Option<LegacyIdentity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_signature: Option<String>,
}

/// Borrow the registered current root and its exact description for publication field-index admission.
pub(crate) fn publication_model() -> Result<(&'static [u8], &'static Description), String> {
    Ok((SELECTOR, &SHAPE.as_ref().map_err(Clone::clone)?.0))
}

#[cfg(test)]
mod tests {
    use super::{
        CHILDREN, IDENTITIES, MEMBERS, ModelField, NamespaceExport, NamespaceProjection, NamespaceRecord, PARENT, PATH,
        SELECTOR, crumb_message, decode, description_hash, encode, encode_graph_row, model_description,
        operation_budget, optional, path, required_value,
    };

    /// Records written before declaration-coordinate exports are absent; the producer writes the current form.
    #[test]
    fn earlier_export_coordinates_are_absent_and_republished() -> Result<(), String> {
        use crate::library_typed_row::TypedArchiveRow;

        for (selector, field, model, name, decode) in [
            (
                b"libins\0",
                b"instal",
                "compiler.library.install/1",
                "install",
                crate::library_install_record::decode
                    as fn(&[u8]) -> Result<Option<crate::namespace_rows::NamespaceAtom>, String>,
            ),
            (
                b"libcon\0",
                b"contra",
                "compiler.library.contract/1",
                "contract",
                crate::library_contract_record::decode,
            ),
        ] {
            let earlier = TypedArchiveRow::prepare(selector, field, model, name)?.encode(Vec::new())?;
            assert!(decode(&earlier)?.is_none());
        }
        let earlier = model_description(
            SELECTOR,
            "compiler.library.public-namespace/1",
            &[
                ModelField::new(CHILDREN, "child_modules", "list<string>"),
                ModelField::new(
                    IDENTITIES,
                    "identities",
                    "list<tuple<string,list<string>,list<string>,u8,tuple<u8,option<list<string>>,option<u8>>,option<binary>,option<binary>>>",
                ),
                ModelField::new(MEMBERS, "members", "list<tuple<string,list<string>>>"),
                ModelField::new(PARENT, "parent_members", "option<list<tuple<string,list<string>>>>"),
                ModelField::new(PATH, "path", "list<string>"),
            ],
        );
        let digest = description_hash(&earlier.metadata, &mut operation_budget(0)?, false)
            .map_err(|error| crumb_message(&error))?
            .digest;
        let mut earlier_bytes = digest;
        earlier_bytes.extend(encode_graph_row(
            SELECTOR,
            &earlier,
            vec![
                required_value(CHILDREN, path(Vec::new())),
                required_value(IDENTITIES, path(Vec::new())),
                required_value(MEMBERS, path(Vec::new())),
                required_value(PARENT, optional(None)),
                required_value(PATH, path(vec!["facade".into()])),
            ],
        )?);
        assert!(decode(&earlier_bytes)?.is_none());
        let rewritten = encode(NamespaceRecord {
            path: vec!["facade".into()],
            members: Vec::new(),
            child_modules: Vec::new(),
            identities: vec![NamespaceExport {
                public_name: "load".into(),
                public_path: vec!["pkg".into(), "facade".into(), "load".into()],
                source_path: vec!["records".into(), "load".into()],
                kind: "function",
                projection: NamespaceProjection::Reexport {
                    target_path: vec!["records".into(), "load".into()],
                },
                canonical: None,
                source_signature: None,
            }],
            parent_members: None,
        })?;
        assert!(decode(&rewritten)?.is_some());
        Ok(())
    }
}
