//! Read graph records back from their column groups: a whole selection in export order, one record by its kind and
//! row, or the records with one identity.
//!
//! Opening checks the envelope's directories and that every description is one of the graph's own models, by
//! selector and digest. A selection scan admits each column it touches completely and decodes each interned row once.
//! A point read decodes only the blocks holding that record's cells and the interned rows they name. Neither path
//! decodes unrelated fields. The first point query also checks the identity index against the record and order
//! columns. Later queries reuse that proof for the opened bytes.

use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

use serde_json::{Map, Value as Json};

use super::super::GraphArtifactError;
use super::column_access::{ColumnView, PointRead};
use super::hash::Value;
use super::model::{self, Form, KINDS, Presence, TABLES, Table};
use super::{Budget, PAYLOAD_BUDGET_BYTES, nested, registry, rows::Stored, writer};

/// An opened graph envelope and the group holding each record kind and table.
pub(in crate::artifact) struct GraphColumns {
    view: ColumnView,
    kinds: Vec<Option<usize>>,
    tables: Vec<Option<usize>>,
    parts: Vec<Vec<Vec<usize>>>,
    registry_groups: HashMap<u32, usize>,
    identity_index: OnceLock<Result<(), String>>,
}

/// One read: point reads decode single cells; a scan admits whole columns once and keeps them.
struct Cells<'a> {
    graph: &'a GraphColumns,
    data: &'a [u8],
    scan: bool,
    columns: HashMap<(usize, usize), Vec<Value>>,
    point: PointRead,
    interned: HashMap<(Table, u64), Json>,
    stable_heights: HashMap<u64, usize>,
}

impl GraphColumns {
    /// Open the envelope that occupies all of `data` and locate every model's group.
    pub(in crate::artifact) fn open(data: &[u8]) -> Result<Self, GraphArtifactError> {
        let descriptions = writer::descriptions();
        let supplied: Vec<_> = descriptions
            .iter()
            .map(|(_, meta)| meta.clone())
            .chain(nested::descriptions().map(|(_, meta)| meta))
            .collect();
        let mut budget = open_budget(data);
        let view = ColumnView::open(data, &supplied, &mut budget).map_err(|reason| refused("open", reason))?;
        let mut kinds = vec![None; KINDS.len()];
        let mut registry_groups = HashMap::new();
        if view
            .dictionary()
            .iter()
            .any(|entry| entry.inline && registry::group_identity(entry).is_none() && !registry::is_model(entry))
        {
            return Err(malformed("unrecognized inline graph description"));
        }
        let mut tables = vec![None; TABLES.len()];
        for (position, group) in view.groups().iter().enumerate() {
            let entry = &view.dictionary()[group.slot()];
            if let Some((ordinal, _)) = registry::group_identity(entry) {
                if registry_groups.insert(ordinal, position).is_some() {
                    return Err(malformed("repeated graph registry group"));
                }
                continue;
            }
            if entry.inline {
                return Err(malformed("invalid inline graph model group"));
            }
            let selector = descriptions
                .iter()
                .position(|(selector, _)| selector[..] == entry.key[..])
                .ok_or_else(|| malformed("unknown graph model"))?;
            let slot = if selector < KINDS.len() {
                &mut kinds[selector]
            } else {
                &mut tables[selector - KINDS.len()]
            };
            if slot.replace(position).is_some() {
                return Err(malformed("repeated graph model group"));
            }
        }
        let parts = KINDS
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
                parts
            })
            .collect();
        let graph = Self {
            view,
            kinds,
            tables,
            parts,
            registry_groups,
            identity_index: OnceLock::new(),
        };
        if graph.rows(0) != 1 {
            return Err(malformed("expected exactly one leading header"));
        }
        let header = graph.record(data, 0, 0)?;
        if header.get("schema_version").and_then(Json::as_u64) != Some(u64::from(crate::CODEGRAPH_SCHEMA_VERSION)) {
            return Err(malformed("unsupported graph wire schema"));
        }
        Ok(graph)
    }

    /// The number of records of one kind.
    pub(super) fn rows(&self, kind: usize) -> usize {
        self.kinds[kind].map_or(0, |group| self.view.groups()[group].rows())
    }

    /// Read one record by its kind ordinal and row, decoding only its own cells and the interned rows they name.
    pub(in crate::artifact) fn record(&self, data: &[u8], kind: usize, row: usize) -> Result<Json, GraphArtifactError> {
        Cells::new(self, data, false).record(kind, row, None)
    }

    /// Certify the address permutation and its sort order using only order, index and identity columns.
    fn verify_identity_index(&self, data: &[u8]) -> Result<(), GraphArtifactError> {
        let expected = (1..KINDS.len())
            .try_fold(0usize, |total, kind| total.checked_add(self.rows(kind)))
            .ok_or_else(|| malformed("graph record count overflow"))?;
        let Some(index) = self.tables[table_position(Table::Index)] else {
            return if expected == 0 {
                Ok(())
            } else {
                Err(malformed("missing graph identity index"))
            };
        };
        if self.view.groups()[index].rows() != expected {
            return Err(malformed("graph identity index does not cover its records"));
        }

        // ---- Original export positions, moved out as each index address is verified ----
        let mut cells = Cells::new(self, data, true);
        let mut positions: Vec<_> = (0..KINDS.len())
            .map(|kind| Vec::with_capacity(self.rows(kind)))
            .collect();
        let order_group = self.tables[table_position(Table::Order)].ok_or_else(|| malformed("missing graph order"))?;
        self.visit_order(cells.column(order_group, 0)?, |position, kind, _| {
            positions[kind].push(position);
            Ok(())
        })?;

        // ---- Every record address occurs once, with ties in export order ----
        let mut previous = None;
        for position in 0..expected {
            let (kind, row) = cells.indexed(index, position)?;
            let export = std::mem::replace(&mut positions[kind][row], usize::MAX);
            if export == usize::MAX {
                return Err(malformed("graph identity index repeats a record"));
            }
            let entry = (cells.record_id(kind, row)?, export);
            if entry.0.is_empty() || previous.as_ref().is_some_and(|before| before >= &entry) {
                return Err(malformed("graph identity index is out of order"));
            }
            previous = Some(entry);
        }
        Ok(())
    }

    /// Every record whose identity is `id`, in export order, found by binary search of the identity index.
    pub(in crate::artifact) fn find(&self, data: &[u8], id: &str) -> Result<Vec<Json>, GraphArtifactError> {
        self.identity_index
            .get_or_init(|| {
                self.verify_identity_index(data).map_err(|error| match error {
                    GraphArtifactError::Malformed(reason) => reason,
                    other => other.to_string(),
                })
            })
            .as_ref()
            .map_err(|reason| malformed(reason))?;
        let Some(index) = self.tables[table_position(Table::Index)] else {
            return Ok(Vec::new());
        };
        let total = self.view.groups()[index].rows();
        let mut cells = Cells::new(self, data, false);
        let (mut low, mut high) = (0, total);
        while low < high {
            let middle = low + (high - low) / 2;
            if cells.indexed_id(index, middle)?.as_str() < id {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        let mut found = Vec::new();
        while low < total && cells.indexed_id(index, low)? == id {
            let (kind, row) = cells.indexed(index, low)?;
            found.push(cells.record(kind, row, None)?);
            low += 1;
        }
        Ok(found)
    }

    /// Visit selected records in export order. Admit each selected column once and release each completed record
    /// after the consumer returns. The header is always complete.
    pub(in crate::artifact) fn visit(
        &self,
        data: &[u8],
        selected: &dyn Fn(&str) -> bool,
        fields: &BTreeMap<String, Vec<String>>,
        emit: &mut impl FnMut(Json) -> Result<(), GraphArtifactError>,
    ) -> Result<(), GraphArtifactError> {
        let mut cells = Cells::new(self, data, true);
        let order_group = self.tables[table_position(Table::Order)].ok_or_else(|| malformed("missing graph order"))?;
        let order = cells.column(order_group, 0)?;
        let projection: Vec<_> = KINDS
            .iter()
            .enumerate()
            .map(|(ordinal, kind)| {
                if ordinal == 0 {
                    Some(None)
                } else if selected(kind.tag) {
                    Some(fields.get(kind.tag))
                } else {
                    None
                }
            })
            .collect();
        self.visit_order(order, |_, kind, row| {
            if let Some(kept) = projection[kind] {
                emit(cells.record(kind, row, kept)?)?;
            }
            Ok(())
        })
    }

    /// Visit each portable record once, keeping the registry cells in their source-owned physical types.
    pub(in crate::artifact) fn visit_store(
        &self,
        data: &[u8],
        mut emit: impl FnMut(usize, usize, Json, Option<(&Stored, [Value; 2])>) -> Result<(), GraphArtifactError>,
    ) -> Result<(), GraphArtifactError> {
        let mut cells = Cells::new(self, data, true);
        let order_group = self.tables[table_position(Table::Order)].ok_or_else(|| malformed("missing graph order"))?;
        let order = cells.column(order_group, 0)?;
        let registry_fields: Vec<_> = KINDS
            .iter()
            .find(|kind| kind.tag == "registry")
            .ok_or_else(|| malformed("missing graph registry model"))?
            .fields()
            .filter(|field| field.form != Form::RegistryValue)
            .map(|field| field.name.to_owned())
            .collect();
        self.visit_order(order, |position, kind, row| {
            if KINDS[kind].tag != "registry" {
                return emit(position, kind, cells.record(kind, row, None)?, None);
            }
            let record = cells.record(kind, row, Some(&registry_fields))?;
            let group = self.kinds[kind].ok_or_else(|| malformed("missing graph registry records"))?;
            let mut indices = KINDS[kind]
                .fields()
                .enumerate()
                .filter(|(_, field)| field.form == Form::RegistryValue);
            let mut registry_ordinal = || -> Result<u64, GraphArtifactError> {
                let (field, _) = indices.next().ok_or_else(|| malformed("missing graph registry cell"))?;
                number(&cells.get(group, self.parts[kind][field][0], row)?)
            };
            let ordinal = registry_ordinal()?;
            if ordinal != registry_ordinal()? {
                return Err(malformed("graph registry cells disagree on their source row"));
            }
            let identity = record
                .get("registry_identity")
                .and_then(Json::as_str)
                .ok_or_else(|| malformed("missing graph registry identity"))?;
            let (group, row) = self.registry_location(identity, ordinal)?;
            let schema = &self.view.dictionary()[self.view.groups()[group].slot()];
            emit(
                position,
                kind,
                record,
                Some((schema, [cells.get(group, 0, row)?, cells.get(group, 1, row)?])),
            )
        })
    }

    /// The closed registry descriptions from which independent store rows select their own reachable models.
    pub(in crate::artifact) fn store_dictionary(&self) -> &[Stored] {
        self.view.dictionary()
    }

    /// Resolve a checked registry ordinal against the source identity bound by its description.
    fn registry_location(&self, identity: &str, ordinal: u64) -> Result<(usize, usize), GraphArtifactError> {
        let owner = u32::try_from(ordinal >> 32).map_err(|_| malformed("invalid graph registry group"))?;
        let group = *self
            .registry_groups
            .get(&owner)
            .ok_or_else(|| malformed("missing graph registry owner"))?;
        let slot = self.view.groups()[group].slot();
        if registry::group_identity(&self.view.dictionary()[slot]).is_none_or(|(_, bound)| bound != identity) {
            return Err(malformed("graph registry row names a different owner"));
        }
        let row =
            usize::try_from(ordinal & u64::from(u32::MAX)).map_err(|_| malformed("invalid graph registry row"))?;
        Ok((group, row))
    }

    /// Check that the order lists the exact record roster and visit each address with its export position.
    fn visit_order(
        &self,
        order: Vec<Value>,
        mut visit: impl FnMut(usize, usize, usize) -> Result<(), GraphArtifactError>,
    ) -> Result<(), GraphArtifactError> {
        let mut seen = vec![0usize; KINDS.len()];
        for (position, kind) in order.into_iter().enumerate() {
            let kind = usize::try_from(number(&kind)?).map_err(|_| malformed("invalid graph order"))?;
            if kind >= KINDS.len() || (position == 0) != (kind == 0) || seen[kind] >= self.rows(kind) {
                return Err(malformed("graph order does not match its record groups"));
            }
            visit(position, kind, seen[kind])?;
            seen[kind] += 1;
        }
        if (0..KINDS.len()).any(|kind| seen[kind] != self.rows(kind)) {
            return Err(malformed("graph order does not match its record groups"));
        }
        Ok(())
    }
}

impl<'a> Cells<'a> {
    /// A read over one opened graph.
    fn new(graph: &'a GraphColumns, data: &'a [u8], scan: bool) -> Self {
        Self {
            graph,
            data,
            scan,
            columns: HashMap::new(),
            point: PointRead::default(),
            interned: HashMap::new(),
            stable_heights: HashMap::new(),
        }
    }

    /// One stored value: a cell of an admitted column in a scan, or a single point read.
    fn get(&mut self, group: usize, column: usize, row: usize) -> Result<Value, GraphArtifactError> {
        if !self.scan {
            let mut budget = Budget::new(PAYLOAD_BUDGET_BYTES, 1_048_576, 128);
            return self
                .point
                .cell(&self.graph.view, self.data, group, column, row, &mut budget)
                .map_err(|reason| refused("cell", reason));
        }
        if !self.columns.contains_key(&(group, column)) {
            let values = self.column(group, column)?;
            self.columns.insert((group, column), values);
        }
        self.columns
            .get(&(group, column))
            .and_then(|values| values.get(row))
            .cloned()
            .ok_or_else(|| malformed("graph row outside its column"))
    }

    /// Admit one complete column.
    fn column(&self, group: usize, column: usize) -> Result<Vec<Value>, GraphArtifactError> {
        let mut budget = open_budget(self.data);
        self.graph
            .view
            .column(self.data, group, column, &mut budget)
            .map_err(|reason| refused("column", reason))
    }

    /// Rebuild one record's wire object, keeping only `kept` fields when given.
    fn record(&mut self, kind: usize, row: usize, kept: Option<&Vec<String>>) -> Result<Json, GraphArtifactError> {
        let definition = &KINDS[kind];
        let group = self.graph.kinds[kind].ok_or_else(|| malformed("missing graph record group"))?;
        let mut object = Map::new();
        object.insert("record".to_owned(), Json::String(definition.tag.to_owned()));
        for (position, field) in definition.fields().enumerate() {
            if field.name != "id" && kept.is_some_and(|kept| !kept.iter().any(|name| name == field.name)) {
                continue;
            }
            let mut parts = Vec::with_capacity(self.graph.parts[kind][position].len());
            for &column in &self.graph.parts[kind][position] {
                parts.push(self.get(group, column, row)?);
            }
            let value = if field.form == Form::RegistryValue {
                let [ordinal] = take::<1>(parts)?;
                Some(self.registry_value(kind, row, field.name, number(&ordinal)?)?)
            } else {
                self.field(field, parts)?
            };
            match value {
                Some(value) => {
                    object.insert(field.name.to_owned(), value);
                }
                None => match field.presence {
                    Presence::Required => return Err(malformed("graph record misses a required field")),
                    Presence::Null => {
                        object.insert(field.name.to_owned(), Json::Null);
                    }
                    Presence::Skip => {}
                },
            }
        }
        Ok(Json::Object(object))
    }

    /// Find a registry's owner group and restore the selected source-typed field from its row.
    fn registry_value(
        &mut self,
        kind: usize,
        row: usize,
        field: &str,
        ordinal: u64,
    ) -> Result<Json, GraphArtifactError> {
        let from = self.graph.kinds[kind].ok_or_else(|| malformed("missing graph registry records"))?;
        let identity_field = KINDS[kind]
            .fields()
            .position(|field| field.name == "registry_identity")
            .ok_or_else(|| malformed("missing graph registry identity model"))?;
        let identity = text(&self.get(from, self.graph.parts[kind][identity_field][0], row)?)?;
        let (group, row) = self.graph.registry_location(&identity, ordinal)?;
        let slot = self.graph.view.groups()[group].slot();
        let column = usize::from(field == "key");
        let value = self.get(group, column, row)?;
        let dictionary = self.graph.view.dictionary();
        registry::decode(value, &dictionary[slot].fields[column].storage, dictionary)
    }

    /// Rebuild one field's wire value from its stored parts, or `None` when it is absent.
    fn field(&mut self, field: &model::Field, parts: Vec<Value>) -> Result<Option<Json>, GraphArtifactError> {
        let columns = model::field_columns(field);
        let mut parts = parts
            .into_iter()
            .zip(columns)
            .map(|(part, column)| if column.optional { unwrap(part) } else { Some(part) });
        let mut next = || parts.next().flatten();
        Ok(Some(match field.form {
            Form::Id => {
                let digest = next().map(|digest| self.digest(&digest)).transpose()?;
                let Some(before) = next() else { return Ok(None) };
                let after = next().map(|after| text(&after)).transpose()?;
                identity(text(&before)?, digest, after)
            }
            Form::Span => {
                let mut numbers = Vec::with_capacity(6);
                for _ in 0..6 {
                    match next() {
                        Some(number_value) => numbers.push(number(&number_value)?),
                        None => return Ok(None),
                    }
                }
                let file = next().ok_or_else(|| malformed("graph span misses its file"))?;
                serde_json::json!({
                    "file": text(&file)?,
                    "start": numbers[0],
                    "end": numbers[1],
                    "start_line": numbers[2],
                    "start_column": numbers[3],
                    "end_line": numbers[4],
                    "end_column": numbers[5],
                })
            }
            form => {
                let Some(stored) = next() else { return Ok(None) };
                match form {
                    Form::Text => Json::String(text(&stored)?),
                    Form::Shared => self.interned_row(Table::Texts, number(&stored)?, 0)?,
                    Form::Count => Json::from(number(&stored)?),
                    Form::Flag => match stored {
                        Value::Boolean(flag) => Json::Bool(flag),
                        _ => return Err(malformed("expected graph flag")),
                    },
                    Form::Strings => self.interned_row(Table::Lists, number(&stored)?, 0)?,
                    Form::Canonical => self.interned_row(Table::Canonicals, number(&stored)?, 0)?,
                    Form::Stable => self.interned_row(Table::Stables, number(&stored)?, 0)?,
                    Form::Nested(nested) => nested.decode(stored)?,
                    Form::Span | Form::Id | Form::RegistryValue => return Err(malformed("invalid graph field form")),
                }
            }
        }))
    }

    /// One interned row as its wire value, built once per read.
    fn interned_row(&mut self, table: Table, ordinal: u64, depth: usize) -> Result<Json, GraphArtifactError> {
        let height = if table == Table::Stables {
            self.stable_heights.get(&ordinal).copied().unwrap_or(0)
        } else {
            0
        };
        if depth + height > model::MAX_OWNER_DEPTH {
            return Err(malformed("graph stable owners nest too deeply"));
        }
        if let Some(value) = self.interned.get(&(table, ordinal)) {
            return Ok(value.clone());
        }
        let group = self.graph.tables[table_position(table)].ok_or_else(|| malformed("missing graph table"))?;
        let row = usize::try_from(ordinal).map_err(|_| malformed("invalid graph ordinal"))?;
        if row >= self.graph.view.groups()[group].rows() {
            return Err(malformed("graph ordinal outside its table"));
        }
        let mut cells = Vec::new();
        if table != Table::Lists {
            for column in 0..table.model().2.len() {
                cells.push(self.get(group, column, row)?);
            }
        }
        let value = match table {
            Table::Digests => {
                let digest = digest_of(&take::<1>(cells)?[0])?;
                Json::String(digest.iter().map(|byte| format!("{byte:02x}")).collect())
            }
            Table::Texts => Json::String(text(&take::<1>(cells)?[0])?),
            Table::Lists => self.list(group, row)?,
            Table::Origins => {
                let [kind, library, path] = take::<3>(cells)?;
                let mut origin = Map::new();
                origin.insert("kind".to_owned(), Json::String(text(&kind)?));
                let path = unwrap(path).map(|path| number(&path)).transpose()?;
                let path = path
                    .map(|path| self.interned_row(Table::Lists, path, depth))
                    .transpose()?;
                match (unwrap(library), path) {
                    (Some(library), Some(path)) => {
                        origin.insert("library".to_owned(), Json::String(text(&library)?));
                        origin.insert("module_path".to_owned(), path);
                    }
                    (None, Some(path)) => {
                        origin.insert("path".to_owned(), path);
                    }
                    (None, None) => {}
                    (Some(_), None) => return Err(malformed("invalid graph symbol origin")),
                }
                Json::Object(origin)
            }
            Table::Canonicals => {
                let [end, kind, name, namespace, origin, scope, start] = take::<7>(cells)?;
                serde_json::json!({
                    "namespace": text(&namespace)?,
                    "origin": self.interned_row(Table::Origins, number(&origin)?, depth)?,
                    "declaration_name": self.interned_row(Table::Texts, number(&name)?, depth)?,
                    "declaration_kind": text(&kind)?,
                    "scope_discriminant": unwrap(scope).map(|scope| number(&scope)).transpose()?,
                    "declaration_span": {"start": number(&start)?, "end": number(&end)?},
                })
            }
            Table::Stables => {
                let [kind, place, name, namespace, ordinal_value, origin, owner, signature] = take::<8>(cells)?;
                let mut location = Map::new();
                location.insert("kind".to_owned(), Json::String(text(&place)?));
                let mut height = 0;
                if let Some(owner) = unwrap(owner) {
                    let owner = number(&owner)?;
                    if owner >= ordinal {
                        return Err(malformed("a graph stable owner must be an earlier row"));
                    }
                    location.insert("owner".to_owned(), self.interned_row(Table::Stables, owner, depth + 1)?);
                    height = 1 + self.stable_heights[&owner];
                }
                self.stable_heights.insert(ordinal, height);
                if let Some(binding) = unwrap(ordinal_value) {
                    location.insert("binding_ordinal".to_owned(), Json::from(number(&binding)?));
                }
                let mut identity = Map::new();
                identity.insert("namespace".to_owned(), Json::String(text(&namespace)?));
                identity.insert(
                    "origin".to_owned(),
                    self.interned_row(Table::Origins, number(&origin)?, depth)?,
                );
                identity.insert(
                    "declaration_name".to_owned(),
                    self.interned_row(Table::Texts, number(&name)?, depth)?,
                );
                identity.insert("declaration_kind".to_owned(), Json::String(text(&kind)?));
                identity.insert("location".to_owned(), Json::Object(location));
                if let Some(signature) = unwrap(signature) {
                    identity.insert(
                        "signature".to_owned(),
                        self.interned_row(Table::Texts, number(&signature)?, depth)?,
                    );
                }
                Json::Object(identity)
            }
            Table::Order | Table::Index => return Err(malformed("not an interned graph table")),
        };
        self.interned.insert((table, ordinal), value.clone());
        Ok(value)
    }

    /// The lowercase hex spelling of the digest an identity's digest ordinal names.
    fn digest(&mut self, ordinal: &Value) -> Result<String, GraphArtifactError> {
        match self.interned_row(Table::Digests, number(ordinal)?, 0)? {
            Json::String(hex) => Ok(hex),
            _ => Err(malformed("expected a graph digest")),
        }
    }

    /// Rebuild one list of the prefix tree by walking its earlier-item rows back to the first item, or to a list
    /// this read already rebuilt.
    fn list(&mut self, group: usize, row: usize) -> Result<Json, GraphArtifactError> {
        let mut items = Vec::new();
        let mut current = row;
        let mut base = Vec::new();
        loop {
            if current != row
                && let Some(Json::Array(known)) = self.interned.get(&(Table::Lists, wide(current)?))
            {
                base.clone_from(known);
                break;
            }
            let item = unwrap(self.get(group, 0, current)?);
            let parent = unwrap(self.get(group, 1, current)?);
            match (item, parent) {
                (None, None) if current == row => return Ok(Json::Array(Vec::new())),
                (Some(item), None) => {
                    items.push(Json::String(text(&item)?));
                    break;
                }
                (Some(item), Some(parent)) => {
                    items.push(Json::String(text(&item)?));
                    let parent = usize::try_from(number(&parent)?).map_err(|_| malformed("invalid graph ordinal"))?;
                    if parent >= current {
                        return Err(malformed("a graph list prefix must be an earlier row"));
                    }
                    current = parent;
                }
                _ => return Err(malformed("invalid graph list row")),
            }
        }
        items.reverse();
        base.extend(items);
        Ok(Json::Array(base))
    }

    /// The kind ordinal and row an identity index entry names.
    fn indexed(&mut self, index: usize, position: usize) -> Result<(usize, usize), GraphArtifactError> {
        let kind = usize::try_from(number(&self.get(index, 0, position)?)?).map_err(|_| malformed("invalid kind"))?;
        let row = usize::try_from(number(&self.get(index, 1, position)?)?).map_err(|_| malformed("invalid row"))?;
        if kind == 0 || kind >= KINDS.len() || row >= self.graph.rows(kind) {
            return Err(malformed("graph identity index names no record"));
        }
        Ok((kind, row))
    }

    /// The identity text of the record an identity index entry names.
    fn indexed_id(&mut self, index: usize, position: usize) -> Result<String, GraphArtifactError> {
        let (kind, row) = self.indexed(index, position)?;
        self.record_id(kind, row)
    }

    /// Read only the identity field from a known record address.
    fn record_id(&mut self, kind: usize, row: usize) -> Result<String, GraphArtifactError> {
        let group = self.graph.kinds[kind].ok_or_else(|| malformed("missing graph record group"))?;
        let [digest, before, after] = self.graph.parts[kind][0].as_slice() else {
            return Err(malformed("invalid graph identity model"));
        };
        let (digest, before, after) = (*digest, *before, *after);
        let digest = unwrap(self.get(group, digest, row)?)
            .map(|digest| self.digest(&digest))
            .transpose()?;
        let before = text(&self.get(group, before, row)?)?;
        let after = unwrap(self.get(group, after, row)?)
            .map(|after| text(&after))
            .transpose()?;
        match identity(before, digest, after) {
            Json::String(id) => Ok(id),
            _ => Err(malformed("invalid graph identity")),
        }
    }
}

/// A row position as an interned-row key.
fn wide(row: usize) -> Result<u64, GraphArtifactError> {
    u64::try_from(row).map_err(|_| malformed("invalid graph ordinal"))
}

/// Join an identity's text, digest and suffix back into its wire text.
fn identity(before: String, digest: Option<String>, after: Option<String>) -> Json {
    let mut text = before;
    if let Some(digest) = digest {
        text.push_str(&digest);
    }
    if let Some(after) = after {
        text.push_str(&after);
    }
    Json::String(text)
}

/// The position of a table in the envelope's table order.
fn table_position(table: Table) -> usize {
    TABLES
        .iter()
        .position(|candidate| *candidate == table)
        .unwrap_or(TABLES.len())
}

/// An optional column's value, or `None` when absent.
fn unwrap(value: Value) -> Option<Value> {
    match value {
        Value::Some(inner) => Some(*inner),
        _ => None,
    }
}

/// Exactly `N` stored cells of one table row.
fn take<const N: usize>(cells: Vec<Value>) -> Result<[Value; N], GraphArtifactError> {
    <[Value; N]>::try_from(cells).map_err(|_| malformed("graph table row does not match its model"))
}

/// A stored text value.
fn text(value: &Value) -> Result<String, GraphArtifactError> {
    match value {
        Value::Text(text) => Ok(text.clone()),
        _ => Err(malformed("expected graph text")),
    }
}

/// A stored unsigned integer that fits the wire's 64 bits.
fn number(value: &Value) -> Result<u64, GraphArtifactError> {
    match value {
        Value::Integer(false, value) => u64::try_from(*value).map_err(|_| malformed("graph number out of range")),
        _ => Err(malformed("expected graph number")),
    }
}

/// A stored 32-byte digest.
fn digest_of(value: &Value) -> Result<Vec<u8>, GraphArtifactError> {
    match value {
        Value::Binary(bytes) if bytes.as_ref().len() == 32 => Ok(bytes.as_ref().to_vec()),
        _ => Err(malformed("expected a 32-byte graph digest")),
    }
}

/// A budget for admitting directories or a whole column, scaled to the envelope it reads.
fn open_budget(data: &[u8]) -> Budget {
    let scale = u64::try_from(data.len()).unwrap_or(u64::MAX).saturating_mul(64);
    Budget::new(scale.max(PAYLOAD_BUDGET_BYTES), scale.max(1_048_576), 128)
}

/// Name the Crumb refusal that made a graph unreadable.
fn refused(stage: &str, reason: &str) -> GraphArtifactError {
    malformed(&format!("invalid graph columns ({stage}): {reason}"))
}

/// Identify an unreadable graph.
fn malformed(reason: &str) -> GraphArtifactError {
    GraphArtifactError::Malformed(reason.into())
}
