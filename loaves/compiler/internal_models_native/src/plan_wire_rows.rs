//! The graph's native plan profile uses compiler-owned Crumb descriptions for its stored functions and layouts.

use crate::crumb_rows::{ModelField, admit_rows, description_field, entry, operation_budget};
use crate::encoded_descriptions::encoded_descriptions;
use crate::graph_crumb_fields::graph_read_budget;
use crate::record_lengths::record_length;
use internal_models_bindings::{
    Budget, Description, DescriptionMode, MappedView, Metadata, RowAdmission, RowRecord, RowRequest, RowSet, Value,
    binary_message, build_value, charge_bytes, charge_elements, codec_allowance, crumb_message, depth_allowance,
    empty_registry, encode_metadata, item_view, read_record_at, refusal, row_count, row_descriptions, settle, view_len,
    view_request, write_encoded_item, write_encoded_rows,
};
use std::sync::{Arc, OnceLock};

/// Maximum encoded size of a checked compiler row.
pub(crate) const MAX_WIRE_BYTES: i64 = 67_108_864;

/// Write a schema-checked row under the same byte, element and nesting limits as other graph records.
pub fn write_wire(key: &[u8], descriptions: &[Description], value: Value) -> Result<Vec<u8>, String> {
    write_wire_with_budget(key, descriptions, value, &mut graph_read_budget()?)
}

/// Write a compiler record using the depth and work limits selected by its format.
pub(crate) fn write_wire_with_budget(
    key: &[u8],
    descriptions: &[Description],
    value: Value,
    budget: &mut Budget,
) -> Result<Vec<u8>, String> {
    let encoded = encoded_descriptions(descriptions)?;
    write_prepared_wire(key, &encoded, value, budget)
}

/// Write the typed row using the exact description bytes admitted by its codec.
fn write_prepared_wire(
    key: &[u8],
    descriptions: &Vec<(Vec<u8>, bool)>,
    value: Value,
    budget: &mut Budget,
) -> Result<Vec<u8>, String> {
    let registry = empty_registry(budget).map_err(|error| crumb_message(&error))?;
    let rows = vec![RowRecord {
        key: key.to_vec(),
        value,
    }];
    let encoded =
        write_encoded_rows(descriptions, &rows, &registry, false, budget).map_err(|error| crumb_message(&error))?;
    if record_length(encoded.len()) > MAX_WIRE_BYTES {
        return Err("native plan wire exceeds its byte limit".into());
    }
    Ok(encoded)
}

/// Authenticate every reachable schema and the sole root selector before interpreting the native payload.
pub fn read_wire(encoded: &[u8], key: &[u8], supplied: &Vec<Description>) -> Result<Value, String> {
    let mut budget = graph_read_budget()?;
    let rows = admit_wire(encoded, supplied, &mut budget)?;
    let row = read_record_at(&rows, 0, &mut budget).map_err(|error| binary_message(&error))?;
    if row.key != key {
        return Err("unexpected native plan root selector".into());
    }
    Ok(row.value)
}

/// Admit the complete envelope and require exactly the supplied referenced schema closure.
pub fn admit_wire(encoded: &[u8], supplied: &Vec<Description>, budget: &mut Budget) -> Result<RowSet, String> {
    // The admitted row set keeps its own descriptions; `supplied` still bounds the closure below.
    let rows = admit_rows(encoded, supplied.clone(), MAX_WIRE_BYTES, budget)?;
    let dictionary = row_descriptions(&rows, budget).map_err(|error| binary_message(&error))?;
    if row_count(&rows) != 1 || dictionary.len() != supplied.len() {
        return Err("native plan wire requires one row and its exact declaration closure".into());
    }
    if dictionary.iter().any(|entry| entry.mode != DescriptionMode::Reference) {
        return Err("native plan wire requires referenced compiler schemas".into());
    }
    Ok(rows)
}

/// Retain the encoded descriptions for one compiler-owned root across row reads and writes.
#[derive(Clone, PartialEq, Eq)]
pub struct PreparedWireReader {
    pub(crate) root: Vec<u8>,
    dictionary: Arc<Vec<(Vec<u8>, bool)>>,
    pub(crate) name: String,
    /// Alternate authenticated descriptions and their distinct positions in the original dictionary.
    revisions: Vec<(usize, Vec<u8>)>,
    /// The dictionary admitted once, under which this reader's items are read.
    items: ItemDictionary,
}
crate::incan_debug::incan_debug!(PreparedWireReader {
    root,
    dictionary,
    name,
    revisions
});

/// The admission of a reader's own dictionary, made on its first item read. It follows from the dictionary, so two
/// readers with equal dictionaries are equal whatever either has cached.
#[derive(Clone, Default)]
struct ItemDictionary(Arc<OnceLock<Result<RowAdmission, String>>>);

impl PartialEq for ItemDictionary {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for ItemDictionary {}

impl PreparedWireReader {
    /// Encode the registered reference dictionary without a row, for formats that store selected row payloads.
    pub(crate) fn empty_envelope(&self, budget: &mut Budget) -> Result<Vec<u8>, String> {
        let registry = empty_registry(budget).map_err(|error| crumb_message(&error))?;
        write_encoded_rows(&self.dictionary, &Vec::new(), &registry, false, budget)
            .map_err(|error| crumb_message(&error))
    }

    /// Authenticate complete owned bytes against the compiler's closed reference dictionary. `slots` receives the
    /// supplied-description position of each dictionary entry.
    pub fn admit(&self, encoded: &[u8], budget: &mut Budget, slots: &mut Vec<i64>) -> Result<RowAdmission, String> {
        if record_length(encoded.len()) > MAX_WIRE_BYTES {
            return Err(format!("{} exceeds its byte limit", self.name));
        }
        self.admit_request(RowRequest::new(encoded.to_vec(), false, true), budget, slots)
    }

    /// Authenticate one bounded envelope already anchored in immutable storage.
    pub fn admit_view(&self, view: &MappedView, budget: &mut Budget) -> Result<RowAdmission, String> {
        if view_len(view) > MAX_WIRE_BYTES {
            return Err(format!("{} exceeds its byte limit", self.name));
        }
        let mut slots = Vec::new();
        self.admit_request(view_request(view, false, true), budget, &mut slots)
    }

    /// Write `value` under the description `root` as a bare item: no envelope and no reference list, to be read by
    /// `admit_item` under this same dictionary.
    pub(crate) fn write_item(&self, root: &[u8], value: Value, budget: &mut Budget) -> Result<Vec<u8>, String> {
        let registry = empty_registry(budget).map_err(|error| crumb_message(&error))?;
        let record = RowRecord {
            key: root.to_vec(),
            value,
        };
        let encoded =
            write_encoded_item(&self.dictionary, &record, &registry, budget).map_err(|error| crumb_message(&error))?;
        if record_length(encoded.len()) > MAX_WIRE_BYTES {
            return Err(format!("{} item exceeds its byte limit", self.name));
        }
        Ok(encoded)
    }

    /// Admit one item whose root is `root` under this reader's dictionary, the same dictionary every envelope of this
    /// reader carries, on the caller's allowance.
    pub fn admit_item(&self, root: &[u8], encoded: &[u8], budget: &mut Budget) -> Result<RowAdmission, String> {
        if record_length(encoded.len()) > MAX_WIRE_BYTES {
            return Err(format!("{} item exceeds its byte limit", self.name));
        }
        let (bytes, elements) = codec_allowance(budget);
        let row = self
            .item_dictionary()?
            .item(encoded.to_vec(), bytes, elements, depth_allowance(budget));
        self.settle_item(row, root, budget)
    }

    /// Admit one item already anchored in immutable storage, without copying it.
    pub fn admit_item_view(&self, root: &[u8], view: &MappedView, budget: &mut Budget) -> Result<RowAdmission, String> {
        if view_len(view) > MAX_WIRE_BYTES {
            return Err(format!("{} item exceeds its byte limit", self.name));
        }
        let (bytes, elements) = codec_allowance(budget);
        let row = item_view(self.item_dictionary()?, view, bytes, elements, depth_allowance(budget));
        self.settle_item(row, root, budget)
    }

    /// The admission of this reader's dictionary, made once from an envelope with no rows.
    fn item_dictionary(&self) -> Result<&RowAdmission, String> {
        self.items
            .0
            .get_or_init(|| {
                let mut budget = operation_budget(0)?;
                let envelope = self.empty_envelope(&mut budget)?;
                let mut request = RowRequest::new(envelope, false, true);
                self.supply_dictionary(&mut request);
                let (bytes, elements) = codec_allowance(&budget);
                request.allow(bytes, elements, depth_allowance(&budget));
                let admitted = request.admit();
                if !admitted.admitted() {
                    return Err(format!("{} cannot admit its own dictionary", self.name));
                }
                Ok(admitted)
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    /// Charge what an item read used, and refuse a refused item or one of another root.
    fn settle_item(&self, row: RowAdmission, root: &[u8], budget: &mut Budget) -> Result<RowAdmission, String> {
        charge_bytes(budget, row.bytes_charged).map_err(|error| crumb_message(&error))?;
        charge_elements(budget, row.elements_charged).map_err(|error| crumb_message(&error))?;
        if !row.admitted() {
            let error = refusal(
                row.category.clone(),
                row.offset,
                row.field.clone(),
                row.variant.clone(),
                row.cause.clone(),
            );
            return Err(binary_message(&error));
        }
        if row.records != 1 || row.key(0) != root {
            return Err(format!("{} item has another root", self.name));
        }
        Ok(row)
    }

    /// Lend the prepared reference dictionary to a reader that selects indexed fields.
    pub(crate) fn supply_dictionary(&self, request: &mut RowRequest) {
        for (description, _) in self.dictionary.iter() {
            request.supply(description.clone());
        }
    }

    /// Apply the same closed reference dictionary and budget to either backing.
    fn admit_request(
        &self,
        mut request: RowRequest,
        budget: &mut Budget,
        slots: &mut Vec<i64>,
    ) -> Result<RowAdmission, String> {
        self.supply_dictionary(&mut request);
        for (_, alternate) in &self.revisions {
            request.supply(alternate.clone());
        }
        let (remaining_bytes, remaining_elements) = codec_allowance(budget);
        request.allow(remaining_bytes, remaining_elements, depth_allowance(budget));
        let row = request.admit();
        charge_bytes(budget, row.bytes_charged).map_err(|error| crumb_message(&error))?;
        charge_elements(budget, row.elements_charged).map_err(|error| crumb_message(&error))?;
        if !row.admitted() {
            let error = refusal(
                row.category.clone(),
                row.offset,
                row.field.clone(),
                row.variant.clone(),
                row.cause.clone(),
            );
            return Err(binary_message(&error));
        }
        if row.records != 1
            || row.key(0) != self.root
            || row.description_count() != record_length(self.dictionary.len())
        {
            return Err(format!(
                "{} requires one root and its complete declaration dictionary",
                self.name
            ));
        }
        let start = slots.len();
        for index in 0..row.description_count() {
            let slot = row.reference_index(index);
            if slot < 0 {
                return Err(format!("{} requires referenced compiler descriptions", self.name));
            }
            slots.push(slot);
        }
        let admitted = &slots[start..];
        for (index, (original, _)) in self.revisions.iter().enumerate() {
            let original_is_present = admitted.contains(&record_length(*original));
            let alternate_is_present = admitted.contains(&record_length(self.dictionary.len() + index));
            if original_is_present == alternate_is_present {
                return Err(format!(
                    "{} requires exactly one accepted declaration revision",
                    self.name
                ));
            }
        }
        Ok(row)
    }

    /// Encode the closed dictionary once for later admissions and writes.
    pub fn create(root: &[u8], descriptions: &[Description], name: &str) -> Result<Self, String> {
        let mut boundary = operation_budget(0)?;
        let dictionary = descriptions
            .iter()
            .map(|description| {
                let encoded = encode_metadata(&description.metadata, &mut boundary).map_err(|e| crumb_message(&e))?;
                Ok((encoded, description.mode == DescriptionMode::Inline))
            })
            .collect::<Result<Vec<_>, String>>()?;
        Ok(Self {
            root: root.to_vec(),
            dictionary: Arc::new(dictionary),
            name: name.to_owned(),
            revisions: Vec::new(),
            items: ItemDictionary::default(),
        })
    }

    /// Write under the same root and description closure used to admit this value later.
    pub(crate) fn write(&self, value: Value, budget: &mut Budget) -> Result<Vec<u8>, String> {
        write_prepared_wire(&self.root, &self.dictionary, value, budget)
    }

    /// Decode the sole row after checking its root and reference descriptions under the same budget.
    pub(crate) fn read(&self, encoded: &[u8], budget: &mut Budget) -> Result<Value, String> {
        let row = self.admit(encoded, budget, &mut Vec::new())?;
        let (bytes, elements) = codec_allowance(budget);
        let decoded = row.read_record(0, bytes, elements, depth_allowance(budget));
        settle(&decoded, budget).map_err(|error| binary_message(&error))?;
        build_value(decoded).map_err(|error| binary_message(&error))
    }

    /// Admit exactly one of two published descriptions for each selected nominal slot.
    pub(crate) fn with_revision(mut self, original: usize, alternate: Description) -> Result<Self, String> {
        if original >= self.dictionary.len() || self.revisions.iter().any(|(slot, _)| *slot == original) {
            return Err(format!("{} has an invalid declaration revision slot", self.name));
        }
        let mut budget = operation_budget(0)?;
        let encoded = encode_metadata(&alternate.metadata, &mut budget).map_err(|error| crumb_message(&error))?;
        self.revisions.push((original, encoded));
        Ok(self)
    }
}

#[cfg(test)]
impl PreparedWireReader {
    /// Compare the backing dictionary of two readers, independently of their encoded equality.
    pub(crate) fn shares_dictionary_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.dictionary, &other.dictionary)
    }
}

/// Read and build one admitted field of the root row under the caller's remaining allowance.
pub fn wire_field(row: &RowAdmission, selector: &[u8], budget: &mut Budget) -> Result<Value, String> {
    let (remaining_bytes, remaining_elements) = codec_allowance(budget);
    let field = row.read_field(
        0,
        selector.to_vec(),
        remaining_bytes,
        remaining_elements,
        depth_allowance(budget),
    );
    settle(&field, budget).map_err(|error| binary_message(&error))?;
    build_value(field).map_err(|error| binary_message(&error))
}

/// Describe a closed native alternative and its identity-addressed positional payload.
pub fn variant_schema(identity: &[u8], name: &str, fields: &[ModelField]) -> Metadata {
    Metadata::Map(vec![
        entry("id", Metadata::Binary(identity.to_vec())),
        entry("name", Metadata::Text(name.to_owned())),
        entry("fields", Metadata::List(fields.iter().map(description_field).collect())),
        entry("properties", Metadata::Map(Vec::new())),
    ])
}

/// A graph-local sum type with stable member identities and explicit positional types.
pub fn enum_schema(key: &[u8], name: &str, variants: Vec<Metadata>) -> Description {
    Description {
        mode: DescriptionMode::Reference,
        metadata: Metadata::Map(vec![
            entry("kind", Metadata::Text("Enum".into())),
            entry("nominal", Metadata::Binary(key.to_vec())),
            entry("path", Metadata::Text(name.to_owned())),
            entry("properties", Metadata::Map(Vec::new())),
            entry("variants", Metadata::List(variants)),
        ]),
    }
}
