//! Unframe a checked owner without decoding its independently reusable checking records.

use super::{
    CheckerFields, CodecFault, GRAPH_BODY_SELECTOR, GRAPH_CHECKING_SELECTOR, GraphBodyValue, MAX_CHECKER_ROW_BYTES,
    checked_pair, decode_graph_row, decode_rows, decoded_checker_fields, graph_body_description,
    graph_checking_description,
};
use CodecFault::Malformed;
use internal_models_bindings::Value;

/// Read exactly one bounded transport's typed fields. This admits framing only: callers must authenticate the checking
/// pair through `graph_body_checker_fields` or an exact retained pair before consuming its executable frame.
pub fn graph_body_input(encoded: &[u8]) -> Result<GraphBodyValue, CodecFault> {
    if let Ok(mut rows) = decode_rows(encoded, &vec![graph_body_description()], MAX_CHECKER_ROW_BYTES) {
        if rows.len() != 1 {
            return Err(Malformed);
        }
        let row = rows.pop().ok_or(Malformed)?;
        if row.key != GRAPH_BODY_SELECTOR {
            return Err(Malformed);
        }
        let Value::Record(fields) = row.value else {
            return Err(Malformed);
        };
        if fields.len() != 5 {
            return Err(Malformed);
        }
        let mut fields = fields.into_iter();
        let body_ir = binary(fields.next().ok_or(Malformed)?.value)?;
        let r#final = binary(fields.next().ok_or(Malformed)?.value)?;
        let identity = text(fields.next().ok_or(Malformed)?.value)?;
        let item = binary(fields.next().ok_or(Malformed)?.value)?;
        let local = binary(fields.next().ok_or(Malformed)?.value)?;
        if identity.is_empty() || body_ir.is_empty() {
            return Err(Malformed);
        }
        return Ok(GraphBodyValue {
            identity,
            local,
            r#final,
            body_ir,
            item,
        });
    }
    let fields =
        decode_graph_row(encoded, GRAPH_CHECKING_SELECTOR, &graph_checking_description(), 3).map_err(|_| Malformed)?;
    let mut fields = fields.into_iter();
    let r#final = binary(fields.next().ok_or(Malformed)?.value)?;
    let identity = text(fields.next().ok_or(Malformed)?.value)?;
    let local = binary(fields.next().ok_or(Malformed)?.value)?;
    if identity.is_empty() {
        return Err(Malformed);
    }
    Ok(GraphBodyValue {
        identity,
        local,
        r#final,
        body_ir: Vec::new(),
        item: Vec::new(),
    })
}

/// Authenticate the pair's exact owner, current profile, local/final families and shared semantic root, then project
/// its native fields. The executable transport does not participate in this checking identity.
pub fn graph_body_checker_fields(value: &GraphBodyValue) -> Result<(CheckerFields, CheckerFields), CodecFault> {
    let [local, settled] = checked_pair(&value.identity, &value.local, &value.r#final)?;
    Ok((decoded_checker_fields(&local), decoded_checker_fields(&settled)))
}

/// Move one typed byte field out of its transport without copying the payload.
fn binary(value: Value) -> Result<Vec<u8>, CodecFault> {
    match value {
        Value::Binary(bytes) => Ok(bytes),
        _ => Err(Malformed),
    }
}

/// Move one typed identity field out of its transport without copying it.
fn text(value: Value) -> Result<String, CodecFault> {
    match value {
        Value::Text(text) => Ok(text),
        _ => Err(Malformed),
    }
}
