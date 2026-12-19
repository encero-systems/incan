//! Independent layout-9 Crumb records, using the portable graph's kind and field identities.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value as Json};

use super::super::GraphArtifactError;
use super::column_access::{ColumnBuilder, ColumnView, write_envelope};
use super::hash::{Node, Value, closed_selector};
use super::model::{Column, Field, Form, KINDS, Kind, Presence, description};
use super::nested::{self, Nested};
use super::rows::{self, Stored};
use super::{Budget, MAX_PAYLOAD_BYTES, Meta, PAYLOAD_BUDGET_BYTES, blocks, registry};

/// Schemas shared between independent records in one export or projection.
pub(in crate::artifact) struct StoreRecords {
    nested: Vec<Stored>,
    fixed: BTreeMap<usize, Model>,
    registries: BTreeMap<Vec<u8>, Model>,
}

/// Reference schemas for a projection request, without the writer's dictionary builders.
pub(in crate::artifact) struct StoreProjection {
    supplied: Vec<Meta>,
}

/// One root record and only the closed descriptions its own fields can reach.
struct Model {
    slot: usize,
    dictionary: Vec<Stored>,
    fields: Vec<StoredCell>,
}

/// One logical graph field with the admitted standalone column type used by every row of its model.
struct StoredCell {
    field: &'static Field,
    spelling: String,
    cell: blocks::CellType,
    optional: bool,
}

impl StoreRecords {
    /// Admit compiler-owned descriptions once and prepare the reference schemas for projection.
    pub(in crate::artifact) fn new() -> Result<Self, GraphArtifactError> {
        let nested = nested::descriptions()
            .chain(std::iter::once(nested::store_owner_description()))
            .map(|(_, metadata)| admit(metadata, false))
            .collect::<Result<Vec<_>, _>>()?;
        let mut fixed = BTreeMap::new();
        for (position, kind) in KINDS.iter().enumerate() {
            if kind.tag != "registry" {
                let model = Model::new(kind, None, &nested, &[])?;
                fixed.insert(position, model);
            }
        }
        Ok(Self {
            nested,
            fixed,
            registries: BTreeMap::new(),
        })
    }

    /// Encode a position-independent payload. Its registry fields, if present, already have their checked types.
    pub(in crate::artifact) fn encode(
        &mut self,
        kind: usize,
        wire: Json,
        registry_row: Option<(&Stored, [Value; 2])>,
        portable_dictionary: &[Stored],
    ) -> Result<Vec<u8>, GraphArtifactError> {
        if let Some((source, values)) = registry_row {
            let model = match self.registries.entry(source.key.clone()) {
                std::collections::btree_map::Entry::Occupied(previous) => previous.into_mut(),
                std::collections::btree_map::Entry::Vacant(slot) => {
                    let [descriptor, key] = source.fields.as_slice() else {
                        return Err(malformed("invalid registry row schema"));
                    };
                    slot.insert(Model::new(
                        &KINDS[kind],
                        Some((storage(descriptor)?, storage(key)?)),
                        &self.nested,
                        portable_dictionary,
                    )?)
                }
            };
            return model.encode(wire, Some(values));
        }
        self.fixed
            .get(&kind)
            .ok_or_else(|| malformed("missing store row model"))?
            .encode(wire, None)
    }
}

impl StoreProjection {
    /// Describe the reference models once for the stream. Registry rows carry their closed source types.
    pub(in crate::artifact) fn new() -> Result<Self, GraphArtifactError> {
        let mut supplied: Vec<_> = nested::descriptions()
            .chain(std::iter::once(nested::store_owner_description()))
            .map(|(_, metadata)| metadata)
            .collect();
        for kind in KINDS.iter().filter(|kind| kind.tag != "registry") {
            supplied.push(schema(kind, None)?);
        }
        Ok(Self { supplied })
    }

    /// Open a row's directories and read only the fields selected by wire name, plus the complete header.
    pub(in crate::artifact) fn project(
        &self,
        data: &[u8],
        fields: &BTreeMap<String, Vec<String>>,
    ) -> Result<Json, GraphArtifactError> {
        let mut budget = budget();
        let view = ColumnView::open(data, &self.supplied, &mut budget).map_err(malformed)?;
        let [group] = view.groups() else {
            return Err(malformed("expected one store row group"));
        };
        let root = &view.dictionary()[group.slot()];
        let kind = KINDS
            .iter()
            .find(|kind| selector(kind).as_slice() == root.key)
            .ok_or_else(|| malformed("unknown store row model"))?;
        if group.rows() != 1 || root.inline != (kind.tag == "registry") {
            return Err(malformed("invalid store row group"));
        }
        if root.inline {
            validate_registry(kind, root, view.dictionary())?;
        }
        let kept = (kind.tag != "header").then(|| fields.get(kind.tag)).flatten();
        let mut object = Map::new();
        object.insert("record".to_owned(), Json::String(kind.tag.to_owned()));
        for field in kind.fields() {
            if kept.is_some_and(|kept| !kept.iter().any(|name| name == field.name)) {
                continue;
            }
            let column = root
                .fields
                .binary_search_by(|stored| stored.identity.as_slice().cmp(&identity(field)))
                .map_err(|_| malformed("store row is missing a declared field"))?;
            let [value] = <[Value; 1]>::try_from(view.column(data, 0, column, &mut budget).map_err(malformed)?)
                .map_err(|_| malformed("expected one cell in a store row field"))?;
            if let Some(value) = restore(field, value, &root.fields[column].storage, view.dictionary())? {
                object.insert(field.name.to_owned(), value);
            }
        }
        if kind.tag == "header"
            && object.get("schema_version").and_then(Json::as_u64) != Some(u64::from(crate::CODEGRAPH_SCHEMA_VERSION))
        {
            return Err(malformed("unsupported graph wire schema"));
        }
        Ok(Json::Object(object))
    }
}

impl Model {
    /// Derive the standalone fields from the existing portable model, resolving its reachable closed types.
    fn new(
        kind: &Kind,
        registry_types: Option<(&str, &str)>,
        nested: &[Stored],
        portable: &[Stored],
    ) -> Result<Self, GraphArtifactError> {
        let root = admit(schema(kind, registry_types)?, registry_types.is_some())?;
        let mut dictionary = vec![];
        let mut seen = BTreeSet::new();
        collect(&root, nested, portable, &mut seen, &mut dictionary)?;
        dictionary.sort_by(|left, right| left.key.cmp(&right.key));
        let slot = dictionary
            .binary_search_by(|entry| entry.key.cmp(&root.key))
            .map_err(|_| malformed("missing store record description"))?;
        let mut fields: Vec<_> = kind.fields().collect();
        fields.sort_by_key(|field| identity(field));
        let fields = fields
            .into_iter()
            .zip(&dictionary[slot].fields)
            .map(|(field, stored)| {
                Ok(StoredCell {
                    field,
                    spelling: storage(stored)?.to_owned(),
                    cell: blocks::from_node(&stored.storage)
                        .ok_or_else(|| malformed("unsupported store field type"))?,
                    optional: stored.absent != 'r',
                })
            })
            .collect::<Result<_, GraphArtifactError>>()?;
        Ok(Self {
            slot,
            dictionary,
            fields,
        })
    }

    /// Write one typed cell per field, without a field-name table or position in the payload.
    fn encode(&self, wire: Json, registry_values: Option<[Value; 2]>) -> Result<Vec<u8>, GraphArtifactError> {
        let Json::Object(mut object) = wire else {
            return Err(malformed("expected a portable store record"));
        };
        object.remove("record");
        let mut typed = registry_values.map(|[descriptor, key]| [Some(descriptor), Some(key)]);
        let mut columns = Vec::with_capacity(self.fields.len());
        for stored in &self.fields {
            let field = stored.field;
            let value = if field.form == Form::RegistryValue {
                let position = usize::from(field.name == "key");
                typed
                    .as_mut()
                    .and_then(|values| values[position].take())
                    .ok_or_else(|| malformed("missing source-typed registry field"))?
            } else {
                lower(field, object.remove(field.name))?
            };
            let mut column = if stored.optional {
                ColumnBuilder::new(&stored.spelling, true)
            } else {
                ColumnBuilder::indexed()
            };
            column
                .push_typed(value, &stored.cell, &self.dictionary)
                .ok_or_else(|| malformed("store value does not fit its field"))?;
            columns.push(column);
        }
        if !object.is_empty() {
            return Err(malformed("store row carries an undeclared field"));
        }
        write_envelope(&self.dictionary, vec![(self.slot, columns)])
            .filter(|data| data.len() <= MAX_PAYLOAD_BYTES)
            .ok_or_else(|| malformed("cannot encode bounded store record"))
    }
}

/// Keep logical field identities stable across the two layout-9 representations.
fn identity(field: &Field) -> [u8; 6] {
    let mut id = *b"______";
    id[..4].copy_from_slice(field.prefix);
    id
}

/// Distinguish standalone records from models whose cells contain export-local ordinals.
fn selector(kind: &Kind) -> [u8; 7] {
    let mut result = *kind.selector;
    result[..2].copy_from_slice(b"sg");
    result
}

/// Reuse the logical model while giving each standalone field a self-contained cell type.
fn schema(kind: &Kind, registry_types: Option<(&str, &str)>) -> Result<Meta, GraphArtifactError> {
    let mut columns = Vec::new();
    for field in kind.fields() {
        let storage = match field.form {
            Form::Count => "u64".to_owned(),
            Form::Flag => "boolean".to_owned(),
            Form::Text | Form::Shared | Form::Id => "string".to_owned(),
            Form::Strings => "list<string>".to_owned(),
            Form::RegistryValue => {
                let (descriptor, key) =
                    registry_types.ok_or_else(|| malformed("missing source-typed registry schema"))?;
                if field.name == "key" {
                    key.to_owned()
                } else {
                    descriptor.to_owned()
                }
            }
            form => nested_form(form)?.storage(),
        };
        columns.push(Column {
            identity: identity(field),
            name: field.name.to_owned(),
            storage,
            optional: field.presence != Presence::Required,
        });
    }
    Ok(description(
        &selector(kind),
        &format!("incan.codegraph.store/{}/9", kind.tag),
        &columns,
    ))
}

/// Check that only the two source-owned fields may vary in a registry row's inline root model.
fn validate_registry(kind: &Kind, root: &Stored, dictionary: &[Stored]) -> Result<(), GraphArtifactError> {
    let source_type = |name| -> Result<&str, GraphArtifactError> {
        let field = kind
            .fields()
            .find(|field| field.name == name)
            .ok_or_else(|| malformed("missing registry field"))?;
        let stored = root
            .fields
            .iter()
            .find(|stored| stored.identity == identity(field))
            .ok_or_else(|| malformed("missing source-typed store field"))?;
        storage(stored)
    };
    let expected = admit(
        schema(kind, Some((source_type("descriptor")?, source_type("key")?)))?,
        true,
    )?;
    if root.digest != expected.digest
        || dictionary
            .iter()
            .any(|entry| entry.inline && entry.key != root.key && !registry::is_model(entry))
    {
        return Err(malformed("invalid registry store record description"));
    }
    Ok(())
}

/// Follow each reachable nominal selector once. Unrelated registry models never enter a stored row's identity.
fn collect(
    model: &Stored,
    nested: &[Stored],
    portable: &[Stored],
    seen: &mut BTreeSet<Vec<u8>>,
    output: &mut Vec<Stored>,
) -> Result<(), GraphArtifactError> {
    if !seen.insert(model.key.clone()) {
        return Ok(());
    }
    output.push(model.clone());
    let fields = model
        .fields
        .iter()
        .chain(model.variants.iter().flat_map(|variant| &variant.fields));
    let mut nodes: Vec<_> = fields.map(|field| &field.storage).collect();
    while let Some(node) = nodes.pop() {
        match node {
            Node::Container(_, children) => nodes.extend(children),
            Node::Nominal(..) => {
                let key = closed_selector(node).ok_or_else(|| malformed("invalid store field selector"))?;
                let member = nested
                    .iter()
                    .chain(portable.iter().filter(|entry| registry::is_model(entry)))
                    .find(|entry| entry.key == key)
                    .ok_or_else(|| malformed("missing store field selector"))?;
                collect(member, nested, portable, seen, output)?;
            }
            _ => {}
        }
    }
    Ok(())
}

/// Reuse the compiler's nested schemas for values that portable columns intern or split.
fn nested_form(form: Form) -> Result<Nested, GraphArtifactError> {
    match form {
        Form::Canonical => Ok(Nested::Canonical),
        Form::Stable => Ok(Nested::Stable),
        Form::Span => Ok(Nested::Span),
        Form::Nested(nested) => Ok(nested),
        _ => Err(malformed("expected a nested store field")),
    }
}

/// Lower an ordinary portable field through its declared kind and absence policy.
fn lower(field: &Field, value: Option<Json>) -> Result<Value, GraphArtifactError> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return if field.presence == Presence::Required {
            Err(malformed("missing required store field"))
        } else {
            Ok(Value::Absent)
        };
    };
    let cell = match field.form {
        Form::Id | Form::Text | Form::Shared => {
            let Json::String(text) = value else {
                return Err(malformed("expected store text"));
            };
            Value::Text(text)
        }
        Form::Flag => Value::Boolean(value.as_bool().ok_or_else(|| malformed("expected store flag"))?),
        Form::Count => Value::Integer(
            false,
            u128::from(value.as_u64().ok_or_else(|| malformed("expected store count"))?),
        ),
        Form::Strings => {
            let Json::Array(items) = value else {
                return Err(malformed("expected store text list"));
            };
            Value::List(
                items
                    .into_iter()
                    .map(|item| match item {
                        Json::String(text) => Ok(Value::Text(text)),
                        _ => Err(malformed("expected store text list item")),
                    })
                    .collect::<Result<_, _>>()?,
            )
        }
        form => nested_form(form)?.encode(value)?,
    };
    Ok(if field.presence == Presence::Required {
        cell
    } else {
        Value::Some(Box::new(cell))
    })
}

/// Restore a selected cell to its wire value, preserving omitted fields separately from null fields.
fn restore(
    field: &Field,
    value: Value,
    node: &Node,
    dictionary: &[Stored],
) -> Result<Option<Json>, GraphArtifactError> {
    if field.form == Form::RegistryValue {
        return registry::decode(value, node, dictionary).map(Some);
    }
    let value = match (field.presence, value) {
        (Presence::Required, value) => value,
        (_, Value::Some(value)) => *value,
        (Presence::Null, Value::Absent) => return Ok(Some(Json::Null)),
        (Presence::Skip, Value::Absent) => return Ok(None),
        _ => return Err(malformed("invalid store field presence")),
    };
    Ok(Some(match (field.form, value) {
        (Form::Id | Form::Text | Form::Shared, Value::Text(text)) => Json::String(text),
        (Form::Flag, Value::Boolean(flag)) => Json::Bool(flag),
        (Form::Count, Value::Integer(false, count)) => {
            Json::from(u64::try_from(count).map_err(|_| malformed("invalid store count"))?)
        }
        (Form::Strings, Value::List(cells)) => Json::Array(
            cells
                .into_iter()
                .map(|cell| match cell {
                    Value::Text(text) => Ok(Json::String(text)),
                    _ => Err(malformed("expected store text list item")),
                })
                .collect::<Result<_, _>>()?,
        ),
        (form, cell) => nested_form(form)?.decode(cell)?,
    }))
}

/// Read the declared type spelling without reformatting nested or source-owned selectors.
fn storage(field: &rows::StoredField) -> Result<&str, GraphArtifactError> {
    match rows::get(&field.metadata, "type") {
        Some(Meta::Text(storage)) => Ok(storage),
        _ => Err(malformed("missing store field type")),
    }
}

/// Admit a compiler-owned description under the common graph budget.
fn admit(metadata: Meta, inline: bool) -> Result<Stored, GraphArtifactError> {
    rows::admit(metadata, inline, &[], &mut budget()).map_err(malformed)
}

/// Bound one independently selected record's work.
fn budget() -> Budget {
    Budget::new(PAYLOAD_BUDGET_BYTES, 1_048_576, 128)
}

/// Name a malformed independent row at the graph boundary.
fn malformed(reason: &str) -> GraphArtifactError {
    GraphArtifactError::Malformed(format!("invalid codegraph store record: {reason}"))
}
