//! Typed registry groups. The compiler supplies the owner schema, while the artifact carries its closed descriptions.

use std::{collections::BTreeMap, sync::Arc};

use incan_semantics_core::registry_value_types::{RegistryValueType as Type, RegistryValueTypes};
use serde_json::{Value as Json, json};
use sha2::{Digest, Sha256};

use super::super::GraphArtifactError;
use super::blocks::{self, CellType};
use super::column_access::ColumnBuilder;
use super::hash::{self, Field, Node, Value};
use super::rows::{self, Meta, Stored};
use super::writer::ModelGroup;
use super::{Budget, PAYLOAD_BUDGET_BYTES};

const KEY: &[u8; 6] = b"key___";
const DESCRIPTOR: &[u8; 6] = b"descr_";
const SPELLING: &[u8; 6] = b"ctornm";
const CONTENT: &[u8; 6] = b"value_";
const REFERENCE: [u8; 7] = *b"grcref\0";
const GROUP_PREFIX: &str = "incan.codegraph.registry-values/";
const MODEL_PREFIX: &str = "incan.codegraph.registry-model/";
const WRAPPER_PREFIX: &str = "incan.codegraph.registry-wrapper/";

/// Typed registry cells under one owner description, in compiler graph order.
struct Group {
    owner: Arc<RegistryValueTypes>,
    ordinal: u32,
    types: [(Node, CellType); 2],
    columns: Vec<ColumnBuilder>,
}

/// Support source-owned registry groups alongside the fixed graph kinds.
#[derive(Default)]
pub(super) struct Registries {
    models: Vec<Stored>,
    groups: BTreeMap<[u8; 7], Group>,
    selectors: BTreeMap<String, Vec<[u8; 7]>>,
}

impl Registries {
    /// Append the key and descriptor to the record group for the checked registry.
    pub(super) fn push(
        &mut self,
        identity: &str,
        owner: &Arc<RegistryValueTypes>,
        key: Json,
        descriptor: Json,
    ) -> Result<u64, GraphArtifactError> {
        let selector = match self.selectors.get(identity).and_then(|selectors| {
            selectors.iter().find(|selector| {
                self.groups
                    .get(*selector)
                    .is_some_and(|group| Arc::ptr_eq(&group.owner, owner) || group.owner.as_ref() == owner.as_ref())
            })
        }) {
            Some(selector) => *selector,
            None => self.add_group(identity, owner)?,
        };
        let group = self.groups.get_mut(&selector).ok_or_else(bad_value)?;
        let row = u32::try_from(group.columns[0].len()).map_err(|_| bad_value())?;
        let values = [(&owner.descriptor, descriptor), (&owner.key, key)];
        for ((column, (node, cell)), (ty, value)) in group.columns.iter_mut().zip(&group.types).zip(values) {
            let value = encode(ty, value, node, &self.models)?;
            column.push_typed(value, cell, &self.models).ok_or_else(bad_value)?;
        }
        Ok(u64::from(group.ordinal) << 32 | u64::from(row))
    }

    /// Admit the two source-owned cell types and attach them to a registry-specific record description.
    fn add_group(&mut self, identity: &str, owner: &Arc<RegistryValueTypes>) -> Result<[u8; 7], GraphArtifactError> {
        let ordinal = u32::try_from(self.groups.len()).map_err(|_| bad_value())?;
        let description_path = format!("{GROUP_PREFIX}{ordinal}/{identity}");
        let selector = selector(GROUP_PREFIX, description_path.as_bytes());
        if self.groups.contains_key(&selector) {
            return Err(malformed("graph registry selector collision"));
        }
        let descriptor = storage(&owner.descriptor, &mut self.models)?;
        let key = storage(&owner.key, &mut self.models)?;
        let types = [cell_type(&descriptor)?, cell_type(&key)?];
        let fields = vec![
            member(DESCRIPTOR, "descriptor", descriptor, false),
            member(KEY, "key", key, false),
        ];
        admit(&mut self.models, selector, description_path, fields)?;
        self.models.sort_by(|left, right| left.key.cmp(&right.key));
        self.groups.insert(
            selector,
            Group {
                owner: Arc::clone(owner),
                ordinal,
                types,
                columns: vec![ColumnBuilder::indexed(), ColumnBuilder::indexed()],
            },
        );
        self.selectors.entry(identity.to_owned()).or_default().push(selector);
        Ok(selector)
    }

    /// Release the typed groups and all their inline descriptions to the envelope writer.
    pub(super) fn finish(self) -> (impl Iterator<Item = ModelGroup>, Vec<Stored>) {
        (
            self.groups
                .into_iter()
                .map(|(selector, group)| (selector, group.columns)),
            self.models,
        )
    }
}

/// Verify the inline description and return the group ordinal and its registry identity.
pub(super) fn group_identity(entry: &Stored) -> Option<(u32, &str)> {
    let path = path(entry)?;
    let (ordinal, identity) = path.strip_prefix(GROUP_PREFIX)?.split_once('/')?;
    if !entry.inline
        || !entry.record
        || entry.key != selector(GROUP_PREFIX, path.as_bytes())
        || entry.fields.len() != 2
        || entry.fields[0].identity != DESCRIPTOR
        || entry.fields[1].identity != KEY
        || entry.fields.iter().any(|field| field.absent != 'r')
    {
        return None;
    }
    Some((ordinal.parse().ok()?, identity))
}

/// Recognize the subordinate inline descriptions used by a registry's source-owned cells.
pub(super) fn is_model(entry: &Stored) -> bool {
    entry.inline
        && entry.record
        && path(entry).is_some_and(|path| path.starts_with(MODEL_PREFIX) || path.starts_with(WRAPPER_PREFIX))
}

/// Restore a checked registry value following the source-owned field descriptions in the graph dictionary.
pub(super) fn decode(value: Value, node: &Node, dictionary: &[Stored]) -> Result<Json, GraphArtifactError> {
    let (tag, value) = match (value, node) {
        (Value::Union(selected, value), Node::Container(kind, _)) if kind == "union" => {
            return decode(*value, &selected, dictionary);
        }
        (Value::Absent, Node::Container(kind, _)) if kind == "option" => ("none", Json::Null),
        (Value::Some(value), Node::Container(kind, inner)) if kind == "option" => {
            ("option", decode(*value, &inner[0], dictionary)?)
        }
        (Value::List(items), Node::Container(kind, inner)) if kind == "list" => match &inner[0] {
            Node::Container(kind, pair) if kind == "tuple" => {
                let [key_ty, value_ty] = pair.as_slice() else {
                    return Err(bad_value());
                };
                let entries = items.into_iter().map(|item| {
                        let Value::Tuple(items) = item else { return Err(bad_value()) };
                        let Ok([key, value]) = <[Value; 2]>::try_from(items) else { return Err(bad_value()) };
                        Ok(json!({"key": decode(key, key_ty, dictionary)?, "value": decode(value, value_ty, dictionary)?}))
                    }).collect::<Result<Vec<_>, GraphArtifactError>>()?;
                ("dict", Json::Array(entries))
            }
            ty => (
                "list",
                Json::Array(
                    items
                        .into_iter()
                        .map(|item| decode(item, ty, dictionary))
                        .collect::<Result<_, _>>()?,
                ),
            ),
        },
        (Value::Tuple(items), Node::Container(kind, _)) if kind == "tuple" => {
            let Ok([Value::Float(_), Value::Text(spelling)]) = <[Value; 2]>::try_from(items) else {
                return Err(bad_value());
            };
            ("float", Json::String(spelling))
        }
        (Value::Record(fields), Node::Nominal(..)) => decode_model(fields, node, dictionary)?,
        (Value::Boolean(flag), Node::Scalar(_)) => ("bool", Json::Bool(flag)),
        (Value::Text(text), Node::Scalar(_)) => ("string", Json::String(text)),
        (Value::Binary(bytes), Node::Scalar(_)) => ("bytes", json!(bytes.as_ref())),
        (Value::Integer(negative, magnitude), Node::Scalar(_)) => {
            let number = if negative {
                0i64.checked_sub_unsigned(u64::try_from(magnitude).map_err(|_| bad_value())?)
            } else {
                i64::try_from(magnitude).ok()
            };
            ("int", Json::from(number.ok_or_else(bad_value)?))
        }
        _ => return Err(bad_value()),
    };
    Ok(json!({"kind": tag, "value": value}))
}

/// Reconstruct the historical wire projection of an admitted source nominal value.
fn decode_model(
    fields: Vec<Field>,
    node: &Node,
    dictionary: &[Stored],
) -> Result<(&'static str, Json), GraphArtifactError> {
    let entry = describe_node(node, dictionary)?;
    let path = path(entry).ok_or_else(bad_value)?;
    let mut fields: BTreeMap<_, _> = fields.into_iter().map(|field| (field.identity, field.value)).collect();
    if let Some(kind) = path
        .strip_prefix(WRAPPER_PREFIX)
        .and_then(|path| path.split('/').next())
    {
        return match (kind, fields.remove(CONTENT.as_slice())) {
            ("unit", None) => Ok(("none", Json::Null)),
            ("type", Some(Value::Text(name))) => Ok(("type", Json::String(name))),
            ("enum" | "const_ref", Some(Value::List(path))) => {
                let fragments = path
                    .into_iter()
                    .map(|fragment| {
                        let Value::Text(fragment) = fragment else {
                            return Err(bad_value());
                        };
                        Ok(Json::String(fragment))
                    })
                    .collect::<Result<_, _>>()?;
                Ok(("const_ref", Json::Array(fragments)))
            }
            ("frozen_text", Some(Value::Text(value))) => Ok(("string", Json::String(value))),
            ("frozen_bytes", Some(Value::Binary(value))) => Ok(("bytes", json!(value.as_ref()))),
            ("pointer_integer", Some(value)) => {
                let wire = decode(value, member_node(entry, CONTENT)?, dictionary)?;
                let (_, value) = tagged(wire)?;
                Ok(("int", value))
            }
            ("newtype", Some(value)) => {
                let name = constructor(&mut fields)?;
                let ty = &entry
                    .fields
                    .iter()
                    .find(|field| field.identity == CONTENT)
                    .ok_or_else(bad_value)?
                    .storage;
                Ok((
                    "newtype",
                    json!({"name": name, "value": decode(value, ty, dictionary)?}),
                ))
            }
            _ => Err(bad_value()),
        };
    }
    if !path.starts_with(MODEL_PREFIX) {
        return Err(bad_value());
    }
    let name = constructor(&mut fields)?;
    let mut projected = BTreeMap::new();
    for field in &entry.fields {
        if let Some(Value::Some(value)) = fields.remove(&field.identity) {
            let Node::Container(kind, inner) = &field.storage else {
                return Err(bad_value());
            };
            if kind != "option" {
                return Err(bad_value());
            }
            let name = meta_text(&field.metadata, "name").ok_or_else(bad_value)?;
            projected.insert(
                name,
                json!({"name": name, "value": decode(*value, &inner[0], dictionary)?}),
            );
        }
    }
    Ok((
        "model",
        json!({"name": name, "fields": projected.into_values().collect::<Vec<_>>()}),
    ))
}

/// Remove the nominal constructor spelling retained for the historical JSON projection.
fn constructor(fields: &mut BTreeMap<Vec<u8>, Value>) -> Result<String, GraphArtifactError> {
    let Some(Value::Text(name)) = fields.remove(SPELLING.as_slice()) else {
        return Err(bad_value());
    };
    Ok(name)
}

/// Project a checked value through its declared node and its independent symbolic reference alternative.
fn encode(ty: &Type, value: Json, node: &Node, dictionary: &[Stored]) -> Result<Value, GraphArtifactError> {
    let (tag, value) = tagged(value)?;
    if let Node::Container(kind, alternatives) = node
        && kind == "union"
    {
        let reference = tag == "const_ref";
        let selected = alternatives
            .iter()
            .find(|node| is_reference_node(node) == reference)
            .ok_or_else(bad_value)?;
        let value = if reference {
            record(CONTENT, reference_path(value)?)
        } else {
            encode_direct(ty, &tag, value, selected, dictionary)?
        };
        return Ok(Value::Union(selected.clone(), Box::new(value)));
    }
    encode_direct(ty, &tag, value, node, dictionary)
}

/// Encode a structural value through its specific type, using the admitted written nodes for nested members.
fn encode_direct(
    ty: &Type,
    tag: &str,
    value: Json,
    node: &Node,
    dictionary: &[Stored],
) -> Result<Value, GraphArtifactError> {
    Ok(match (ty, tag, value) {
        (Type::Integer(_), "int", Json::Number(value)) => integer(&value)?,
        (Type::PointerInteger(_), "int", Json::Number(value)) => record(CONTENT, integer(&value)?),
        (Type::Float(storage), "float", Json::String(spelling)) => float(storage, spelling)?,
        (Type::Boolean, "bool", Json::Bool(value)) => Value::Boolean(value),
        (Type::Text, "string", Json::String(value)) => Value::Text(value),
        (Type::FrozenText, "string", Json::String(value)) => record(CONTENT, Value::Text(value)),
        (Type::Bytes, "bytes", value) => Value::Binary(serde_json::from_value::<Vec<u8>>(value)?.into()),
        (Type::FrozenBytes, "bytes", value) => {
            record(CONTENT, Value::Binary(serde_json::from_value::<Vec<u8>>(value)?.into()))
        }
        (Type::Unit, "none", Json::Null) => Value::Record(Vec::new()),
        (Type::TypeToken(_), "type", Json::String(value)) => record(CONTENT, Value::Text(value)),
        (Type::Enum(_), "const_ref", value) => record(CONTENT, reference_path(value)?),
        (Type::Option(_), "none", Json::Null) => Value::Absent,
        (Type::Option(ty), "option", value) => {
            Value::Some(Box::new(encode(ty, value, one_argument(node, "option")?, dictionary)?))
        }
        (Type::List(ty), "list", Json::Array(values)) => {
            let item = one_argument(node, "list")?;
            Value::List(
                values
                    .into_iter()
                    .map(|value| encode(ty, value, item, dictionary))
                    .collect::<Result<_, _>>()?,
            )
        }
        (Type::Dict(key, ty), "dict", Json::Array(entries)) => {
            let Node::Container(kind, fields) = one_argument(node, "list")? else {
                return Err(bad_value());
            };
            let [key_node, value_node] = fields.as_slice() else {
                return Err(bad_value());
            };
            if kind != "tuple" {
                return Err(bad_value());
            }
            Value::List(
                entries
                    .into_iter()
                    .map(|entry| {
                        let [key_value, value] = take_exact(entry, ["key", "value"])?;
                        Ok(Value::Tuple(vec![
                            encode(key, key_value, key_node, dictionary)?,
                            encode(ty, value, value_node, dictionary)?,
                        ]))
                    })
                    .collect::<Result<_, GraphArtifactError>>()?,
            )
        }
        (Type::Newtype(_, ty), "newtype", value) => {
            let [name, value] = take_exact(value, ["name", "value"])?;
            let Json::String(name) = name else {
                return Err(bad_value());
            };
            let inner = member_node(describe_node(node, dictionary)?, CONTENT)?;
            Value::Record(vec![
                member_value(SPELLING, Value::Text(name), 'r'),
                member_value(CONTENT, encode(ty, value, inner, dictionary)?, 'r'),
            ])
        }
        (Type::Model(_, fields), "model", value) => {
            encode_model(fields, value, describe_node(node, dictionary)?, dictionary)?
        }
        _ => return Err(bad_value()),
    })
}

/// Match descriptor members by the source owner's identities and keep explicit presence.
fn encode_model(
    fields: &[incan_semantics_core::registry_value_types::RegistryValueField],
    value: Json,
    entry: &Stored,
    dictionary: &[Stored],
) -> Result<Value, GraphArtifactError> {
    let [name, projected] = take_exact(value, ["name", "fields"])?;
    let (Json::String(name), Json::Array(projected)) = (name, projected) else {
        return Err(bad_value());
    };
    let mut values = BTreeMap::new();
    for field in projected {
        let [name, value] = take_exact(field, ["name", "value"])?;
        let Json::String(name) = name else {
            return Err(bad_value());
        };
        if values.insert(name, value).is_some() {
            return Err(bad_value());
        }
    }
    let mut members = vec![member_value(SPELLING, Value::Text(name), 'r')];
    for field in fields {
        let value = if let Some(value) = values.remove(&field.name) {
            let node = one_argument(member_node(entry, &field.identity)?, "option")?;
            Value::Some(Box::new(encode(&field.ty, value, node, dictionary)?))
        } else {
            Value::Absent
        };
        members.push(member_value(&field.identity, value, 'n'));
    }
    if !values.is_empty() {
        return Err(malformed("undeclared member in a checked registry model"));
    }
    Ok(Value::Record(members))
}

/// Read the one element type of an admitted collection or option.
fn one_argument<'a>(node: &'a Node, expected: &str) -> Result<&'a Node, GraphArtifactError> {
    if let Node::Container(kind, arguments) = node
        && kind == expected
        && let [argument] = arguments.as_slice()
    {
        return Ok(argument);
    }
    Err(bad_value())
}

/// Find a written nominal description through the admitted Crumb selector.
fn describe_node<'a>(node: &Node, dictionary: &'a [Stored]) -> Result<&'a Stored, GraphArtifactError> {
    let key = hash::closed_selector(node).ok_or_else(bad_value)?;
    dictionary.iter().find(|entry| entry.key == key).ok_or_else(bad_value)
}

/// Find a declared member's storage type by identity.
fn member_node<'a>(entry: &'a Stored, identity: &[u8]) -> Result<&'a Node, GraphArtifactError> {
    entry
        .fields
        .iter()
        .find(|field| field.identity == identity)
        .map(|field| &field.storage)
        .ok_or_else(bad_value)
}

/// Recognize the canonical symbolic reference alternative.
fn is_reference_node(node: &Node) -> bool {
    matches!(node, Node::Nominal(_, identity, _) if identity == &REFERENCE[..6])
}

/// Encode the ordered path the checker kept for a reference.
fn reference_path(value: Json) -> Result<Value, GraphArtifactError> {
    let Json::Array(parts) = value else {
        return Err(bad_value());
    };
    parts
        .into_iter()
        .map(|part| {
            let Json::String(part) = part else {
                return Err(bad_value());
            };
            Ok(Value::Text(part))
        })
        .collect::<Result<_, _>>()
        .map(Value::List)
}

/// Restore the historical signed wire carrier before writing the exact stored integer width.
fn integer(number: &serde_json::Number) -> Result<Value, GraphArtifactError> {
    let number = number.as_i64().ok_or_else(bad_value)?;
    Ok(Value::Integer(number < 0, u128::from(number.unsigned_abs())))
}

/// Carry the checked scalar and its historical exact display spelling together in the typed cell.
fn float(storage: &str, spelling: String) -> Result<Value, GraphArtifactError> {
    let digits = spelling
        .strip_suffix("f32")
        .or_else(|| spelling.strip_suffix("f64"))
        .unwrap_or(&spelling)
        .replace('_', "");
    let bits = if storage == "fp32" {
        digits.parse::<f32>().map_err(|_| bad_value())?.to_be_bytes().to_vec()
    } else {
        digits.parse::<f64>().map_err(|_| bad_value())?.to_be_bytes().to_vec()
    };
    Ok(Value::Tuple(vec![Value::Float(bits), Value::Text(spelling)]))
}

/// Describe one source type and every nominal it names, regardless of which values are present.
fn storage(ty: &Type, dictionary: &mut Vec<Stored>) -> Result<String, GraphArtifactError> {
    let direct = direct_storage(ty, dictionary)?;
    if matches!(ty, Type::Enum(_)) {
        return Ok(direct);
    }
    if !dictionary.iter().any(|entry| entry.key == REFERENCE) {
        admit(
            dictionary,
            REFERENCE,
            format!("{WRAPPER_PREFIX}const_ref/"),
            vec![member(CONTENT, "path", "list<string>".into(), false)],
        )?;
    }
    let mut members = [direct, nominal(&REFERENCE)];
    members.sort_by_cached_key(|spelling| (Sha256::digest(spelling.as_bytes()), spelling.clone()));
    Ok(format!("union<{},{}>", members[0], members[1]))
}

/// Describe the recursively typed payload, preserving source-specific scalar identities in nominal wrappers.
fn direct_storage(ty: &Type, dictionary: &mut Vec<Stored>) -> Result<String, GraphArtifactError> {
    Ok(match ty {
        Type::Integer(storage) => storage.clone(),
        Type::Float(storage) => format!("tuple<{storage},string>"),
        Type::Boolean => "boolean".into(),
        Type::Text => "string".into(),
        Type::Bytes => "binary".into(),
        Type::FrozenText => wrapper(
            ty,
            "frozen_text",
            "",
            vec![member(CONTENT, "value", "string".into(), false)],
            dictionary,
        )?,
        Type::FrozenBytes => wrapper(
            ty,
            "frozen_bytes",
            "",
            vec![member(CONTENT, "value", "binary".into(), false)],
            dictionary,
        )?,
        Type::PointerInteger(signed) => {
            let (name, storage) = if *signed { ("isize", "i64") } else { ("usize", "u64") };
            wrapper(
                ty,
                "pointer_integer",
                name,
                vec![member(CONTENT, "value", storage.into(), false)],
                dictionary,
            )?
        }

        Type::Option(ty) => format!("option<{}>", storage(ty, dictionary)?),
        Type::List(ty) => format!("list<{}>", storage(ty, dictionary)?),
        Type::Dict(key, ty) => format!(
            "list<tuple<{},{}>>",
            storage(key, dictionary)?,
            storage(ty, dictionary)?
        ),
        Type::Unit => wrapper(ty, "unit", "", Vec::new(), dictionary)?,
        Type::TypeToken(name) => wrapper(
            ty,
            "type",
            name,
            vec![member(CONTENT, "spelling", "string".into(), false)],
            dictionary,
        )?,
        Type::Enum(name) => wrapper(
            ty,
            "enum",
            name,
            vec![member(CONTENT, "path", "list<string>".into(), false)],
            dictionary,
        )?,
        Type::Newtype(name, inner) => {
            let inner = storage(inner, dictionary)?;
            wrapper(
                ty,
                "newtype",
                name,
                vec![
                    member(SPELLING, "constructor", "string".into(), false),
                    member(CONTENT, "value", inner, false),
                ],
                dictionary,
            )?
        }
        Type::Model(name, fields) => {
            let selector = type_selector(MODEL_PREFIX, ty)?;
            let mut members = vec![member(SPELLING, "constructor", "string".into(), false)];
            for field in fields {
                members.push(member(
                    &field.identity,
                    &field.name,
                    storage(&field.ty, dictionary)?,
                    true,
                ));
            }
            admit(dictionary, selector, format!("{MODEL_PREFIX}{name}"), members)?;
            nominal(&selector)
        }
    })
}

/// Admit a nominal wrapper for a source type whose wire projection includes syntax evidence.
fn wrapper(
    ty: &Type,
    kind: &str,
    name: &str,
    fields: Vec<Meta>,
    dictionary: &mut Vec<Stored>,
) -> Result<String, GraphArtifactError> {
    let selector = type_selector(WRAPPER_PREFIX, ty)?;
    admit(dictionary, selector, format!("{WRAPPER_PREFIX}{kind}/{name}"), fields)?;
    Ok(nominal(&selector))
}

/// Compute a six-byte nominal identity from a domain-separated digest.
fn selector(domain: &str, identity: &[u8]) -> [u8; 7] {
    let mut hash = Sha256::new();
    hash.update(domain);
    hash.update(identity);
    let mut selector = [0; 7];
    selector[..6].copy_from_slice(&hash.finalize()[..6]);
    selector
}

/// Include the complete type and field identities in the nominal identity, even when no values are present.
fn type_selector(domain: &str, ty: &Type) -> Result<[u8; 7], GraphArtifactError> {
    Ok(selector(domain, &serde_json::to_vec(ty)?))
}

/// Render a closed nominal record selector with no type arguments.
fn nominal(selector: &[u8; 7]) -> String {
    format!("record@{}", hash::hex_string(&selector[..6]))
}

/// Prepare the native codec's view of a closed storage type.
fn cell_type(storage: &str) -> Result<(Node, CellType), GraphArtifactError> {
    let node = rows::parse_type(storage, &mut budget()).map_err(malformed)?;
    let cell = blocks::from_node(&node).ok_or_else(bad_value)?;
    Ok((node, cell))
}

/// Register a source-owned description, refusing conflicting definitions of the same selector.
fn admit(
    dictionary: &mut Vec<Stored>,
    selector: [u8; 7],
    path: String,
    fields: Vec<Meta>,
) -> Result<(), GraphArtifactError> {
    let meta = Meta::Map(vec![
        ("kind".into(), Meta::Text("Record".into())),
        ("nominal".into(), Meta::Binary(selector.to_vec())),
        ("path".into(), Meta::Text(path)),
        ("fields".into(), Meta::List(fields)),
        ("properties".into(), Meta::Map(Vec::new())),
    ]);
    let entry = rows::admit(meta, true, &[], &mut budget()).map_err(malformed)?;
    if let Some(existing) = dictionary.iter().find(|entry| entry.key == selector) {
        if existing.digest != entry.digest {
            return Err(malformed("conflicting checked graph registry descriptions"));
        }
    } else {
        dictionary.push(entry);
    }
    Ok(())
}

/// Declare one stable field identity and its exact storage type.
fn member(id: &[u8], name: &str, storage: String, optional: bool) -> Meta {
    let (ty, absent) = if optional {
        (format!("option<{storage}>"), "none")
    } else {
        (storage, "required")
    };
    Meta::Map(vec![
        ("id".into(), Meta::Binary(id.to_vec())),
        ("name".into(), Meta::Text(name.into())),
        ("type".into(), Meta::Text(ty)),
        ("canonical".into(), Meta::Boolean(true)),
        ("absent".into(), Meta::Text(absent.into())),
        ("properties".into(), Meta::Map(Vec::new())),
    ])
}

/// Create a nominal record with one known member.
fn record(id: &[u8], value: Value) -> Value {
    Value::Record(vec![member_value(id, value, 'r')])
}

/// Match the value to the same identity and presence policy as its schema.
fn member_value(id: &[u8], value: Value, absent: char) -> Field {
    Field {
        identity: id.to_vec(),
        canonical: true,
        absent,
        value,
    }
}

/// Read the wire tag without accepting additional JSON object fields.
fn tagged(value: Json) -> Result<(String, Json), GraphArtifactError> {
    let [tag, value] = take_exact(value, ["kind", "value"])?;
    let Json::String(tag) = tag else {
        return Err(bad_value());
    };
    Ok((tag, value))
}

/// Consume exactly the named members of a typed projection.
fn take_exact<const N: usize>(value: Json, names: [&str; N]) -> Result<[Json; N], GraphArtifactError> {
    let Json::Object(mut object) = value else {
        return Err(bad_value());
    };
    if object.len() != N {
        return Err(bad_value());
    }
    let values = names
        .into_iter()
        .map(|name| object.remove(name).ok_or_else(bad_value))
        .collect::<Result<Vec<_>, _>>()?;
    values.try_into().map_err(|_| bad_value())
}

/// Read a description's nominal path.
fn path(entry: &Stored) -> Option<&str> {
    meta_text(&entry.metadata, "path")
}

/// Read a text property of an admitted Crumb description.
fn meta_text<'a>(meta: &'a Meta, key: &str) -> Option<&'a str> {
    let Meta::Map(entries) = meta else { return None };
    entries.iter().find_map(|(name, value)| match value {
        Meta::Text(value) if name == key => Some(value.as_str()),
        _ => None,
    })
}

/// Per-description admission uses the same limits as fixed compiler descriptions.
fn budget() -> Budget {
    Budget::new(PAYLOAD_BUDGET_BYTES, 1_048_576, 128)
}

/// Report a value that does not match the checked registry owner's description.
fn bad_value() -> GraphArtifactError {
    malformed("invalid typed graph registry value")
}

/// Report a refusal at the graph storage boundary.
fn malformed(message: &str) -> GraphArtifactError {
    GraphArtifactError::Malformed(message.into())
}
