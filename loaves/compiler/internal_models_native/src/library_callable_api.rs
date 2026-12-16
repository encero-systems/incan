//! Typed library records for type-directed callable tooling.

use std::sync::LazyLock;

use internal_models_bindings::{Description, IntegerValue, Projection, Value, description_hash, value_hash};
use serde::{Deserialize, Serialize};

use crate::crumb_rows::{ModelField, model_description, required_value};
use crate::graph_crumb_fields::{decode_graph_row, encode_graph_row, items, text, tuple_items};

pub(crate) const MODEL: &str = "compiler.library.callable-api/1";
const SELECTOR: &[u8] = b"callap\0";
const POSITION: &[u8] = b"positn";
const ANCHOR: &[u8] = b"anchor";
const TOKENS: &[u8] = b"tokens";
const MAPPINGS: &[u8] = b"retmap";
const SOURCE: &[u8] = b"source";
const EMITTED: &[u8] = b"emitnm";

/// One checked return mapping from a source-declared exact type bound.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReturnMapping {
    /// Source type parameter that selects this overload.
    pub parameter: String,
    /// Authored exact bound spelling, retained for API display.
    pub source: String,
    /// Checked type the bound admits.
    pub input_type: String,
    /// Checked result of this overload.
    pub return_type: String,
}

/// Tooling facts owned by one declaration. The checked signature remains the authority for dispatch.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CallableApiExport {
    /// Names of the checked parameters whose direct type is a type token.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub type_token_parameters: Vec<String>,
    /// Declared exact type bounds and their checked results.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub return_mappings: Vec<ReturnMapping>,
    /// Callable name observed by decorators, including when an overload has a separate linker name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_callable_name: Option<String>,
    /// Backend symbol for the decorated implementation, when it has a generated name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emitted_name: Option<String>,
}

impl CallableApiExport {
    /// Omit the tooling extension on declarations that contribute no facts.
    pub fn is_empty(&self) -> bool {
        self.type_token_parameters.is_empty()
            && self.return_mappings.is_empty()
            && self.source_callable_name.is_none()
            && self.emitted_name.is_none()
    }
}

/// The reference model is shared by the archive directory and selected declaration row.
static DESCRIPTION: LazyLock<Description> = LazyLock::new(|| {
    model_description(
        SELECTOR,
        MODEL,
        &[
            ModelField::new(POSITION, "position", "u64"),
            ModelField::new(ANCHOR, "anchor", "string"),
            ModelField::new(TOKENS, "type_token_parameters", "list<string>"),
            ModelField::new(MAPPINGS, "return_mappings", "list<tuple<string,string,string,string>>"),
            ModelField::new(SOURCE, "source_callable_name", "option<string>"),
            ModelField::new(EMITTED, "emitted_name", "option<string>"),
        ],
    )
});
static SCHEMA: LazyLock<Result<Vec<u8>, String>> = LazyLock::new(|| {
    description_hash(
        &DESCRIPTION.metadata,
        &mut crate::crumb_rows::operation_budget(0)?,
        false,
    )
    .map(|hash| hash.digest)
    .map_err(|error| internal_models_bindings::crumb_message(&error))
});

/// Return the schema hash used by the typed archive family.
pub fn callable_api_schema_hash() -> Result<&'static [u8], String> {
    SCHEMA.as_ref().map(Vec::as_slice).map_err(Clone::clone)
}

/// Return the reference selector used by the typed archive family.
pub fn callable_api_schema_selector() -> &'static [u8] {
    SELECTOR
}

/// Admit the declared schema before opening any fields.
fn fields(encoded: &[u8]) -> Result<Vec<internal_models_bindings::ValueField>, String> {
    let encoded = encoded
        .strip_prefix(callable_api_schema_hash()?)
        .ok_or("invalid callable API schema")?;
    decode_graph_row(encoded, SELECTOR, &DESCRIPTION, 6)
}

/// Bind the typed model and value in record-content receipts.
pub fn callable_api_hash(encoded: &[u8]) -> Result<(&'static [u8], Vec<u8>), String> {
    let hash = value_hash(
        Value::Record(fields(encoded)?),
        &Projection::Object,
        &mut crate::crumb_rows::operation_budget(0)?,
        false,
    )
    .map_err(|error| internal_models_bindings::crumb_message(&error))?;
    Ok((callable_api_schema_hash()?, hash.digest))
}

/// Encode the new fields separately from legacy generic declaration records.
pub fn encode_callable_api(position: usize, anchor: &str, facts: &CallableApiExport) -> Result<Vec<u8>, String> {
    let token_names = facts.type_token_parameters.iter().cloned().map(Value::Text).collect();
    let mappings = facts
        .return_mappings
        .iter()
        .map(|mapping| {
            Value::Tuple(vec![
                Value::Text(mapping.parameter.clone()),
                Value::Text(mapping.source.clone()),
                Value::Text(mapping.input_type.clone()),
                Value::Text(mapping.return_type.clone()),
            ])
        })
        .collect();
    let optional = |value: &Option<String>| {
        value
            .as_ref()
            .map_or(Value::NoneValue, |text| Value::Some(vec![Value::Text(text.clone())]))
    };
    let position = u64::try_from(position).map_err(|error| error.to_string())?;
    let mut encoded = callable_api_schema_hash()?.to_vec();
    encoded.extend(encode_graph_row(
        SELECTOR,
        &DESCRIPTION,
        vec![
            required_value(POSITION, Value::Integer(IntegerValue::Unsigned(u128::from(position)))),
            required_value(ANCHOR, Value::Text(anchor.to_owned())),
            required_value(TOKENS, Value::List(token_names)),
            required_value(MAPPINGS, Value::List(mappings)),
            required_value(SOURCE, optional(&facts.source_callable_name)),
            required_value(EMITTED, optional(&facts.emitted_name)),
        ],
    )?);
    Ok(encoded)
}

/// Decode one admitted declaration's tooling record and the anchor it extends.
pub fn decode_callable_api(encoded: &[u8]) -> Result<(usize, String, CallableApiExport), String> {
    let fields = fields(encoded)?;
    let field = |key: &[u8]| {
        fields
            .iter()
            .find(|field| field.identity == key)
            .map(|field| &field.value)
            .ok_or("missing callable API field")
    };
    let type_token_parameters = items(field(TOKENS)?)?.iter().map(text).collect::<Result<_, _>>()?;
    let return_mappings = items(field(MAPPINGS)?)?
        .iter()
        .map(|value| {
            let row = tuple_items(value, 4)?;
            Ok(ReturnMapping {
                parameter: text(&row[0])?,
                source: text(&row[1])?,
                input_type: text(&row[2])?,
                return_type: text(&row[3])?,
            })
        })
        .collect::<Result<_, String>>()?;
    let optional = |key| match field(key)? {
        Value::NoneValue => Ok(None),
        Value::Some(values) => {
            let [value] = values.as_slice() else {
                return Err("invalid optional callable name".to_owned());
            };
            text(value).map(Some)
        }
        _ => Err("expected optional callable name".to_owned()),
    };
    let Value::Integer(IntegerValue::Unsigned(position)) = field(POSITION)? else {
        return Err("invalid callable API position".to_owned());
    };
    Ok((
        usize::try_from(*position).map_err(|error| error.to_string())?,
        text(field(ANCHOR)?)?,
        CallableApiExport {
            type_token_parameters,
            return_mappings,
            source_callable_name: optional(SOURCE)?,
            emitted_name: optional(EMITTED)?,
        },
    ))
}
