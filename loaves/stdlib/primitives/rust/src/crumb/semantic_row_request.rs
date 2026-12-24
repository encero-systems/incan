//! Native entry of the public Crumb row writer: D descriptions, record keys and one flat pre-order value stream.

use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex, MutexGuard};

use super::columns::Budget;
use super::hash::{self, Field, Node, Value};
use super::row_items;
use super::row_schemas::{self as schemas, AdmittedSchema, Charge};
use super::row_write;
use super::rows::{self, Stored};
use crate::crumb::wide_count;

/// One completed write, or a typed refusal, with the caller-owned allowance it consumed.
#[derive(Clone, Debug)]
pub struct RowWrite {
    /// Empty on success; otherwise a stable native refusal category.
    pub category: String,
    /// The exhausted caller-owned resource when the refusal is a limit.
    pub cause: String,
    /// Complete envelope bytes on success, empty on refusal.
    pub data: Vec<u8>,
    /// Bytes and elements consumed from the request's allowance.
    pub bytes_charged: i64,
    pub elements_charged: i64,
}

/// One node in the writer's flat pre-order logical-value stream.
#[derive(Clone, Debug)]
struct WriteNode {
    code: i64,
    count: i64,
    flag: bool,
    signed: i128,
    unsigned: u128,
    number: i64,
    second: i64,
    data: Vec<u8>,
    other: Vec<u8>,
    text: String,
}

/// Inputs of one public row write. Description D encoding and the flat nodes are transport, never admission proof.
#[derive(Clone, Debug)]
pub struct RowWriteRequest {
    state: Arc<Mutex<RowWriteState>>,
}

#[derive(Debug)]
struct RowWriteState {
    descriptions: Vec<(Vec<u8>, bool)>,
    records: Vec<Vec<u8>>,
    nodes: Vec<WriteNode>,
    kinds: Vec<(String, bool)>,
    sealed: bool,
    allowance: (u64, u64, u64),
}

impl RowWriteRequest {
    /// Start an empty request that writes a logical seal when `sealed`; the allowance is zero until `allow` sets it.
    pub fn new(sealed: bool) -> Self {
        Self {
            state: Arc::new(Mutex::new(RowWriteState {
                descriptions: Vec::new(),
                records: Vec::new(),
                nodes: Vec::new(),
                kinds: Vec::new(),
                sealed,
                allowance: (0, 0, 0),
            })),
        }
    }

    /// Lock the shared request state, taking it over even when an earlier holder panicked.
    fn locked(&self) -> MutexGuard<'_, RowWriteState> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Add one complete D description and its requested inline (true) or reference (false) mode.
    pub fn description(&mut self, encoded: Vec<u8>, inline: bool) {
        self.locked().descriptions.push((encoded, inline));
    }

    /// Add one registered profile kind with its record (true) or enum (false) shape.
    pub fn register(&mut self, kind: String, record: bool) {
        self.locked().kinds.push((kind, record));
    }

    /// Start one record. Exactly one complete value must follow in the shared node stream.
    pub fn record(&mut self, key: Vec<u8>) {
        self.locked().records.push(key);
    }

    /// Append one pre-order node using the same codes and payload slots as `RowRead`.
    #[allow(clippy::too_many_arguments)]
    pub fn node(
        &mut self,
        code: i64,
        count: i64,
        flag: bool,
        signed: i128,
        unsigned: u128,
        number: i64,
        second: i64,
        data: Vec<u8>,
        other: Vec<u8>,
        text: String,
    ) {
        self.locked().nodes.push(WriteNode {
            code,
            count,
            flag,
            signed,
            unsigned,
            number,
            second,
            data,
            other,
            text,
        });
    }

    /// Set the caller's remaining byte, element and nesting allowance.
    pub fn allow(&mut self, bytes: i64, elements: i64, depth: i64) {
        let amount = |value: i64| u64::try_from(value).unwrap_or(0);
        self.locked().allowance = (amount(bytes), amount(elements), amount(depth));
    }

    /// Admit, validate and encode the complete request without exposing a partial prefix.
    pub fn write(&self) -> RowWrite {
        self.written(RowWriteState::write_with)
    }

    /// Admit and validate the request's one unsealed record and encode it as a bare item: no envelope and no
    /// description list, to be read under the same descriptions by `RowAdmission.item`.
    pub fn write_item(&self) -> RowWrite {
        self.written(RowWriteState::item_with)
    }

    /// Run one encoding under the request's allowance and report what it charged.
    fn written(&self, encode: fn(&RowWriteState, &mut Budget) -> Result<Vec<u8>, &'static str>) -> RowWrite {
        let state = self.locked();
        let (bytes, elements, depth) = state.allowance;
        let mut budget = Budget::new(bytes, elements, depth);
        let result = encode(&state, &mut budget);
        let (bytes_left, elements_left) = budget.left();
        let charged = |value: u64| i64::try_from(value).unwrap_or(i64::MAX);
        match result {
            Ok(data) => RowWrite {
                category: String::new(),
                cause: String::new(),
                data,
                bytes_charged: charged(bytes - bytes_left),
                elements_charged: charged(elements - elements_left),
            },
            Err(category) => RowWrite {
                category: category.to_string(),
                cause: if category == "limit_exceeded" {
                    budget.cause().unwrap_or_default().to_string()
                } else {
                    String::new()
                },
                data: Vec::new(),
                bytes_charged: charged(bytes - bytes_left),
                elements_charged: charged(elements - elements_left),
            },
        }
    }
}

impl RowWriteState {
    /// Admit the descriptions, or charge a retained admission this allowance covers, then encode each record against
    /// its dictionary entry, seal when asked and lay out the envelope.
    fn write_with(&self, budget: &mut Budget) -> Result<Vec<u8>, &'static str> {
        let (schema, values) = self.schema(budget)?;
        let dictionary = schema.dictionary.as_slice();
        let entries = schema.entries.clone();
        let mut slots = Vec::with_capacity(values.len());
        let mut cells = Vec::with_capacity(values.len());
        for (key, value) in self.records.iter().zip(&values) {
            budget.elements(1)?;
            let slot = dictionary_slot(dictionary, key, budget)?;
            cells.push(row_write::write_root_charged(
                &dictionary[slot],
                value,
                dictionary,
                budget,
            )?);
            slots.push(i64::try_from(slot).map_err(|_| "limit_exceeded")?);
        }
        let seal = logical_seal(&values, self.sealed, budget)?;
        let layout = crate::crumb::row_envelope(entries, slots, cells, self.sealed, seal);
        if layout.kind == 1 {
            return Err("invalid_cell");
        }
        if layout.kind != 0 {
            return Err("limit_exceeded");
        }
        budget.bytes(u64::try_from(layout.byte_charge).map_err(|_| "limit_exceeded")?)?;
        budget.elements(u64::try_from(layout.element_charge).map_err(|_| "limit_exceeded")?)?;
        Ok(layout.data)
    }

    /// Admit the descriptions and encode the one record against its dictionary entry, with no envelope around it.
    fn item_with(&self, budget: &mut Budget) -> Result<Vec<u8>, &'static str> {
        if self.records.len() != 1 || self.sealed {
            return Err("invalid_item");
        }
        let (schema, values) = self.schema(budget)?;
        budget.elements(1)?;
        let slot = dictionary_slot(&schema.dictionary, &self.records[0], budget)?;
        row_items::write_item(slot, &values[0], &schema.dictionary, &schema.closures, budget)
    }

    /// The admitted description set and the parsed values. A retained set this allowance covers charges what
    /// admitting it again would; the value stream is still parsed between the two steps it charges, as on first
    /// admission. Any other write admits and refuses on its own.
    fn schema(&self, budget: &mut Budget) -> Result<(Arc<AdmittedSchema>, Vec<Value>), &'static str> {
        let retained = schemas::retained(&self.descriptions, &self.kinds).filter(|set| set.covers(self.allowance));
        match retained {
            Some(schema) => {
                schema.charge_admission(budget);
                let values = parse_records(&self.nodes, self.records.len())?;
                schema.charge_entries(budget);
                Ok((schema, values))
            }
            None => self.admit(budget),
        }
    }

    /// Decode and admit the descriptions, parse the value stream, then encode the dictionary entries, in that order,
    /// and retain the completed admission for the next write of the same set.
    fn admit(&self, budget: &mut Budget) -> Result<(Arc<AdmittedSchema>, Vec<Value>), &'static str> {
        let sources = self
            .descriptions
            .iter()
            .map(|(encoded, inline)| rows::read_description(encoded).map(|metadata| (metadata, *inline)))
            .collect::<Option<Vec<_>>>()
            .ok_or("invalid_description")?;
        let start = budget.left();
        let dictionary = rows::admit_written(sources, &self.kinds, budget)?;
        let admission = Charge::since(start, budget);
        let values = parse_records(&self.nodes, self.records.len())?;
        let admitted = budget.left();
        let entries = dictionary
            .iter()
            .map(|entry| row_write::encode_entry_charged(entry, budget))
            .collect::<Result<Vec<_>, _>>()?;
        let charges = (admission, Charge::since(admitted, budget), self.allowance.2);
        let schema = schemas::retain(&self.descriptions, &self.kinds, dictionary, entries, charges);
        Ok((schema, values))
    }
}

/// Find the dictionary entry whose key is `key`, charging the comparison; no match is `missing_description`.
fn dictionary_slot(dictionary: &[Stored], key: &[u8], budget: &mut Budget) -> Result<usize, &'static str> {
    budget.elements(1)?;
    budget.bytes(key.len().saturating_mul(2))?;
    dictionary
        .iter()
        .position(|entry| entry.key == key)
        .ok_or("missing_description")
}

/// Digest the crumb1 seal preimage over every written value, or return empty bytes for an unsealed write.
fn logical_seal(values: &[Value], sealed: bool, budget: &mut Budget) -> Result<Vec<u8>, &'static str> {
    if !sealed {
        return Ok(Vec::new());
    }
    hash::charge_seal_start(values.len(), budget)?;
    let mut preimage = b"crumb1\x00\x04".to_vec();
    hash::unsigned(&mut preimage, wide_count(values.len()));
    for value in values {
        let mut contribution = Vec::new();
        hash::emit_object_charged(value, &mut contribution, budget)?;
        hash::frame(&mut preimage, &contribution);
    }
    hash::charge_seal_digest(budget)?;
    Ok(Sha256::digest(preimage).to_vec())
}

/// Rebuild `count` root values from the flat pre-order node stream; leftover nodes are `invalid_value_stream`.
fn parse_records(nodes: &[WriteNode], count: usize) -> Result<Vec<Value>, &'static str> {
    let mut cursor = NodeCursor { nodes, position: 0 };
    let mut values = Vec::with_capacity(count);
    for _ in 0..count {
        values.push(cursor.value()?);
    }
    if cursor.position != nodes.len() {
        return Err("invalid_value_stream");
    }
    Ok(values)
}

struct NodeCursor<'a> {
    nodes: &'a [WriteNode],
    position: usize,
}

impl NodeCursor<'_> {
    /// Take the next node; running out is `invalid_value_stream`.
    fn next(&mut self) -> Result<&WriteNode, &'static str> {
        let node = self.nodes.get(self.position).ok_or("invalid_value_stream")?;
        self.position += 1;
        Ok(node)
    }

    /// Read `count` consecutive values, the items of a list, tuple or set.
    fn values(&mut self, count: i64) -> Result<Vec<Value>, &'static str> {
        let count = usize::try_from(count).map_err(|_| "invalid_value_stream")?;
        (0..count).map(|_| self.value()).collect()
    }

    /// Rebuild one value and its children from the stream; an unknown node code is `invalid_value_stream`.
    fn value(&mut self) -> Result<Value, &'static str> {
        let node = self.next()?.clone();
        Ok(match node.code {
            0 => Value::Absent,
            1 if node.count == 1 => Value::Some(Box::new(self.value()?)),
            2 => Value::Boolean(node.flag),
            3 => Value::Integer(node.signed < 0, node.signed.unsigned_abs()),
            4 => Value::Integer(false, node.unsigned),
            5 => Value::Float(float64_bits(node.number, &node.data)?),
            6 => Value::Decimal(node.signed, node.number),
            7 => Value::Text(node.text),
            8 => Value::Binary(node.data.into()),
            9 => Value::Withheld,
            10 => Value::List(self.values(node.count)?),
            11 => Value::Tuple(self.values(node.count)?),
            12 => Value::Set(self.values(node.count)?),
            13 => Value::Map(self.map(node.count)?),
            14 => Value::Record(self.fields(node.count)?),
            15 => Value::Enum(node.data, self.fields(node.count)?),
            16 if node.count == 1 => Value::Union(self.selector()?, Box::new(self.value()?)),
            17 => Value::Reference(node.data, node.other),
            _ => return Err("invalid_value_stream"),
        })
    }

    /// Read `count` key and value pairs.
    fn map(&mut self, count: i64) -> Result<Vec<(Value, Value)>, &'static str> {
        let count = usize::try_from(count).map_err(|_| "invalid_value_stream")?;
        (0..count).map(|_| Ok((self.value()?, self.value()?))).collect()
    }

    /// Read `count` fields, each a code 18 node with identity, canonical flag and absence mode followed by its value.
    fn fields(&mut self, count: i64) -> Result<Vec<Field>, &'static str> {
        let count = usize::try_from(count).map_err(|_| "invalid_value_stream")?;
        let mut fields = Vec::with_capacity(count);
        for _ in 0..count {
            let node = self.next()?.clone();
            if node.code != 18 {
                return Err("invalid_value_stream");
            }
            let absent = match node.text.as_str() {
                "required" => 'r',
                "none" => 'n',
                "empty" => 'e',
                _ => return Err("invalid_value_stream"),
            };
            fields.push(Field {
                identity: node.data,
                canonical: node.flag,
                absent,
                value: self.value()?,
            });
        }
        Ok(fields)
    }

    /// Read `count` consecutive selector types.
    fn selectors(&mut self, count: i64) -> Result<Vec<Node>, &'static str> {
        let count = usize::try_from(count).map_err(|_| "invalid_value_stream")?;
        (0..count).map(|_| self.selector()).collect()
    }

    /// Rebuild one selector type from node codes 19 to 23; any other code is `invalid_value_stream`.
    fn selector(&mut self) -> Result<Node, &'static str> {
        let node = self.next()?.clone();
        Ok(match node.code {
            19 => Node::Scalar(node.text),
            20 => Node::Decimal(node.number, node.second),
            21 => Node::Container(node.text, self.selectors(node.count)?),
            22 => Node::Nominal(node.text, node.data, self.selectors(node.count)?),
            23 if node.count == 1 => Node::Reference(Box::new(self.selector()?)),
            _ => return Err("invalid_value_stream"),
        })
    }
}

/// Normalize big-endian fp64 or fp32 bits to fp64, widening fp32 values and collapsing any NaN to the canonical one.
fn float64_bits(width: i64, bits: &[u8]) -> Result<Vec<u8>, &'static str> {
    match width {
        64 if bits.len() == 8 => {
            let value = f64::from_bits(u64::from_be_bytes(bits.try_into().map_err(|_| "invalid_value_stream")?));
            Ok(if value.is_nan() {
                f64::NAN.to_bits().to_be_bytes().to_vec()
            } else {
                bits.to_vec()
            })
        }
        32 if bits.len() == 4 => {
            let value = f32::from_bits(u32::from_be_bytes(bits.try_into().map_err(|_| "invalid_value_stream")?));
            let wide = if value.is_nan() { f64::NAN } else { f64::from(value) };
            Ok(wide.to_bits().to_be_bytes().to_vec())
        }
        _ => Err("invalid_value_stream"),
    }
}

#[cfg(test)]
mod tests {
    use super::super::rows::Meta;
    use super::{Arc, Budget, Charge, RowWriteRequest, float64_bits, rows, schemas};

    fn metadata() -> Meta {
        metadata_at("example.Stored")
    }

    fn metadata_at(path: &str) -> Meta {
        let field = Meta::Map(vec![
            ("id".into(), Meta::Binary(b"field1".to_vec())),
            ("name".into(), Meta::Text("amount".into())),
            ("type".into(), Meta::Text("i8".into())),
            ("canonical".into(), Meta::Boolean(true)),
            ("absent".into(), Meta::Text("required".into())),
            ("properties".into(), Meta::Map(Vec::new())),
        ]);
        Meta::Map(vec![
            ("kind".into(), Meta::Text("Record".into())),
            ("nominal".into(), Meta::Binary(b"record\0".to_vec())),
            ("path".into(), Meta::Text(path.into())),
            ("fields".into(), Meta::List(vec![field])),
            ("properties".into(), Meta::Map(Vec::new())),
        ])
    }

    fn encoded_description() -> Result<Vec<u8>, &'static str> {
        encoded_metadata(&metadata())
    }

    fn encoded_metadata(metadata: &Meta) -> Result<Vec<u8>, &'static str> {
        let mut budget = Budget::new(u64::MAX, u64::MAX, u64::MAX);
        let mut encoded = Vec::new();
        rows::encode_metadata(metadata, &mut encoded, &mut budget)?;
        Ok(encoded)
    }

    fn node(request: &mut RowWriteRequest, code: i64, count: i64, data: &[u8], text: &str) {
        request.node(
            code,
            count,
            true,
            7,
            0,
            0,
            0,
            data.to_vec(),
            Vec::new(),
            text.to_string(),
        );
    }

    fn request(sealed: bool) -> Result<RowWriteRequest, &'static str> {
        request_with(sealed, encoded_description()?)
    }

    fn request_with(sealed: bool, description: Vec<u8>) -> Result<RowWriteRequest, &'static str> {
        let mut request = RowWriteRequest::new(sealed);
        request.description(description, true);
        request.record(b"record\0".to_vec());
        node(&mut request, 14, 1, &[], "");
        node(&mut request, 18, 0, b"field1", "required");
        node(&mut request, 3, 0, &[], "");
        request.allow(1_048_576, 1_048_576, 64);
        Ok(request)
    }

    #[test]
    fn a_write_request_returns_complete_sealed_bytes_and_exact_charges() -> Result<(), &'static str> {
        let written = request(true)?.write();
        assert!(written.category.is_empty(), "write refused: {}", written.category);
        assert_eq!(&written.data[..7], b"CRMB\x01\x01\x01");
        let mut exact = request(true)?;
        exact.allow(written.bytes_charged, written.elements_charged, 64);
        let repeated = exact.write();
        assert!(
            repeated.category.is_empty(),
            "exact allowance refused: {}",
            repeated.category
        );
        assert_eq!(repeated.data, written.data);
        let mut short = request(true)?;
        short.allow(written.bytes_charged, written.elements_charged - 1, 64);
        let refused = short.write();
        assert_eq!(
            (refused.category.as_str(), refused.cause.as_str()),
            ("limit_exceeded", "elements")
        );
        Ok(())
    }

    #[test]
    fn a_repeated_description_set_is_admitted_once_with_identical_bytes_and_charges() -> Result<(), &'static str> {
        let first = request(false)?;
        let written = first.write();
        assert!(written.category.is_empty(), "write refused: {}", written.category);
        {
            let state = first.locked();
            let set = schemas::retained(&state.descriptions, &state.kinds).ok_or("the admission is not retained")?;
            assert!(set.covers(state.allowance), "the admitted allowance covers its own set");
            assert!(
                !set.covers((1, 1, 64)),
                "an allowance below the set's charges admits on its own"
            );
            assert!(
                !set.covers((1_048_576, 1_048_576, 1)),
                "less nesting depth admits on its own"
            );
        }
        // A smaller allowance that still covers the set reuses it with the same bytes and charges.
        let mut smaller = request(false)?;
        smaller.allow(written.bytes_charged + 7, written.elements_charged + 3, 64);
        let repeated = smaller.write();
        assert_eq!(repeated.data, written.data);
        assert_eq!(
            (repeated.bytes_charged, repeated.elements_charged),
            (written.bytes_charged, written.elements_charged)
        );
        let mut short = request(false)?;
        short.allow(written.bytes_charged, written.elements_charged - 1, 64);
        let refused = short.write();
        assert_eq!(
            (refused.category.as_str(), refused.cause.as_str()),
            ("limit_exceeded", "elements")
        );
        Ok(())
    }

    #[test]
    fn the_retained_admission_is_the_one_that_covers_the_most_writes() -> Result<(), &'static str> {
        let description = encoded_metadata(&metadata_at("example.Retained"))?;
        let at = |depth: i64| -> Result<RowWriteRequest, &'static str> {
            let mut request = request_with(false, description.clone())?;
            request.allow(1_048_576, 1_048_576, depth);
            Ok(request)
        };
        let retained_depth = |request: &RowWriteRequest| {
            let state = request.locked();
            schemas::retained(&state.descriptions, &state.kinds).map(|set| {
                (
                    set.covers((1_048_576, 1_048_576, 16)),
                    set.covers((1_048_576, 1_048_576, 63)),
                )
            })
        };
        let deep = at(64)?;
        assert!(deep.write().category.is_empty(), "the deep write is refused");
        assert_eq!(
            retained_depth(&deep),
            Some((false, false)),
            "a set admitted at 64 covers no shallower write"
        );
        // A shallower admission covers every write the deeper one did, and more, so it replaces it.
        let shallow = at(16)?;
        assert!(shallow.write().category.is_empty(), "the shallow write is refused");
        assert_eq!(retained_depth(&shallow), Some((true, true)));
        // A deeper admission of the same set retained later, as a concurrent writer's would be, never narrows it.
        let inputs = shallow.locked().descriptions.clone();
        let kinds = shallow.locked().kinds.clone();
        let set = schemas::retained(&inputs, &kinds).ok_or("the shallow admission is not retained")?;
        let none = Charge::since((0, 0), &Budget::new(0, 0, 0));
        schemas::retain(
            &inputs,
            &kinds,
            set.dictionary.clone(),
            set.entries.clone(),
            (none, none, 64),
        );
        let kept = schemas::retained(&inputs, &kinds).ok_or("the set is gone")?;
        assert!(
            Arc::ptr_eq(&set, &kept),
            "a deeper admission replaced the one covering more writes"
        );
        Ok(())
    }

    #[test]
    fn malformed_descriptions_streams_and_shape_mismatches_are_typed_refusals() -> Result<(), &'static str> {
        let negative_zero = (-0.0f64).to_bits().to_be_bytes();
        assert_eq!(float64_bits(64, &negative_zero), Ok(negative_zero.to_vec()));

        let mut malformed = RowWriteRequest::new(false);
        malformed.description(vec![9], true);
        malformed.allow(1_048_576, 1_048_576, 64);
        assert_eq!(malformed.write().category, "invalid_description");

        let mut stream = RowWriteRequest::new(false);
        stream.description(encoded_description()?, true);
        stream.record(b"record\0".to_vec());
        node(&mut stream, 14, 1, &[], "");
        stream.allow(1_048_576, 1_048_576, 64);
        assert_eq!(stream.write().category, "invalid_value_stream");

        let mut shape = request(false)?;
        shape.locked().nodes.pop();
        node(&mut shape, 7, 0, &[], "wrong");
        assert_eq!(shape.write().category, "invalid_cell");
        Ok(())
    }
}
