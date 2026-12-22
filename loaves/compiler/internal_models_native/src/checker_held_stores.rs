//! Typed value-held dependency rows. Graph anchors and declaration handles are rebound by the body-record owner.

use super::{CheckedHeldStore, CodecFault, MAX_FIELDS};
use crate::crumb_rows::{ModelField, decode_rows, encode_rows, model_description, required_value};
use crate::record_scope::MAX_CHECKER_ROW_BYTES;
use internal_models_bindings::IntegerValue;
use internal_models_bindings::{Description, RowRecord, Value};
use std::sync::LazyLock;

const SELECTOR: &[u8] = b"chkhdl\0";

/// Each event owns one typed row; empty holdings have no nested frame or dependency on an atom dictionary.
static DESCRIPTION: LazyLock<Description> = LazyLock::new(|| {
    model_description(
        SELECTOR,
        "incan.checker-held-store/1",
        &[
            ModelField::new(b"graph_", "graph", "string"),
            ModelField::new(b"holder", "holder", "string"),
            ModelField::new(b"loans_", "loans", "list<u32>"),
            ModelField::new(b"node__", "node", "u32"),
            ModelField::new(b"replac", "replaces", "boolean"),
            ModelField::new(b"source", "sources", "list<string>"),
        ],
    )
});

/// Bound store counts and require unique, ordered graph events, loans and contributing declarations.
pub(super) fn validate(stores: &[CheckedHeldStore]) -> Result<(), CodecFault> {
    if stores.len() > MAX_FIELDS {
        return Err(CodecFault::Limit);
    }
    let mut previous = None;
    for store in stores {
        let key = (store.graph.as_str(), store.node);
        if store.graph.is_empty()
            || store.holder.is_empty()
            || previous.is_some_and(|previous| previous >= key)
            || store.loans.len() > MAX_FIELDS
            || store.sources.len() > MAX_FIELDS
            || store.loans.windows(2).any(|pair| pair[0] >= pair[1])
            || store.sources.windows(2).any(|pair| pair[0] >= pair[1])
            || store.sources.iter().any(String::is_empty)
        {
            return Err(CodecFault::Malformed);
        }
        previous = Some(key);
    }
    Ok(())
}

/// Encode only typed store fields; no loan fact enters the generic checker atom directory.
pub(super) fn encode(stores: &[CheckedHeldStore]) -> Result<Vec<u8>, CodecFault> {
    if stores.is_empty() {
        return Ok(Vec::new());
    }
    let rows = stores.iter().map(|store| RowRecord {
        key: SELECTOR.to_vec(),
        value: Value::Record(vec![
            required_value(b"graph_", Value::Text(store.graph.clone())),
            required_value(b"holder", Value::Text(store.holder.clone())),
            required_value(
                b"loans_",
                Value::List(store.loans.iter().copied().map(unsigned).collect()),
            ),
            required_value(b"node__", unsigned(store.node)),
            required_value(b"replac", Value::Boolean(store.replaces)),
            required_value(
                b"source",
                Value::List(store.sources.iter().cloned().map(Value::Text).collect()),
            ),
        ]),
    });
    encode_rows(&DESCRIPTION, rows.collect(), MAX_CHECKER_ROW_BYTES).map_err(CodecFault::Encoding)
}

/// Admit the sole current typed model and bound its event fields before the enclosing record validates their order.
pub(super) fn decode(encoded: &[u8]) -> Result<Vec<CheckedHeldStore>, CodecFault> {
    if encoded.is_empty() {
        return Ok(Vec::new());
    }
    let rows =
        decode_rows(encoded, &vec![DESCRIPTION.clone()], MAX_CHECKER_ROW_BYTES).map_err(|_| CodecFault::Malformed)?;
    if rows.is_empty() || rows.len() > MAX_FIELDS {
        return Err(CodecFault::Malformed);
    }
    let mut stores = Vec::with_capacity(rows.len());
    for row in rows {
        let Value::Record(fields) = row.value else {
            return Err(CodecFault::Malformed);
        };
        let [graph, holder, loans, node, replaces, sources]: [_; 6] =
            fields.try_into().map_err(|_| CodecFault::Malformed)?;
        let Value::List(loans) = loans.value else {
            return Err(CodecFault::Malformed);
        };
        let Value::List(sources) = sources.value else {
            return Err(CodecFault::Malformed);
        };
        let Value::Boolean(replaces) = replaces.value else {
            return Err(CodecFault::Malformed);
        };
        let store = CheckedHeldStore {
            graph: text(graph.value)?,
            holder: text(holder.value)?,
            node: number(node.value)?,
            replaces,
            loans: loans.into_iter().map(number).collect::<Result<_, _>>()?,
            sources: sources.into_iter().map(text).collect::<Result<_, _>>()?,
        };
        if row.key != SELECTOR {
            return Err(CodecFault::Malformed);
        }
        stores.push(store);
    }
    Ok(stores)
}

/// Move an admitted text value out of its row without copying its payload.
fn text(value: Value) -> Result<String, CodecFault> {
    match value {
        Value::Text(value) => Ok(value),
        _ => Err(CodecFault::Malformed),
    }
}

/// Store event and loan ordinals in the explicit u32 domain.
fn unsigned(value: u32) -> Value {
    Value::Integer(IntegerValue::Unsigned(u128::from(value)))
}

/// Refuse signed or out-of-range ordinals rather than truncating an admitted value.
fn number(value: Value) -> Result<u32, CodecFault> {
    match value {
        Value::Integer(IntegerValue::Unsigned(value)) => u32::try_from(value).map_err(|_| CodecFault::Malformed),
        _ => Err(CodecFault::Malformed),
    }
}
