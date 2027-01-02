//! Shred portable graph records into their typed column groups, interning repeated identities and string lists.
//!
//! The writer keeps each stored Crumb column in Crumb's compact column builder, appends each record's fields to its
//! kind's columns as the record arrives, and refuses a field its kind's model does not declare. A record's wire value
//! lives only while it is shredded. Interned values get row ordinals in first-use order, and a nested stable owner is
//! interned before the identity that names it. Nothing here depends on anything but the records' own order, so the
//! same records always produce the same columns.

use std::collections::HashMap;

use incan_semantics_core::registry_value_types::RegistryValueTypes;
use serde_json::{Map, Value as Json};
use std::sync::Arc;

use super::super::GraphArtifactError;
use super::blocks::{self, CellType};
use super::column_access::ColumnBuilder;
use super::hash::Value;
use super::model::{self, Form, KINDS, Presence, TABLES, Table};
use super::rows::{self, Stored};
use super::{Budget, Meta, nested, registry::Registries};

/// The columns of one record kind, and where each field's parts sit among them.
struct KindColumns {
    rows: usize,
    columns: Vec<ColumnBuilder>,
    parts: Vec<Vec<usize>>,
    types: Vec<Option<CellType>>,
}

/// One interned table's columns, and the first-use ordinal of each distinct value whose key is not its only column.
struct Interned {
    ordinals: HashMap<String, u32>,
    columns: Vec<ColumnBuilder>,
    rows: u32,
}

impl Interned {
    /// An empty table with the columns of its model.
    fn new(table: Table) -> Result<Self, GraphArtifactError> {
        Ok(Self {
            ordinals: HashMap::new(),
            columns: builders(table.model().2.iter()),
            rows: 0,
        })
    }
}

/// Start column builders using the model's stored types and absence policies.
fn builders<'a>(columns: impl Iterator<Item = &'a model::Column>) -> Vec<ColumnBuilder> {
    columns
        .map(|column| ColumnBuilder::new(&column.storage, column.optional))
        .collect()
}

/// Cache the admitted selector of a nested column before appending its first row.
fn column_type(column: &model::Column) -> Result<Option<CellType>, GraphArtifactError> {
    if !column.storage.starts_with("list<") && !column.storage.starts_with("record@") {
        return Ok(None);
    }
    let storage = if column.optional {
        format!("option<{}>", column.storage)
    } else {
        column.storage.clone()
    };
    let mut budget = Budget::new(super::PAYLOAD_BUDGET_BYTES, 1_048_576, 128);
    let node = rows::parse_type(&storage, &mut budget).map_err(malformed)?;
    blocks::from_node(&node)
        .map(Some)
        .ok_or_else(|| malformed("invalid graph nested column selector"))
}

/// Admit the compiler's nested descriptions as references, including types of entirely absent columns.
fn nested_descriptions() -> Result<Vec<Stored>, GraphArtifactError> {
    let mut budget = Budget::new(super::PAYLOAD_BUDGET_BYTES, 1_048_576, 128);
    nested::descriptions()
        .map(|(_, description)| rows::admit(description, false, &[], &mut budget).map_err(malformed))
        .collect()
}

/// One group to write: the selector of its model and its columns in identity order.
pub(super) type ModelGroup = ([u8; 7], Vec<ColumnBuilder>);

/// Every column of a graph under construction.
pub(in crate::artifact) struct GraphWriter {
    kinds: Vec<KindColumns>,
    registries: Registries,
    nested: Vec<Stored>,
    digests: Interned,
    texts: Interned,
    lists: Interned,
    origins: Interned,
    canonicals: Interned,
    stables: Interned,
    stable_heights: Vec<usize>,
    order: ColumnBuilder,
    index: Vec<(Box<str>, u8, u32)>,
}

impl GraphWriter {
    /// An empty graph with the columns of every record kind laid out by identity.
    pub(in crate::artifact) fn new() -> Result<Self, GraphArtifactError> {
        let kinds = KINDS
            .iter()
            .map(|kind| {
                let columns = model::kind_columns(kind);
                let mut parts = vec![Vec::new(); kind.fields().count()];
                for (position, (field, part, _)) in columns.iter().enumerate() {
                    if parts[*field].len() <= *part {
                        parts[*field].resize(part + 1, usize::MAX);
                    }
                    parts[*field][*part] = position;
                }
                Ok(KindColumns {
                    rows: 0,
                    columns: builders(columns.iter().map(|(_, _, column)| column)),
                    types: columns
                        .iter()
                        .map(|(_, _, column)| column_type(column))
                        .collect::<Result<_, _>>()?,
                    parts,
                })
            })
            .collect::<Result<_, GraphArtifactError>>()?;
        Ok(Self {
            kinds,
            registries: Registries::default(),
            nested: Vec::new(),
            digests: Interned::new(Table::Digests)?,
            texts: Interned::new(Table::Texts)?,
            lists: Interned::new(Table::Lists)?,
            origins: Interned::new(Table::Origins)?,
            canonicals: Interned::new(Table::Canonicals)?,
            stables: Interned::new(Table::Stables)?,
            stable_heights: Vec::new(),
            order: ColumnBuilder::new("u8", false),
            index: Vec::new(),
        })
    }

    /// Append one portable record, tagged by its `record` field, to its kind's columns.
    pub(in crate::artifact) fn push(
        &mut self,
        record: Json,
        owner: Option<&Arc<RegistryValueTypes>>,
    ) -> Result<(), GraphArtifactError> {
        let Json::Object(mut fields) = record else {
            return Err(malformed("expected graph object"));
        };
        let Some(Json::String(tag)) = fields.remove("record") else {
            return Err(malformed("missing graph record kind"));
        };
        let ordinal = KINDS
            .iter()
            .position(|kind| kind.tag == tag)
            .ok_or_else(|| malformed(&format!("unknown graph record kind {tag}")))?;
        if (self.order.len() == 0) != (ordinal == 0) {
            return Err(malformed("expected exactly one leading header"));
        }
        if tag == "registry" {
            let owner = owner.ok_or_else(|| malformed("graph registry values require checked owner descriptions; retain the layout-8 graph until re-export"))?;
            let key = take(&mut fields, "key")?;
            let descriptor = take(&mut fields, "descriptor")?;
            let identity = fields
                .get("registry_identity")
                .and_then(Json::as_str)
                .ok_or_else(|| malformed("missing checked graph registry identity"))?;
            let row = self.registries.push(identity, owner, key, descriptor)?;
            fields.insert("key".into(), Json::from(row));
            fields.insert("descriptor".into(), Json::from(row));
        }
        let kind = &KINDS[ordinal];
        let row = self.kinds[ordinal].rows;
        let mut stored = Vec::new();
        for field in kind.fields() {
            let value = match fields.remove(field.name) {
                Some(Json::Null) => None,
                value => value,
            };
            if field.name == "id" {
                match &value {
                    Some(Json::String(id)) if !id.is_empty() => {
                        self.index.push((id.as_str().into(), small(ordinal)?, ordinal_of(row)?));
                    }
                    _ => return Err(malformed("invalid graph record identity")),
                }
            }
            stored.push(self.field_parts(field, value)?);
        }
        if let Some(name) = fields.keys().next() {
            return Err(malformed(&format!("graph {tag} record has an undeclared field {name}")));
        }
        let columns = &mut self.kinds[ordinal];
        for (parts, values) in columns.parts.iter().zip(stored) {
            for (position, value) in parts.iter().zip(values) {
                let builder = &mut columns.columns[*position];
                let accepted = if let Some(node) = &columns.types[*position] {
                    builder.push_typed(value, node, &self.nested)
                } else {
                    builder.push(value)
                };
                accepted.ok_or_else(|| malformed(&format!("a graph {tag} value does not fit its column")))?;
            }
        }
        columns.rows += 1;
        self.order
            .push(unsigned(u64::from(small(ordinal)?)))
            .ok_or_else(|| malformed("invalid graph order"))?;
        Ok(())
    }

    /// The stored values of one field's columns, in the field's part order.
    fn field_parts(&mut self, field: &model::Field, value: Option<Json>) -> Result<Vec<Value>, GraphArtifactError> {
        let maybe = field.presence != Presence::Required;
        let Some(value) = value else {
            if maybe {
                return Ok(vec![Value::Absent; model::field_columns(field).len()]);
            }
            return Err(malformed(&format!("graph record misses its required {}", field.name)));
        };
        let wrap = |value: Value| if maybe { Value::Some(Box::new(value)) } else { value };
        Ok(match field.form {
            Form::Text => vec![wrap(Value::Text(text(value)?))],
            Form::Shared => vec![wrap(unsigned(u64::from(self.shared(text(value)?)?)))],
            Form::Id => {
                let id = text(value)?;
                let (before, digest, after) = split_digest(&id);
                let digest = digest.map(|digest| self.digest(digest)).transpose()?;
                vec![
                    optional(digest.map(|digest| unsigned(u64::from(digest)))),
                    wrap(Value::Text(before.to_owned())),
                    if after.is_empty() {
                        Value::Absent
                    } else {
                        Value::Some(Box::new(Value::Text(after.to_owned())))
                    },
                ]
            }
            Form::Count | Form::RegistryValue => vec![wrap(unsigned(count(&value)?))],
            Form::Flag => vec![wrap(Value::Boolean(
                value.as_bool().ok_or_else(|| malformed("expected graph flag"))?,
            ))],
            Form::Strings => vec![wrap(unsigned(u64::from(self.list(value)?)))],
            Form::Canonical => vec![wrap(unsigned(u64::from(self.canonical(value)?)))],
            Form::Stable => vec![wrap(unsigned(u64::from(self.stable(value, 0)?)))],
            Form::Span => {
                let Json::Object(mut span) = value else {
                    return Err(malformed("expected graph span"));
                };
                let mut parts = Vec::with_capacity(7);
                for name in ["start", "end", "start_line", "start_column", "end_line", "end_column"] {
                    parts.push(wrap(unsigned(count(&take(&mut span, name)?)?)));
                }
                parts.push(wrap(Value::Text(text(take(&mut span, "file")?)?)));
                finished(&span, "span")?;
                parts
            }
            Form::Nested(nested) => {
                if self.nested.is_empty() {
                    self.nested = nested_descriptions()?;
                    self.nested.sort_by(|left, right| left.key.cmp(&right.key));
                }
                vec![wrap(nested.encode(value)?)]
            }
        })
    }

    /// Intern one 32-byte digest in the digest table.
    fn digest(&mut self, digest: Vec<u8>) -> Result<u32, GraphArtifactError> {
        if let Some(ordinal) = self.digests.columns[0].ordinal(&digest) {
            return Ok(ordinal);
        }
        append(&mut self.digests, vec![Value::Binary(digest.into())])
    }

    /// Intern one text in the shared text table.
    fn shared(&mut self, text: String) -> Result<u32, GraphArtifactError> {
        if let Some(ordinal) = self.texts.columns[0].ordinal(text.as_bytes()) {
            return Ok(ordinal);
        }
        append(&mut self.texts, vec![Value::Text(text)])
    }

    /// Intern one list of strings as a path in the list prefix tree: each nonempty list is its last item after the
    /// row of its earlier items, and the empty list is the row with neither.
    fn list(&mut self, value: Json) -> Result<u32, GraphArtifactError> {
        let Json::Array(items) = value else {
            return Err(malformed("expected graph string list"));
        };
        if items.is_empty() {
            return intern(&mut self.lists, String::new(), || {
                Ok(vec![Value::Absent, Value::Absent])
            });
        }
        let mut parent: Option<u32> = None;
        for item in items {
            let item = text(item)?;
            let key = format!(
                "{}:{item}",
                parent.map_or_else(String::new, |parent| parent.to_string())
            );
            let row = vec![
                Value::Some(Box::new(Value::Text(item))),
                optional(parent.map(|parent| unsigned(u64::from(parent)))),
            ];
            parent = Some(intern(&mut self.lists, key, || Ok(row))?);
        }
        parent.ok_or_else(|| malformed("expected graph string list"))
    }

    /// Intern one symbol origin: a package's library and module path, a module's or crate's path, or neither.
    fn origin(&mut self, value: Json) -> Result<u32, GraphArtifactError> {
        let key = value.to_string();
        let Json::Object(mut origin) = value else {
            return Err(malformed("expected graph symbol origin"));
        };
        let kind = text(take(&mut origin, "kind")?)?;
        let library = origin.remove("library").map(text).transpose()?;
        let path = match (&library, origin.remove("module_path"), origin.remove("path")) {
            (Some(_), Some(path), None) | (None, None, Some(path)) => Some(self.list(path)?),
            (None, None, None) => None,
            _ => return Err(malformed("invalid graph symbol origin")),
        };
        finished(&origin, "symbol origin")?;
        intern(&mut self.origins, key, || {
            Ok(vec![
                Value::Text(kind),
                optional(library.map(Value::Text)),
                optional(path.map(|path| unsigned(u64::from(path)))),
            ])
        })
    }

    /// Intern one canonical symbol identity and its origin.
    fn canonical(&mut self, value: Json) -> Result<u32, GraphArtifactError> {
        let key = value.to_string();
        if let Some(ordinal) = self.canonicals.ordinals.get(&key) {
            return Ok(*ordinal);
        }
        let Json::Object(mut identity) = value else {
            return Err(malformed("expected graph canonical identity"));
        };
        let origin = self.origin(take(&mut identity, "origin")?)?;
        let Json::Object(mut span) = take(&mut identity, "declaration_span")? else {
            return Err(malformed("expected graph identity span"));
        };
        let (start, end) = (count(&take(&mut span, "start")?)?, count(&take(&mut span, "end")?)?);
        finished(&span, "identity span")?;
        let scope = match take(&mut identity, "scope_discriminant")? {
            Json::Null => None,
            scope => Some(count(&scope)?),
        };
        let name = self.shared(text(take(&mut identity, "declaration_name")?)?)?;
        let row = vec![
            unsigned(end),
            Value::Text(text(take(&mut identity, "declaration_kind")?)?),
            unsigned(u64::from(name)),
            Value::Text(text(take(&mut identity, "namespace")?)?),
            unsigned(u64::from(origin)),
            optional(scope.map(unsigned)),
            unsigned(start),
        ];
        finished(&identity, "canonical identity")?;
        intern(&mut self.canonicals, key, || Ok(row))
    }

    /// Intern one stable declaration identity, interning a nested owner first so it is always an earlier row.
    fn stable(&mut self, value: Json, depth: usize) -> Result<u32, GraphArtifactError> {
        if depth > model::MAX_OWNER_DEPTH {
            return Err(malformed("graph stable owners nest too deeply"));
        }
        let key = value.to_string();
        if let Some(ordinal) = self.stables.ordinals.get(&key) {
            if depth + self.stable_height(*ordinal)? > model::MAX_OWNER_DEPTH {
                return Err(malformed("graph stable owners nest too deeply"));
            }
            return Ok(*ordinal);
        }
        let Json::Object(mut identity) = value else {
            return Err(malformed("expected graph stable identity"));
        };
        let origin = self.origin(take(&mut identity, "origin")?)?;
        let Json::Object(mut location) = take(&mut identity, "location")? else {
            return Err(malformed("expected graph stable location"));
        };
        let place = text(take(&mut location, "kind")?)?;
        let owner = location
            .remove("owner")
            .map(|owner| self.stable(owner, depth + 1))
            .transpose()?;
        let ordinal = location
            .remove("binding_ordinal")
            .map(|ordinal| count(&ordinal))
            .transpose()?;
        finished(&location, "stable location")?;
        if owner.is_some() != ordinal.is_some() {
            return Err(malformed("invalid graph stable location"));
        }
        let name = self.shared(text(take(&mut identity, "declaration_name")?)?)?;
        let signature = identity
            .remove("signature")
            .map(|signature| self.shared(text(signature)?))
            .transpose()?;
        let row = vec![
            Value::Text(text(take(&mut identity, "declaration_kind")?)?),
            Value::Text(place),
            unsigned(u64::from(name)),
            Value::Text(text(take(&mut identity, "namespace")?)?),
            optional(ordinal.map(unsigned)),
            unsigned(u64::from(origin)),
            optional(owner.map(|owner| unsigned(u64::from(owner)))),
            optional(signature.map(|signature| unsigned(u64::from(signature)))),
        ];
        finished(&identity, "stable identity")?;
        let height = owner
            .map(|owner| self.stable_height(owner).map(|height| height + 1))
            .transpose()?
            .unwrap_or(0);
        let ordinal = intern(&mut self.stables, key, || Ok(row))?;
        self.stable_heights.push(height);
        Ok(ordinal)
    }

    /// Return the number of owner links in an already interned stable identity.
    fn stable_height(&self, ordinal: u32) -> Result<usize, GraphArtifactError> {
        usize::try_from(ordinal)
            .ok()
            .and_then(|row| self.stable_heights.get(row))
            .copied()
            .ok_or_else(|| malformed("missing graph stable owner height"))
    }

    /// The groups to write, in envelope order: every nonempty record kind, then every nonempty table, each with the
    /// selector of the model it is written under; the caller assigns dictionary slots.
    pub(super) fn finish(mut self) -> Result<(Vec<ModelGroup>, Vec<Stored>), GraphArtifactError> {
        if self.kinds[0].rows != 1 {
            return Err(malformed("expected exactly one leading header"));
        }
        let mut groups = Vec::new();
        for (kind, columns) in KINDS.iter().zip(self.kinds) {
            if columns.rows > 0 {
                groups.push((*kind.selector, columns.columns));
            }
        }
        // A stable sort keeps shared IDs in the original export order.
        self.index.sort_by(|left, right| left.0.cmp(&right.0));
        let mut index = builders(Table::Index.model().2.iter());
        for (_, kind, row) in std::mem::take(&mut self.index) {
            for (column, value) in index.iter_mut().zip([u64::from(kind), u64::from(row)]) {
                column
                    .push(unsigned(value))
                    .ok_or_else(|| malformed("invalid graph index"))?;
            }
        }
        for table in TABLES {
            let columns = match table {
                Table::Digests => std::mem::take(&mut self.digests.columns),
                Table::Texts => std::mem::take(&mut self.texts.columns),
                Table::Lists => std::mem::take(&mut self.lists.columns),
                Table::Origins => std::mem::take(&mut self.origins.columns),
                Table::Canonicals => std::mem::take(&mut self.canonicals.columns),
                Table::Stables => std::mem::take(&mut self.stables.columns),
                Table::Order => vec![std::mem::replace(&mut self.order, ColumnBuilder::new("u8", false))],
                Table::Index => std::mem::take(&mut index),
            };
            if columns.first().is_some_and(|column| column.len() > 0) {
                groups.push((*table.model().0, columns));
            }
        }
        let (registries, models) = self.registries.finish();
        groups.extend(registries);
        if self.nested.is_empty() {
            self.nested = nested_descriptions()?;
        }
        self.nested.extend(models);
        Ok((groups, self.nested))
    }
}

/// Return an interned value's ordinal, building and appending its row the first time it is seen.
fn intern(
    table: &mut Interned,
    key: String,
    row: impl FnOnce() -> Result<Vec<Value>, GraphArtifactError>,
) -> Result<u32, GraphArtifactError> {
    if let Some(ordinal) = table.ordinals.get(&key) {
        return Ok(*ordinal);
    }
    let ordinal = append(table, row()?)?;
    table.ordinals.insert(key, ordinal);
    Ok(ordinal)
}

/// Append one row to an interned table and return its ordinal.
fn append(table: &mut Interned, row: Vec<Value>) -> Result<u32, GraphArtifactError> {
    if row.len() != table.columns.len() {
        return Err(malformed("graph table row does not match its model"));
    }
    for (column, value) in table.columns.iter_mut().zip(row) {
        column
            .push(value)
            .ok_or_else(|| malformed("a graph table value does not fit its column"))?;
    }
    let ordinal = table.rows;
    table.rows = table
        .rows
        .checked_add(1)
        .ok_or_else(|| malformed("graph table exceeds u32 rows"))?;
    Ok(ordinal)
}

/// Split text at its first run of 64 lowercase hex digits: the text before, the digest's 32 bytes, the text after.
/// Joining the three parts restores the text exactly.
pub(in crate::artifact) fn split_digest(text: &str) -> (&str, Option<Vec<u8>>, &str) {
    let bytes = text.as_bytes();
    let hex = |byte: &u8| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte);
    let mut run = 0;
    for (index, byte) in bytes.iter().enumerate() {
        run = if hex(byte) { run + 1 } else { 0 };
        if run == 64 {
            let start = index + 1 - 64;
            let digest = (0..32)
                .map(|offset| u8::from_str_radix(&text[start + offset * 2..start + offset * 2 + 2], 16))
                .collect::<Result<Vec<_>, _>>();
            if let Ok(digest) = digest {
                return (&text[..start], Some(digest), &text[index + 1..]);
            }
            break;
        }
    }
    (text, None, "")
}

/// Remove one required member of a nested wire object.
fn take(object: &mut Map<String, Json>, name: &str) -> Result<Json, GraphArtifactError> {
    object
        .remove(name)
        .ok_or_else(|| malformed(&format!("graph value misses {name}")))
}

/// Refuse a nested wire object with a member its model does not store.
fn finished(object: &Map<String, Json>, what: &str) -> Result<(), GraphArtifactError> {
    match object.keys().next() {
        Some(name) => Err(malformed(&format!("graph {what} has an undeclared field {name}"))),
        None => Ok(()),
    }
}

/// Take a wire string.
fn text(value: Json) -> Result<String, GraphArtifactError> {
    match value {
        Json::String(text) => Ok(text),
        _ => Err(malformed("expected graph text")),
    }
}

/// Take a wire unsigned integer.
fn count(value: &Json) -> Result<u64, GraphArtifactError> {
    value.as_u64().ok_or_else(|| malformed("expected graph count"))
}

/// Put an unsigned integer in the Crumb integer carrier.
fn unsigned(value: u64) -> Value {
    Value::Integer(false, u128::from(value))
}

/// An optional column's value.
fn optional(value: Option<Value>) -> Value {
    value.map_or(Value::Absent, |value| Value::Some(Box::new(value)))
}

/// A row ordinal in a `u32` column.
fn ordinal_of(position: usize) -> Result<u32, GraphArtifactError> {
    u32::try_from(position).map_err(|_| malformed("graph table exceeds u32 rows"))
}

/// A kind ordinal in a `u8` column.
fn small(position: usize) -> Result<u8, GraphArtifactError> {
    u8::try_from(position).map_err(|_| malformed("too many graph record kinds"))
}

/// Identify a record the graph model cannot store.
fn malformed(reason: &str) -> GraphArtifactError {
    GraphArtifactError::Malformed(reason.into())
}

/// The supplied description of every graph model, record kinds first, then tables.
pub(super) fn descriptions() -> Vec<([u8; 7], Meta)> {
    let mut descriptions: Vec<([u8; 7], Meta)> = KINDS
        .iter()
        .map(|kind| {
            let columns: Vec<_> = model::kind_columns(kind)
                .into_iter()
                .map(|(_, _, column)| column)
                .collect();
            (*kind.selector, model::description(kind.selector, kind.model, &columns))
        })
        .collect();
    for table in TABLES {
        let (selector, path, columns) = table.model();
        descriptions.push((*selector, model::description(selector, path, &columns)));
    }
    descriptions
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::blocks::{self, CellType};
    use super::super::column_access::ColumnBuilder;
    use super::super::hash::Value;
    use super::{GraphArtifactError, GraphWriter};
    use crate::artifact::crumb::{GraphColumns, write_columns};

    /// Values for one column of `rows` rows: every third absent when `optional`, repeating and distinct otherwise.
    fn values(storage: &str, rows: usize, optional: bool) -> Vec<Value> {
        (0..rows)
            .map(|row| {
                let value = match storage {
                    "string" => Value::Text(format!("key{}", (row * 7) % 41)),
                    "binary" => Value::Binary(vec![u8::try_from(row % 5).unwrap_or(0); 3].into()),
                    "boolean" => Value::Boolean(row % 9 < 4),
                    _ => Value::Integer(false, u128::try_from(1000 + (row * 37) % 300).unwrap_or(0)),
                };
                match (optional, row % 3 == 0 || (300..560).contains(&row)) {
                    (false, _) => value,
                    (true, true) => Value::Absent,
                    (true, false) => Value::Some(Box::new(value)),
                }
            })
            .collect()
    }

    /// The compact builders write exactly the bytes the shared column writer writes for the same values and the same
    /// pinned encodings, including blocks that store nothing.
    #[test]
    fn compact_columns_write_the_shared_column_writers_bytes() -> Result<(), String> {
        for storage in ["string", "binary", "boolean", "u32"] {
            for optional in [false, true] {
                let spelling = if optional {
                    format!("option<{storage}>")
                } else {
                    storage.to_owned()
                };
                let inner = match storage {
                    "string" => CellType::Text,
                    "binary" => CellType::Binary,
                    "boolean" => CellType::Boolean,
                    _ => CellType::Integer(false, 4),
                };
                let cell = if optional {
                    CellType::Option(Box::new(inner))
                } else {
                    inner
                };
                let absent = if optional { 'n' } else { 'r' };
                let rows = values(storage, 700, optional);
                let encoding = match storage {
                    "string" | "binary" => 4,
                    "boolean" => 3,
                    _ => 1,
                };
                let encodings: Vec<u8> = rows
                    .chunks(256)
                    .map(|block| {
                        if block.iter().any(|value| !matches!(value, Value::Absent)) {
                            encoding
                        } else {
                            0
                        }
                    })
                    .collect();
                let expected = blocks::write_column(&cell, absent, rows.clone(), &encodings, &[])
                    .ok_or("shared writer refused")?;
                let mut builder = ColumnBuilder::new(storage, optional);
                for value in rows {
                    builder.push(value).ok_or("builder refused")?;
                }
                let stored = blocks::stored_type(&cell, absent).ok_or("no stored type")?;
                assert_eq!(builder.write(&stored, absent), Some(expected), "{spelling}");
            }
        }
        Ok(())
    }

    /// Keep a valid record roster while varying the index that certifies a point result.
    #[test]
    fn point_lookup_requires_a_complete_ordered_index() -> Result<(), GraphArtifactError> {
        for edit in ["missing", "omitted", "repeated", "unordered", "reversed ties", "valid"] {
            let mut writer = GraphWriter::new()?;
            writer.push(
                json!({
                    "record": "header", "schema_version": crate::CODEGRAPH_SCHEMA_VERSION,
                    "compiler_version": "test", "mode": "strict", "root_path": "src/main.incn",
                    "languages": ["incan"], "package": null, "degraded": false
                }),
                None,
            )?;
            for (id, path) in [("a", "src/a.incn"), ("b", "src/b.incn"), ("b", "src/c.incn")] {
                writer.push(
                    json!({
                        "record": "file", "id": id, "language": "incan", "provenance": "checked",
                        "degraded": false, "path": path, "size_bytes": 1
                    }),
                    None,
                )?;
            }
            match edit {
                "missing" => writer.index.clear(),
                "omitted" => writer.index.truncate(2),
                "repeated" => writer.index[2] = writer.index[1].clone(),
                "unordered" => {
                    let row = writer.index[0].2;
                    writer.index[0].2 = writer.index[1].2;
                    writer.index[1].2 = row;
                }
                "reversed ties" => writer.index.swap(1, 2),
                _ => {}
            }
            let bytes = write_columns(writer)?;
            let graph = GraphColumns::open(&bytes)?;
            if edit == "valid" {
                assert!(graph.find(&bytes, "missing")?.is_empty());
                let found = graph.find(&bytes, "b")?;
                assert_eq!(found.len(), 2);
                assert_eq!(found[0]["path"], "src/b.incn");
                assert_eq!(found[1]["path"], "src/c.incn");
            } else {
                assert!(graph.find(&bytes, "a").is_err(), "{edit}: accepted a corrupt index");
                assert!(graph.find(&bytes, "missing").is_err(), "{edit}: certified absence");
            }
        }
        Ok(())
    }
}
