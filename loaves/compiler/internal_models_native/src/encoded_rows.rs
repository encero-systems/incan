//! Owned compiler rows written through the standard native Crumb row writer.
//!
//! `std.primitives.crumb.row_writer.write_encoded_rows` walks each logical value in Incan and hands the native writer
//! one pre-order node per value. Iterating the caller's records there copies each record, and each match copies the
//! payload it binds (the tracked `static_list_scan_copies` limitation), so a compiler write paid for two copies of
//! every value before the writer saw it. The compiler owns the rows it writes, so this walk moves each payload into
//! the same node stream instead. The writer receives the same descriptions and nodes under the same allowance and
//! returns the same bytes, charges and refusals.

use internal_models_bindings::{
    AbsentPolicy, Budget, IntegerValue, KindRegistry, MapEntry, RowRecord, RowWriteRequest, Value, ValueField,
    charge_bytes, charge_elements, codec_allowance, crumb_message, depth_allowance, write_encoded_rows,
};

/// Write `records` against the D-encoded `descriptions`, as `write_encoded_rows` does for an unsealed envelope.
///
/// `registry` is the caller's admitted kind registry; compiler records register no kinds, so only the standard walk,
/// which a union value still takes, reads it.
pub(crate) fn write_owned_rows(
    descriptions: &Vec<(Vec<u8>, bool)>,
    records: Vec<RowRecord>,
    registry: &KindRegistry,
    budget: &mut Budget,
) -> Result<Vec<u8>, String> {
    // A union selector is a type node; the standard walk keeps its one transport.
    if records.iter().any(|record| holds_union(&record.value)) {
        return write_encoded_rows(descriptions, &records, registry, false, budget).map_err(|error| crumb_message(&error));
    }
    let mut request = RowWriteRequest::new(false);
    for (encoded, inline) in descriptions {
        request.description(encoded.clone(), *inline);
    }
    for record in records {
        request.record(record.key);
        append(&mut request, record.value);
    }
    let (bytes, elements) = codec_allowance(budget);
    request.allow(bytes, elements, depth_allowance(budget));
    let result = request.write();
    charge_bytes(budget, result.bytes_charged).map_err(|error| crumb_message(&error))?;
    charge_elements(budget, result.elements_charged).map_err(|error| crumb_message(&error))?;
    if result.category.is_empty() {
        return Ok(result.data);
    }
    // The standard `CrumbError.limit` and `CrumbError.invalid_input` messages.
    if result.category == "limit_exceeded" {
        let cause = if result.cause.is_empty() {
            "native row writer".to_owned()
        } else {
            result.cause
        };
        return Err(format!("Crumb request limit exceeded: {cause}"));
    }
    Err(format!("invalid Crumb input for {}", result.category))
}

/// Whether a value holds a union anywhere below it.
fn holds_union(value: &Value) -> bool {
    match value {
        Value::Union(..) => true,
        Value::Some(items) | Value::List(items) | Value::Tuple(items) | Value::Set(items) => {
            items.iter().any(holds_union)
        }
        Value::Map(entries) => entries
            .iter()
            .any(|entry| holds_union(&entry.key) || holds_union(&entry.value)),
        Value::Record(fields) | Value::Enum(_, fields) => fields.iter().any(|field| holds_union(&field.value)),
        _ => false,
    }
}

/// The count a node carries, saturated as the standard writer's `saturating_resize` does.
fn count(length: usize) -> i64 {
    i64::try_from(length).unwrap_or(i64::MAX)
}

/// One node with only a code and a count.
fn node(request: &mut RowWriteRequest, code: i64, length: usize) {
    request.node(code, count(length), false, 0, 0, 0, 0, Vec::new(), Vec::new(), String::new());
}

/// Append one complete logical value in pre-order with the standard writer's codes, moving each payload.
fn append(request: &mut RowWriteRequest, value: Value) {
    match value {
        Value::NoneValue => node(request, 0, 0),
        Value::Some(items) => {
            node(request, 1, items.len());
            append_values(request, items);
        }
        Value::Boolean(flag) => request.node(2, 0, flag, 0, 0, 0, 0, Vec::new(), Vec::new(), String::new()),
        Value::Integer(IntegerValue::Signed(number)) => {
            request.node(3, 0, false, number, 0, 0, 0, Vec::new(), Vec::new(), String::new());
        }
        Value::Integer(IntegerValue::Unsigned(number)) => {
            request.node(4, 0, false, 0, number, 0, 0, Vec::new(), Vec::new(), String::new());
        }
        Value::Float(width, bits) => request.node(5, 0, false, 0, 0, width, 0, bits, Vec::new(), String::new()),
        Value::Decimal(coefficient, scale) => {
            request.node(6, 0, false, coefficient, 0, scale, 0, Vec::new(), Vec::new(), String::new());
        }
        Value::Text(text) => request.node(7, 0, false, 0, 0, 0, 0, Vec::new(), Vec::new(), text),
        Value::Binary(data) => request.node(8, 0, false, 0, 0, 0, 0, data, Vec::new(), String::new()),
        Value::Withheld => node(request, 9, 0),
        Value::List(items) => {
            node(request, 10, items.len());
            append_values(request, items);
        }
        Value::Tuple(items) => {
            node(request, 11, items.len());
            append_values(request, items);
        }
        Value::Set(items) => {
            node(request, 12, items.len());
            append_values(request, items);
        }
        Value::Map(entries) => {
            node(request, 13, entries.len());
            append_entries(request, entries);
        }
        Value::Record(fields) => {
            node(request, 14, fields.len());
            append_fields(request, fields);
        }
        Value::Enum(identity, fields) => {
            request.node(15, count(fields.len()), false, 0, 0, 0, 0, identity, Vec::new(), String::new());
            append_fields(request, fields);
        }
        // `write_owned_rows` hands every union to the standard walk before any node is appended.
        Value::Union(..) => unreachable!("union values take the standard row writer"),
        Value::Reference(target, identity) => {
            request.node(17, 0, false, 0, 0, 0, 0, target, identity, String::new());
        }
    }
}

fn append_values(request: &mut RowWriteRequest, values: Vec<Value>) {
    for value in values {
        append(request, value);
    }
}

fn append_entries(request: &mut RowWriteRequest, entries: Vec<MapEntry>) {
    for entry in entries {
        append(request, entry.key);
        append(request, entry.value);
    }
}

/// Each field node carries its canonical flag, identity and absence policy before its value.
fn append_fields(request: &mut RowWriteRequest, fields: Vec<ValueField>) {
    for field in fields {
        let absent = match field.absent {
            AbsentPolicy::Required => "required",
            AbsentPolicy::NoneValue => "none",
            AbsentPolicy::Empty => "empty",
        };
        request.node(18, 0, field.canonical, 0, 0, 0, 0, field.identity, Vec::new(), absent.to_owned());
        append(request, field.value);
    }
}

#[cfg(test)]
mod tests {
    use super::write_owned_rows;
    use crate::crumb_rows::{
        ModelField, admit_rows_view, field_value, model_description, operation_budget, required_value,
    };
    use crate::encoded_descriptions::encoded_descriptions;
    use internal_models_bindings::{
        AbsentPolicy, Budget, Description, IntegerValue, MapEntry, RowRecord, RowSet, Value, ValueField,
        binary_message, codec_allowance, complete_view, create_budget, crumb_message, empty_registry, mapped_bytes,
        read_record_at, read_rows, row_count, row_descriptions, write_encoded_rows,
    };

    const ROOT: &[u8] = b"owned_\0";

    /// Write the same rows through the standard walk and the owned walk under equal allowances, and return the
    /// owned result once both agree on it and on the allowance left.
    fn both(
        descriptions: &[Description],
        records: Vec<RowRecord>,
        allowance: impl Fn() -> Result<Budget, String>,
    ) -> Result<Result<Vec<u8>, String>, String> {
        let encoded = encoded_descriptions(descriptions)?;
        let mut standard_budget = allowance()?;
        let mut owned_budget = allowance()?;
        let registry = empty_registry(&mut standard_budget).map_err(|error| crumb_message(&error))?;
        let owned_registry = empty_registry(&mut owned_budget).map_err(|error| crumb_message(&error))?;
        let standard = write_encoded_rows(&encoded, &records, &registry, false, &mut standard_budget)
            .map_err(|error| crumb_message(&error));
        let owned = write_owned_rows(&encoded, records, &owned_registry, &mut owned_budget);
        assert_eq!(owned, standard);
        assert_eq!(codec_allowance(&owned_budget), codec_allowance(&standard_budget));
        Ok(owned)
    }

    fn ample() -> Result<Budget, String> {
        operation_budget(1 << 20)
    }

    fn text(value: &str) -> Value {
        Value::Text(value.to_owned())
    }

    fn fields() -> Vec<ModelField> {
        vec![
            ModelField::new(b"name__", "name", "string"),
            ModelField::new(b"bytes_", "bytes", "binary"),
            ModelField::new(b"flag__", "flag", "boolean"),
            ModelField::new(b"signed", "signed", "i64"),
            ModelField::new(b"count_", "count", "u64"),
            ModelField::new(b"maybe_", "maybe", "option<string>"),
            ModelField::new(b"absent", "absent", "option<string>"),
            ModelField::new(b"pairs_", "pairs", "list<tuple<string,i64>>"),
            ModelField::new(b"flags_", "flags", "list<option<boolean>>"),
            ModelField::new(b"nested", "nested", "list<list<string>>"),
        ]
    }

    fn row(key: &[u8], name: &str) -> RowRecord {
        let pair = |label: &str, number: i128| Value::Tuple(vec![text(label), Value::Integer(IntegerValue::Signed(number))]);
        RowRecord {
            key: key.to_vec(),
            value: Value::Record(vec![
                required_value(b"name__", text(name)),
                required_value(b"bytes_", Value::Binary(vec![0, 1, 254, 255])),
                required_value(b"flag__", Value::Boolean(true)),
                required_value(b"signed", Value::Integer(IntegerValue::Signed(-42))),
                required_value(b"count_", Value::Integer(IntegerValue::Unsigned(u128::from(u64::MAX)))),
                required_value(b"maybe_", Value::Some(vec![text("present")])),
                required_value(b"absent", Value::NoneValue),
                required_value(b"pairs_", Value::List(vec![pair("a", 1), pair("b", i128::from(i64::MIN))])),
                required_value(
                    b"flags_",
                    Value::List(vec![Value::Some(vec![Value::Boolean(false)]), Value::NoneValue]),
                ),
                required_value(
                    b"nested",
                    Value::List(vec![Value::List(vec![text("x"), text("")]), Value::List(Vec::new())]),
                ),
            ]),
        }
    }

    /// Several rows of every scalar and container the compiler's schemas use encode to the standard writer's bytes.
    #[test]
    fn owned_rows_match_the_standard_writer() -> Result<(), String> {
        let descriptions = vec![model_description(ROOT, "OwnedRowsFixture", &fields())];
        let mut refused = Vec::new();
        let Value::Record(values) = row(ROOT, "probe").value else {
            return Err("probe".into());
        };
        for (field, value) in fields().into_iter().zip(values) {
            let single = [model_description(ROOT, "ProbeFixture", std::slice::from_ref(&field))];
            let record = RowRecord {
                key: ROOT.to_vec(),
                value: Value::Record(vec![value]),
            };
            if both(&single, vec![record], ample)?.is_err() {
                refused.push(field.name.clone());
            }
        }
        assert!(refused.is_empty(), "{refused:?}");
        let rows = vec![row(ROOT, "first"), row(ROOT, "second"), row(ROOT, "first")];
        let written = both(&descriptions, rows, ample)?;
        assert!(written.is_ok(), "{written:?}");
        assert!(both(&descriptions, Vec::new(), ample)?.is_ok());
        Ok(())
    }

    /// Refusals keep the standard category, cause and charges: a shape mismatch, an unknown root, a non-canonical
    /// field, each remaining value kind in place of text, and a write that exhausts its allowance.
    #[test]
    fn owned_rows_refuse_as_the_standard_writer() -> Result<(), String> {
        let descriptions = vec![model_description(ROOT, "OwnedRowsFixture", &fields())];
        let replaced = |index: usize, field: ValueField| {
            let mut record = row(ROOT, "replaced");
            if let Value::Record(values) = &mut record.value {
                values[index] = field;
            }
            record
        };
        let mismatched = replaced(3, required_value(b"signed", text("not a number")));
        assert!(both(&descriptions, vec![mismatched], ample)?.is_err());
        assert!(both(&descriptions, vec![row(b"other_\0", "unknown root")], ample)?.is_err());
        both(&descriptions, vec![replaced(2, field_value(b"flag__", Value::Boolean(true), false))], ample)?;
        let others = [
            Value::Float(64, 1.5f64.to_bits().to_be_bytes().to_vec()),
            Value::Decimal(12_345, 2),
            Value::Withheld,
            Value::Set(vec![text("s")]),
            Value::Map(vec![MapEntry {
                key: text("k"),
                value: text("v"),
            }]),
            Value::Enum(
                b"variant".to_vec(),
                vec![ValueField {
                    identity: b"payload".to_vec(),
                    canonical: true,
                    absent: AbsentPolicy::Empty,
                    value: Value::List(Vec::new()),
                }],
            ),
            Value::Reference(b"target".to_vec(), b"identity".to_vec()),
        ];
        let single = [model_description(
            ROOT,
            "OneFieldFixture",
            &[ModelField::new(b"value_", "value", "string")],
        )];
        for other in others {
            let mut absent = required_value(b"absent", Value::NoneValue);
            absent.absent = AbsentPolicy::NoneValue;
            let mut record = replaced(6, absent);
            if let Value::Record(values) = &mut record.value {
                values[0].value = other.clone();
            }
            assert!(both(&descriptions, vec![record], ample)?.is_err());
            let alone = RowRecord {
                key: ROOT.to_vec(),
                value: Value::Record(vec![required_value(b"value_", other)]),
            };
            assert!(both(&single, vec![alone], ample)?.is_err());
        }
        let small = || create_budget(64, 1 << 20, 64).map_err(|error| crumb_message(&error));
        let refused = both(&descriptions, vec![row(ROOT, "small allowance")], small)?;
        assert!(refused.as_ref().is_err_and(|error| error.contains("limit")), "{refused:?}");
        Ok(())
    }

    /// Read one envelope through the standard reader and through `admit_rows_view`, and return the owned result once
    /// both agree on every record, the description dictionary and the allowance left.
    fn read_both(
        descriptions: &Vec<Description>,
        encoded: &[u8],
        allowance: impl Fn() -> Result<Budget, String>,
    ) -> Result<Result<Vec<u8>, String>, String> {
        let owner = mapped_bytes(&encoded.to_vec())?;
        let view = complete_view(&owner).ok_or("fixture has no complete view")?;
        let mut standard_budget = allowance()?;
        let mut owned_budget = allowance()?;
        let registry = empty_registry(&mut standard_budget).map_err(|error| crumb_message(&error))?;
        let standard = read_rows(&view, descriptions, &registry, false, &mut standard_budget)
            .map_err(|error| binary_message(&error));
        let owned = admit_rows_view(&view, descriptions, 1 << 24, &mut owned_budget);
        assert_eq!(codec_allowance(&owned_budget), codec_allowance(&standard_budget));
        let materialize = |rows: Result<RowSet, String>, budget: &mut Budget| {
            rows.and_then(|rows| {
                let dictionary = row_descriptions(&rows, budget).map_err(|error| binary_message(&error))?;
                let records = (0..row_count(&rows))
                    .map(|index| read_record_at(&rows, index, budget).map_err(|error| binary_message(&error)))
                    .collect::<Result<Vec<_>, String>>()?;
                // Records compare by their encoding under the same descriptions.
                let keys: Vec<Vec<u8>> = records.iter().map(|record| record.key.clone()).collect();
                let mut writing = ample()?;
                let registry = empty_registry(&mut writing).map_err(|error| crumb_message(&error))?;
                let set = encoded_descriptions(descriptions)?;
                let written = write_owned_rows(&set, records, &registry, &mut writing)?;
                Ok((dictionary, keys, written))
            })
        };
        let standard = materialize(standard, &mut standard_budget);
        let owned = materialize(owned, &mut owned_budget);
        assert_eq!(owned, standard);
        assert_eq!(codec_allowance(&owned_budget), codec_allowance(&standard_budget));
        Ok(owned.map(|(_, _, written)| written))
    }

    /// Admission keeps the standard reader's records, dictionary, charges and refusals: an intact envelope, a damaged
    /// byte, a truncated envelope, trailing bytes, a missing supplied description and a small allowance.
    #[test]
    fn admitted_rows_match_the_standard_reader() -> Result<(), String> {
        let descriptions = vec![model_description(ROOT, "OwnedRowsFixture", &fields())];
        let rows = vec![row(ROOT, "first"), row(ROOT, "second")];
        let encoded = both(&descriptions, rows, ample)?.map_err(|error| format!("fixture: {error}"))?;
        assert_eq!(read_both(&descriptions, &encoded, ample)?, Ok(encoded.clone()));
        let mut damaged = encoded.clone();
        let middle = damaged.len() / 2;
        damaged[middle] ^= 0x5a;
        read_both(&descriptions, &damaged, ample)?;
        assert!(read_both(&descriptions, &encoded[..encoded.len() - 3], ample)?.is_err());
        let mut trailing = encoded.clone();
        trailing.extend_from_slice(&encoded);
        assert!(read_both(&descriptions, &trailing, ample)?.is_err());
        let other = vec![model_description(b"other_\0", "OtherFixture", &fields())];
        assert!(read_both(&other, &encoded, ample)?.is_err());
        let small = || create_budget(64, 1 << 20, 64).map_err(|error| crumb_message(&error));
        assert!(read_both(&descriptions, &encoded, small)?.is_err());
        Ok(())
    }
}
