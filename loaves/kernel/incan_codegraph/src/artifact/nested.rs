//! Compiler-owned models for the graph's nested wire fields. Field and variant identities belong to these models.

use serde_json::{Map, Value as Json};

use super::super::GraphArtifactError;
use super::hash::{Field, Value};
use super::rows::Meta;

/// A typed member whose optional outer layer also preserves the JSON field's absence convention.
#[derive(Clone, Copy)]
enum Shape {
    Text,
    Count,
    Flag,
    Record(&'static Model),
    List(&'static Shape),
    ModelList(&'static Model),
}

#[derive(Clone, Copy)]
enum Missing {
    Required,
    Null,
    Omit,
}

struct Member {
    id: &'static [u8; 6],
    name: &'static str,
    shape: Shape,
    missing: Missing,
}

struct Variant {
    id: &'static [u8; 6],
    tag: &'static str,
    members: &'static [Member],
}

enum Members {
    Object(&'static [Member]),
    Tagged(&'static [Variant]),
}

struct Model {
    id: &'static [u8; 6],
    name: &'static str,
    members: Members,
}

use Missing::{Null, Omit, Required};
use Shape::{Count, Flag, List, Record, Text};

macro_rules! members {
    ($($id:literal $name:literal $shape:expr $(, $missing:ident)?;)*) => {
        &[$(Member { id: $id, name: $name, shape: $shape, missing: missing!($($missing)?) }),*]
    };
}
macro_rules! missing {
    () => {
        Required
    };
    ($value:ident) => {
        $value
    };
}
macro_rules! object {
    ($name:ident, $id:literal, $($members:tt)*) => {
        static $name: Model = Model { id: $id, name: stringify!($name), members: Members::Object(members!($($members)*)) };
    };
}
macro_rules! tagged {
    ($name:ident, $id:literal, $($key:literal $tag:literal { $($fields:tt)* })*) => {
        static $name: Model = Model { id: $id, name: stringify!($name), members: Members::Tagged(&[
            $(Variant { id: $key, tag: $tag, members: members!($($fields)*) }),*
        ]) };
    };
}

object!(PACKAGE, b"gnpack",
    b"name__" "name" Text, Null;
    b"vers__" "version" Text, Null;
    b"root__" "root_path" Text, Null;
);
object!(CONTEXT, b"gnctxs",
    b"root__" "project_root" Text;
    b"loaves" "loaves" List(&Record(&LOAF));
);
object!(LOAF, b"gnloaf",
    b"key___" "key" Text;
    b"name__" "name" Text;
    b"vers__" "version" Text;
    b"digest" "digest" Text;
    b"std___" "standard" Flag;
);
object!(BINDING, b"gnbind",
    b"name__" "local_name" Text;
    b"cano__" "canonical_identity" Record(&CANONICAL), Null;
    b"stab__" "stable_identity" Record(&STABLE), Omit;
);
object!(CANONICAL, b"gncano",
    b"nspace" "namespace" Text;
    b"origin" "origin" Record(&ORIGIN);
    b"name__" "declaration_name" Text;
    b"kind__" "declaration_kind" Text;
    b"scope_" "scope_discriminant" Count, Null;
    b"span__" "declaration_span" Record(&IDENTITY_SPAN);
);
object!(STABLE, b"gnstab",
    b"nspace" "namespace" Text;
    b"origin" "origin" Record(&ORIGIN);
    b"name__" "declaration_name" Text;
    b"kind__" "declaration_kind" Text;
    b"locatn" "location" Record(&LOCATION);
    b"signtr" "signature" Text, Omit;
);
object!(STORE_OWNER, b"gnsown",
    b"nspace" "namespace" Text;
    b"origin" "origin" Record(&ORIGIN);
    b"name__" "declaration_name" Text;
    b"kind__" "declaration_kind" Text;
    b"ord___" "binding_ordinal" Count, Omit;
    b"signtr" "signature" Text, Omit;
);
tagged!(ORIGIN, b"gnorig",
    b"module" "module" { b"path__" "path" List(&Text); }
    b"packge" "package" { b"librry" "library" Text; b"path__" "module_path" List(&Text); }
    b"rust__" "rust_crate" { b"path__" "path" List(&Text); }
    b"built_" "builtin" {}
);
tagged!(LOCATION, b"gnloca",
    b"module" "module_level" {}
    b"nested" "nested" { b"owner_" "owner" Record(&STABLE); b"ord___" "binding_ordinal" Count; }
);
object!(IDENTITY_SPAN, b"gnidsp",
    b"start_" "start" Count;
    b"end___" "end" Count;
);
object!(SPAN, b"gnspan",
    b"file__" "file" Text;
    b"start_" "start" Count;
    b"end___" "end" Count;
    b"sline_" "start_line" Count;
    b"scol__" "start_column" Count;
    b"eline_" "end_line" Count;
    b"ecol__" "end_column" Count;
);
object!(RELATED_SPAN, b"gnrsps",
    b"span__" "span" Record(&SPAN);
    b"label_" "label" Text;
);
object!(RELATED_DECLARATION, b"gnrdec",
    b"identi" "identity" Record(&CANONICAL);
    b"label_" "label" Text;
);
object!(REEXPORT, b"gnrexp",
    b"path__" "path" List(&Text);
    b"span__" "span" Record(&SPAN);
);
object!(RESOURCE, b"gncrsc",
    b"name__" "name" Text;
    b"native" "native" Text;
    b"releas" "release" Text;
);
object!(SYMBOL, b"gncsym",
    b"name__" "name" Text;
    b"native" "native" Text;
    b"params" "parameters" List(&Record(&PARAMETER));
    b"return" "return_type" Record(&C_TYPE);
    b"buffer" "buffers" List(&Record(&BUFFER)), Omit;
    b"outcom" "outcomes" List(&Record(&OUTCOME));
);
object!(BUFFER, b"gncbuf",
    b"ptr___" "pointer_parameter" Text;
    b"len___" "length_parameter" Text;
    b"elemen" "element" Text;
);
object!(PARAMETER, b"gncpar",
    b"name__" "name" Text;
    b"type__" "type" Record(&C_TYPE);
);
object!(OUTCOME, b"gncout",
    b"result" "result" Text;
    b"init__" "initializes" List(&Text);
    b"update" "updates" List(&Text);
    b"inval_" "invalidates" List(&Text);
);
tagged!(C_TYPE, b"gnctyp",
    b"scalar" "scalar" { b"spell_" "spelling" Text; }
    b"ptr___" "pointer" { b"mutabl" "mutable" Flag; b"pointe" "pointee" Record(&C_TYPE); }
    b"struct" "struct" { b"name__" "name" Text; }
    b"res___" "resource" { b"name__" "name" Text; b"access" "access" Text; }
    b"output" "output" { b"mode__" "mode" Text; b"value_" "value" Record(&C_TYPE); }
    b"null__" "nullable" { b"value_" "value" Record(&C_TYPE); }
    b"void__" "void" {}
);
object!(C_ENUM, b"gncenu",
    b"name__" "name" Text;
    b"carrie" "carrier" Text;
    b"varian" "variants" List(&Record(&C_VARIANT));
);
object!(C_VARIANT, b"gncvar",
    b"name__" "name" Text;
    b"native" "native" Text;
);
object!(C_STRUCT, b"gncstr",
    b"name__" "name" Text;
    b"native" "native" Text;
    b"fields" "fields" List(&Record(&C_MEMBER));
);
object!(C_MEMBER, b"gncmem",
    b"name__" "name" Text;
    b"type__" "type" Record(&C_TYPE);
);
object!(DIMENSION, b"gncapa",
    b"name__" "name" Text;
    b"ty____" "ty" Text;
);

/// A compiler-owned nested field in a graph record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Nested {
    Canonical,
    Stable,
    Span,
    Package,
    Contexts,
    Bindings,
    RelatedSpans,
    RelatedDeclarations,
    Reexports,
    Resources,
    Symbols,
    Enums,
    Structs,
    Scope,
    Requires,
}

impl Nested {
    /// Select the compiler model of the complete cell.
    fn shape(self) -> Shape {
        match self {
            Self::Canonical => Record(&CANONICAL),
            Self::Stable => Shape::ModelList(&STORE_OWNER),
            Self::Span => Record(&SPAN),
            Self::Package => Record(&PACKAGE),
            Self::Contexts => Shape::ModelList(&CONTEXT),
            Self::Bindings => Shape::ModelList(&BINDING),
            Self::RelatedSpans => Shape::ModelList(&RELATED_SPAN),
            Self::RelatedDeclarations => Shape::ModelList(&RELATED_DECLARATION),
            Self::Reexports => Shape::ModelList(&REEXPORT),
            Self::Resources => Shape::ModelList(&RESOURCE),
            Self::Symbols => Shape::ModelList(&SYMBOL),
            Self::Enums => Shape::ModelList(&C_ENUM),
            Self::Structs => Shape::ModelList(&C_STRUCT),
            Self::Scope => Shape::ModelList(&DIMENSION),
            Self::Requires => Shape::ModelList(&CANONICAL),
        }
    }

    /// The closed storage selector for the cell.
    pub(super) fn storage(self) -> String {
        self.shape().storage()
    }

    /// Check the wire fields and lower to a typed cell using the compiler's identities.
    pub(super) fn encode(self, value: Json) -> Result<Value, GraphArtifactError> {
        let value = if self == Self::Stable {
            owner_chain(value)?
        } else {
            value
        };
        self.shape().encode(value, 0)
    }

    /// Restore the historical wire shape from the admitted cell.
    pub(super) fn decode(self, value: Value) -> Result<Json, GraphArtifactError> {
        let value = self.shape().decode(value)?;
        if self == Self::Stable {
            restore_owners(value)
        } else {
            Ok(value)
        }
    }
}

/// Store one flat typed element per stable owner, including the binding ordinal that links it to the next owner.
fn owner_chain(mut value: Json) -> Result<Json, GraphArtifactError> {
    let mut owners = vec![];
    for _ in 0..=super::model::MAX_OWNER_DEPTH {
        let Json::Object(mut owner) = value else {
            return Err(bad_type());
        };
        let Some(Json::Object(mut location)) = owner.remove("location") else {
            return Err(bad_type());
        };
        match location.remove("kind").as_ref().and_then(Json::as_str) {
            Some("nested") => {
                let ordinal = location.remove("binding_ordinal").ok_or_else(bad_type)?;
                value = location.remove("owner").ok_or_else(bad_type)?;
                if !location.is_empty() {
                    return Err(bad_type());
                }
                owner.insert("binding_ordinal".into(), ordinal);
                owners.push(Json::Object(owner));
            }
            Some("module_level") if location.is_empty() => {
                owners.push(Json::Object(owner));
                return Ok(Json::Array(owners));
            }
            _ => return Err(bad_type()),
        }
    }
    Err(malformed("graph stable owners nest too deeply"))
}

/// Reconstruct the stable wire identity from its leaf back to the declaration naming that owner chain.
fn restore_owners(value: Json) -> Result<Json, GraphArtifactError> {
    let Json::Array(owners) = value else {
        return Err(bad_type());
    };
    if owners.len() > super::model::MAX_OWNER_DEPTH + 1 {
        return Err(malformed("graph stable owners nest too deeply"));
    }
    let mut tail = None;
    for value in owners.into_iter().rev() {
        let Json::Object(mut owner) = value else {
            return Err(bad_type());
        };
        let location = match (owner.remove("binding_ordinal"), tail) {
            (None, None) => serde_json::json!({"kind": "module_level"}),
            (Some(ordinal), Some(nested)) => Json::Object(Map::from_iter([
                ("kind".into(), Json::String("nested".into())),
                ("binding_ordinal".into(), ordinal),
                ("owner".into(), nested),
            ])),
            _ => return Err(bad_type()),
        };
        owner.insert("location".into(), location);
        tail = Some(Json::Object(owner));
    }
    tail.ok_or_else(bad_type)
}

/// All nested models named by the compiler's column descriptions or their member types.
pub(super) fn descriptions() -> impl Iterator<Item = ([u8; 7], Meta)> {
    [
        &PACKAGE,
        &CONTEXT,
        &LOAF,
        &BINDING,
        &CANONICAL,
        &STABLE,
        &ORIGIN,
        &LOCATION,
        &IDENTITY_SPAN,
        &SPAN,
        &RELATED_SPAN,
        &RELATED_DECLARATION,
        &REEXPORT,
        &RESOURCE,
        &SYMBOL,
        &BUFFER,
        &PARAMETER,
        &OUTCOME,
        &C_TYPE,
        &C_ENUM,
        &C_VARIANT,
        &C_STRUCT,
        &C_MEMBER,
        &DIMENSION,
    ]
    .into_iter()
    .map(Model::description)
}

/// Describe the flat owner model used only by independent store records.
pub(super) fn store_owner_description() -> ([u8; 7], Meta) {
    STORE_OWNER.description()
}

impl Shape {
    /// Render the cell's Crumb selector. Nominal members name their own independent descriptions.
    fn storage(self) -> String {
        match self {
            Text => "string".into(),
            Count => "u64".into(),
            Flag => "boolean".into(),
            List(inner) => format!("list<{}>", inner.storage()),
            Self::ModelList(model) => format!("list<{}>", Record(model).storage()),
            Record(model) => {
                let kind = if matches!(model.members, Members::Object(_)) {
                    "record"
                } else {
                    "enum"
                };
                format!("{kind}@{}", super::hash::hex_string(model.id))
            }
        }
    }

    /// Check wire types recursively before a nested value reaches the column builder.
    fn encode(self, json: Json, depth: usize) -> Result<Value, GraphArtifactError> {
        if depth > 128 {
            return Err(malformed("graph nested field exceeds its depth limit"));
        }
        let value = match (self, json) {
            (Text, Json::String(text)) => Value::Text(text),
            (Count, Json::Number(number)) => Value::Integer(false, u128::from(number.as_u64().ok_or_else(bad_type)?)),
            (Flag, Json::Bool(flag)) => Value::Boolean(flag),
            (List(inner), Json::Array(values)) => Value::List(
                values
                    .into_iter()
                    .map(|value| inner.encode(value, depth + 1))
                    .collect::<Result<_, _>>()?,
            ),
            (Self::ModelList(model), Json::Array(values)) => Value::List(
                values
                    .into_iter()
                    .map(|value| Record(model).encode(value, depth + 1))
                    .collect::<Result<_, _>>()?,
            ),
            (Record(model), Json::Object(object)) => model.encode(object, depth)?,
            _ => return Err(bad_type()),
        };
        Ok(value)
    }

    /// Restore a cell that the codec admitted under this exact model.
    fn decode(self, value: Value) -> Result<Json, GraphArtifactError> {
        Ok(match (self, value) {
            (Text, Value::Text(text)) => Json::String(text),
            (Count, Value::Integer(false, count)) => Json::from(u64::try_from(count).map_err(|_| bad_type())?),
            (Flag, Value::Boolean(flag)) => Json::Bool(flag),
            (List(inner), Value::List(values)) => Json::Array(
                values
                    .into_iter()
                    .map(|value| inner.decode(value))
                    .collect::<Result<_, _>>()?,
            ),
            (Self::ModelList(model), Value::List(values)) => Json::Array(
                values
                    .into_iter()
                    .map(|value| Record(model).decode(value))
                    .collect::<Result<_, _>>()?,
            ),
            (Record(model), value) => model.decode(value)?,
            _ => return Err(bad_type()),
        })
    }
}

impl Model {
    /// Declare the fixed field or variant table for this compiler-owned nominal model.
    fn description(&self) -> ([u8; 7], Meta) {
        let mut selector = [0; 7];
        selector[..6].copy_from_slice(self.id);
        let (kind, member_key, members) = match self.members {
            Members::Object(members) => ("Record", "fields", describe_members(members)),
            Members::Tagged(variants) => (
                "Enum",
                "variants",
                Meta::List(
                    variants
                        .iter()
                        .map(|variant| {
                            Meta::Map(vec![
                                ("id".into(), Meta::Binary(variant.id.to_vec())),
                                ("name".into(), Meta::Text(variant.tag.into())),
                                ("fields".into(), describe_members(variant.members)),
                                ("properties".into(), Meta::Map(Vec::new())),
                            ])
                        })
                        .collect(),
                ),
            ),
        };
        (
            selector,
            Meta::Map(vec![
                ("kind".into(), Meta::Text(kind.into())),
                ("nominal".into(), Meta::Binary(selector.to_vec())),
                (
                    "path".into(),
                    Meta::Text(format!("incan.codegraph.nested.{}/1", self.name.to_ascii_lowercase())),
                ),
                ("properties".into(), Meta::Map(Vec::new())),
                (member_key.into(), members),
            ]),
        )
    }

    /// Select the variant, if any, before checking its exact field set.
    fn encode(&self, mut object: Map<String, Json>, depth: usize) -> Result<Value, GraphArtifactError> {
        match self.members {
            Members::Object(members) => Ok(Value::Record(encode_members(members, object, depth)?)),
            Members::Tagged(variants) => {
                let tag = object.remove("kind").ok_or_else(bad_type)?;
                let variant = variants
                    .iter()
                    .find(|variant| tag.as_str() == Some(variant.tag))
                    .ok_or_else(bad_type)?;
                Ok(Value::Enum(
                    variant.id.to_vec(),
                    encode_members(variant.members, object, depth)?,
                ))
            }
        }
    }

    /// Restore the JSON tag and fields for the selected nominal value.
    fn decode(&self, value: Value) -> Result<Json, GraphArtifactError> {
        let object = match (&self.members, value) {
            (Members::Object(members), Value::Record(fields)) => decode_members(members, fields)?,
            (Members::Tagged(variants), Value::Enum(id, fields)) => {
                let variant = variants
                    .iter()
                    .find(|variant| variant.id[..] == id)
                    .ok_or_else(bad_type)?;
                let mut object = decode_members(variant.members, fields)?;
                object.insert("kind".into(), Json::String(variant.tag.into()));
                object
            }
            _ => return Err(bad_type()),
        };
        Ok(Json::Object(object))
    }
}

/// Describe nominal members with explicit identities and a single optional layer for nullable fields.
fn describe_members(members: &[Member]) -> Meta {
    Meta::List(
        members
            .iter()
            .map(|member| {
                let storage = member.shape.storage();
                let (storage, absence) = match member.missing {
                    Required => (storage, "required"),
                    Null | Omit => (format!("option<{storage}>"), "none"),
                };
                Meta::Map(vec![
                    ("id".into(), Meta::Binary(member.id.to_vec())),
                    ("name".into(), Meta::Text(member.name.into())),
                    ("type".into(), Meta::Text(storage)),
                    ("canonical".into(), Meta::Boolean(true)),
                    ("absent".into(), Meta::Text(absence.into())),
                    ("properties".into(), Meta::Map(Vec::new())),
                ])
            })
            .collect(),
    )
}

/// Check every wire member and refuse undeclared members at every nested record boundary.
fn encode_members(
    members: &[Member],
    mut object: Map<String, Json>,
    depth: usize,
) -> Result<Vec<Field>, GraphArtifactError> {
    let mut fields = Vec::with_capacity(members.len());
    for member in members {
        let (absent, value) = match (member.missing, object.remove(member.name)) {
            (Required, Some(value)) => ('r', member.shape.encode(value, depth + 1)?),
            (Required, None) | (Null, None) => {
                return Err(malformed(&format!("graph nested field misses {}", member.name)));
            }
            (Null, Some(Json::Null)) | (Omit, None) => ('n', Value::Absent),
            (Null | Omit, Some(value)) => ('n', Value::Some(Box::new(member.shape.encode(value, depth + 1)?))),
        };
        fields.push(Field {
            identity: member.id.to_vec(),
            canonical: true,
            absent,
            value,
        });
    }
    if let Some(name) = object.keys().next() {
        return Err(malformed(&format!("graph nested value has an undeclared field {name}")));
    }
    fields.sort_unstable_by(|left, right| left.identity.cmp(&right.identity));
    Ok(fields)
}

/// Restore nullable and omitted members exactly as the wire contract declares them.
fn decode_members(members: &[Member], fields: Vec<Field>) -> Result<Map<String, Json>, GraphArtifactError> {
    let mut object = Map::new();
    for field in fields {
        let member = members
            .iter()
            .find(|member| member.id[..] == field.identity)
            .ok_or_else(bad_type)?;
        let value = match (member.missing, field.value) {
            (Required, value) => member.shape.decode(value)?,
            (Null | Omit, Value::Some(value)) => member.shape.decode(*value)?,
            (Null, Value::Absent) => Json::Null,
            (Omit, Value::Absent) => continue,
            _ => return Err(bad_type()),
        };
        object.insert(member.name.into(), value);
    }
    Ok(object)
}

/// Identify a nested value that does not match the admitted model.
fn bad_type() -> GraphArtifactError {
    malformed("invalid typed graph nested value")
}

/// Identify a refusal at the graph storage boundary.
fn malformed(message: &str) -> GraphArtifactError {
    GraphArtifactError::Malformed(message.into())
}
