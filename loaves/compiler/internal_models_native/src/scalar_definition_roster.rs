//! Typed directory of the scalar definition events published for one native report.

use internal_models_bindings::{Description, Value};

use crate::crumb_rows::{ModelField, model_description, required_value};
use crate::graph_crumb_fields::{decode_graph_row, encode_graph_row, items_value, text_value};

/// The file adjoining the scalar events in their request-owned report.
pub const SCALAR_DEFINITION_ROSTER: &str = "scalar-definitions.crumb";

const ROSTER: &[u8] = b"defidx\x00";
const FUNCTIONS: &[u8] = b"funcs_";
const KEYS: &[u8] = b"keys__";

/// The expected native function and exact key of its scalar event.
#[derive(Debug, PartialEq, Eq)]
pub struct ScalarDefinition {
    /// Native function witnessed by the event at this position.
    pub function: String,
    /// Hexadecimal product-input key that also addresses the event file.
    pub key: String,
}

/// Declare the two position-aligned fields of the scalar definition directory.
fn description() -> Description {
    model_description(
        ROSTER,
        "incan.scalar-definition-roster/1",
        &[
            ModelField::new(FUNCTIONS, "functions", "list<string>"),
            ModelField::new(KEYS, "keys", "list<string>"),
        ],
    )
}

/// Encode the finalizer's existing index in its publication order.
pub fn encode_scalar_definition_roster<'a>(
    definitions: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Result<Vec<u8>, String> {
    let (functions, keys) = definitions
        .into_iter()
        .map(|(function, key)| (Value::Text(function.to_owned()), Value::Text(key.to_owned())))
        .unzip();
    encode_graph_row(
        ROSTER,
        &description(),
        vec![
            required_value(FUNCTIONS, Value::List(functions)),
            required_value(KEYS, Value::List(keys)),
        ],
    )
}

/// Admit the witnesses by field identity and validate keys before using them as filesystem names.
pub fn decode_scalar_definition_roster(bytes: &[u8]) -> Result<Vec<ScalarDefinition>, String> {
    let mut functions = None;
    let mut keys = None;
    for field in decode_graph_row(bytes, ROSTER, &description(), 2)? {
        match field.identity.as_slice() {
            FUNCTIONS => functions = Some(items_value(field.value)?),
            KEYS => keys = Some(items_value(field.value)?),
            _ => return Err("unrecognized scalar definition roster field".into()),
        }
    }
    let functions = functions.ok_or("scalar definition roster is missing functions")?;
    let keys = keys.ok_or("scalar definition roster is missing keys")?;
    if functions.len() != keys.len() {
        return Err("scalar definition roster has mismatched function and key counts".into());
    }
    functions
        .into_iter()
        .zip(keys)
        .map(|(function, key)| {
            let function = text_value(function)?;
            let key = text_value(key)?;
            if function.is_empty() || key.len() != 64 || !key.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return Err("scalar definition roster has an invalid function or event key".into());
            }
            Ok(ScalarDefinition { function, key })
        })
        .collect()
}
