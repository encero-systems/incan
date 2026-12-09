//! The independent documentation record of one checked declaration (RFC 179).

use std::sync::LazyLock;

use internal_models_bindings::{
    Description, IntegerValue, Projection, Value, ValueField, description_hash, value_hash,
};

use crate::crumb_rows::{ModelField, model_description, operation_budget, required_value};
use crate::graph_crumb_fields::{decode_graph_row, encode_graph_row};

const ROOT: &[u8] = b"libdoc\0";
const ANCHOR: &[u8] = b"anchor";
const POSITION: &[u8] = b"positn";
const SECTIONS: &[u8] = b"sectns";
const TEXT: &[u8] = b"text__";

static DESCRIPTION: LazyLock<Description> = LazyLock::new(|| {
    model_description(
        ROOT,
        "compiler.library.documentation/1",
        &[
            ModelField::new(ANCHOR, "identity", "string"),
            ModelField::new(POSITION, "position", "u64"),
            ModelField::new(SECTIONS, "checked_sections", "option<string>"),
            ModelField::new(TEXT, "authored_docstring", "option<string>"),
        ],
    )
});
static SCHEMA: LazyLock<Result<Vec<u8>, String>> = LazyLock::new(|| {
    description_hash(&DESCRIPTION.metadata, &mut operation_budget(0)?, false)
        .map(|hash| hash.digest)
        .map_err(|error| internal_models_bindings::crumb_message(&error))
});

/// The exact authored and checked documentation of one API declaration or method.
pub struct LibraryDocumentation {
    /// Checked identity of the documented declaration.
    pub anchor: String,
    /// Position in the checked API's documentable declaration order.
    pub position: usize,
    /// Authored documentation, when present.
    pub text: Option<String>,
    /// The checked section projection used to restore API documentation.
    pub sections: Option<String>,
}

/// Write one documentation record under its full Crumb model description hash.
pub fn encode_library_documentation(value: LibraryDocumentation) -> Result<Vec<u8>, String> {
    let mut encoded = library_documentation_schema_hash()?.to_vec();
    let position = u64::try_from(value.position).map_err(|error| error.to_string())?;
    encoded.extend(encode_graph_row(
        ROOT,
        &DESCRIPTION,
        vec![
            required_value(ANCHOR, Value::Text(value.anchor)),
            required_value(POSITION, Value::Integer(IntegerValue::Unsigned(u128::from(position)))),
            required_value(SECTIONS, optional(value.sections)),
            required_value(TEXT, optional(value.text)),
        ],
    )?);
    Ok(encoded)
}

/// Restore one documentation record, independently of other declarations' documentation.
pub fn decode_library_documentation(data: &[u8], key: &str) -> Result<LibraryDocumentation, String> {
    let values = fields(data, key)?
        .into_iter()
        .map(|field| field.value)
        .collect::<Vec<_>>();
    let Ok(
        [
            Value::Text(anchor),
            Value::Integer(IntegerValue::Unsigned(position)),
            sections,
            text,
        ],
    ) = <[Value; 4]>::try_from(values)
    else {
        return Err("invalid library documentation fields".into());
    };
    Ok(LibraryDocumentation {
        anchor,
        position: usize::try_from(position).map_err(|error| error.to_string())?,
        text: text_option(text)?,
        sections: text_option(sections)?,
    })
}

/// Return the exact admitted documentation fields and model to the COMIC view.
pub fn inspect_library_documentation(
    data: &[u8],
    key: &str,
) -> Result<(Description, internal_models_bindings::RowRecord), String> {
    Ok((
        DESCRIPTION.clone(),
        internal_models_bindings::RowRecord {
            key: ROOT.to_vec(),
            value: Value::Record(fields(data, key)?),
        },
    ))
}

/// Bind the documentation's model and object hash without adding it to the semantic facts digest.
pub fn library_documentation_hash(data: &[u8], key: &str) -> Result<(&'static [u8], Vec<u8>), String> {
    let hash = value_hash(
        Value::Record(fields(data, key)?),
        &Projection::Object,
        &mut operation_budget(0)?,
        false,
    )
    .map_err(|error| internal_models_bindings::crumb_message(&error))?;
    Ok((library_documentation_schema_hash()?, hash.digest))
}

/// Require the full declared schema before decoding the documented identity or its text.
fn fields(data: &[u8], key: &str) -> Result<Vec<ValueField>, String> {
    let expected = library_documentation_schema_hash()?;
    let (actual, data) = data.split_at_checked(expected.len()).ok_or_else(|| {
        format!(
            "truncated schema for record `{key}` (documentation), expected {}",
            crate::hex_text::hexlify(expected)
        )
    })?;
    if actual != expected {
        return Err(format!(
            "unknown schema for record `{key}` (documentation): recorded {}, expected {}",
            crate::hex_text::hexlify(actual),
            crate::hex_text::hexlify(expected)
        ));
    }
    decode_graph_row(data, ROOT, &DESCRIPTION, 4)
}

/// Share the description digest across every documentation value.
pub fn library_documentation_schema_hash() -> Result<&'static [u8], String> {
    SCHEMA.as_ref().map(Vec::as_slice).map_err(Clone::clone)
}

/// Return the selector of the documentation description used in a Crumb reference envelope.
pub fn library_documentation_schema_selector() -> &'static [u8] {
    ROOT
}

/// Represent optional prose while preserving explicit empty strings.
fn optional(value: Option<String>) -> Value {
    value.map_or(Value::NoneValue, |value| Value::Some(vec![Value::Text(value)]))
}

/// Move an admitted optional text field into its documentation projection.
fn text_option(value: Value) -> Result<Option<String>, String> {
    match value {
        Value::NoneValue => Ok(None),
        Value::Some(items) => {
            let Ok([Value::Text(value)]) = <[Value; 1]>::try_from(items) else {
                return Err("invalid optional documentation text".into());
            };
            Ok(Some(value))
        }
        _ => Err("invalid documentation text field".into()),
    }
}
