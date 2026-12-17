//! Typed named enum payload metadata beside the checked declaration signature.

use internal_models_bindings::{Description, Value};

use crate::crumb_rows::{ModelField, model_description, required_value};
use crate::graph_crumb_fields::{decode_graph_field, encode_graph_row, items, text};

const SHAPE: &[u8] = b"enpnam\0";
const FIELD_NAMES: &[u8] = b"\xe7\x0f\x7e\x40\x9c\x1c";

/// Describe field names ordered first by variant ordinal and then by payload position.
fn description() -> Description {
    model_description(
        SHAPE,
        "incan.library-enum-payload-names/1",
        &[ModelField::new(FIELD_NAMES, "field_names", "list<list<string>>")],
    )
}

/// Encode named payload fields without repeating any checked payload types.
pub fn encode(names: Vec<Vec<String>>) -> Result<Vec<u8>, String> {
    let names = names
        .into_iter()
        .map(|case| Value::List(case.into_iter().map(Value::Text).collect()))
        .collect();
    encode_graph_row(
        SHAPE,
        &description(),
        vec![required_value(FIELD_NAMES, Value::List(names))],
    )
}

/// Restore the checked payload names in their variant and payload positions.
pub fn decode(bytes: &[u8]) -> Result<Vec<Vec<String>>, String> {
    let value = decode_graph_field(bytes, &description(), FIELD_NAMES)?;
    items(&value)?
        .iter()
        .map(|case| items(case)?.iter().map(text).collect())
        .collect()
}
