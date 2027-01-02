//! Plan wire rows and compiler graph rows.

use super::{MAX_RECORD_BYTES, Schema, Wire, WireField, admit_row, record_length, write_row};

/// Write one plan-profile row under its root selector, refusing a row past the record byte limit.
pub(crate) fn write_wire(key: &[u8], schema: &Schema, value: Wire) -> Result<Vec<u8>, String> {
    write_wire_within(key, schema, value, None)
}

/// Write one plan-profile row, with `bytes` as the writer's byte allowance when it is set instead of one sized by the
/// value; a refusal names the sizes it met.
pub(crate) fn write_wire_within(
    key: &[u8],
    schema: &Schema,
    value: Wire,
    bytes: Option<i64>,
) -> Result<Vec<u8>, String> {
    let encoded = write_row(schema, key, value, bytes)?;
    if record_length(encoded.len()) > MAX_RECORD_BYTES {
        return Err(format!(
            "native plan wire exceeds its byte limit ({} bytes written, limit {MAX_RECORD_BYTES})",
            encoded.len()
        ));
    }
    Ok(encoded)
}

/// Authenticate every reachable schema and the sole root selector before interpreting the native payload.
pub(crate) fn read_wire(encoded: &[u8], key: &[u8], schema: &Schema) -> Result<Wire, String> {
    let (row, dictionary) = admit_row(encoded, schema, MAX_RECORD_BYTES)?;
    if row.records() != 1 || dictionary.entries != schema.len() {
        return Err("native plan wire requires one row and its exact declaration closure".to_owned());
    }
    if dictionary.inline {
        return Err("native plan wire requires referenced compiler schemas".to_owned());
    }
    let (selector, value) = row.read_root()?;
    if selector != key {
        return Err("unexpected native plan root selector".to_owned());
    }
    Ok(value)
}

/// Serialize exactly one typed compiler graph record, as `graph_crumb_fields.encode_graph_row` does.
pub(crate) fn encode_graph_row(key: &[u8], schema: &Schema, fields: Vec<WireField>) -> Result<Vec<u8>, String> {
    let encoded = write_row(schema, key, Wire::Record(fields), None)?;
    if record_length(encoded.len()) > MAX_RECORD_BYTES {
        return Err(format!(
            "encoded Crumb rows need {} bytes, limit {MAX_RECORD_BYTES}",
            encoded.len()
        ));
    }
    Ok(encoded)
}

/// Require exactly the expected graph row, selector and field count before any domain projection.
pub(crate) fn decode_graph_row(
    encoded: &[u8],
    key: &[u8],
    schema: &Schema,
    count: usize,
) -> Result<Vec<WireField>, String> {
    let (row, dictionary) = admit_row(encoded, schema, MAX_RECORD_BYTES)?;
    if row.records() != 1 || dictionary.entries != 1 {
        return Err("unexpected compiler graph Crumb row".to_owned());
    }
    if dictionary.inline {
        return Err("unexpected inline compiler graph description".to_owned());
    }
    let (selector, value) = row.read_root()?;
    if selector != key {
        return Err("unexpected compiler graph Crumb row".to_owned());
    }
    match value {
        Wire::Record(fields) if fields.len() == count => Ok(fields),
        Wire::Record(_) => Err("compiler graph Crumb row has the wrong field count".to_owned()),
        _ => Err("expected compiler graph Crumb record".to_owned()),
    }
}
