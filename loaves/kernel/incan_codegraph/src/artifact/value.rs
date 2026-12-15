//! Free-form graph values as Crumb metadata: the few record fields whose schema is itself open, such as a registry
//! key or a C binding's symbol table, keep their structure in Crumb's own metadata value grammar.
//!
//! An object becomes a metadata map under its own field names, which Crumb requires to be identifier-shaped; any other
//! key is refused rather than escaped, since every such object the compiler writes uses fixed field names. A
//! non-integer number becomes its eight little-endian IEEE octets, the only binary value this projection writes.

use serde_json::Value;

use super::super::GraphArtifactError;
use super::Meta;

/// Lower one free-form wire value into Crumb metadata.
pub(super) fn project(value: Value) -> Result<Meta, GraphArtifactError> {
    Ok(match value {
        Value::Null => Meta::Null,
        Value::Bool(value) => Meta::Boolean(value),
        Value::Number(value) => {
            if let Some(value) = value.as_i64() {
                Meta::Integer(i128::from(value))
            } else if let Some(value) = value.as_u64() {
                Meta::Integer(i128::from(value))
            } else {
                let float = value.as_f64().ok_or_else(|| malformed("invalid graph number"))?;
                Meta::Binary(float.to_le_bytes().to_vec())
            }
        }
        Value::String(value) => Meta::Text(value),
        Value::Array(values) => Meta::List(values.into_iter().map(project).collect::<Result<_, _>>()?),
        Value::Object(values) => Meta::Map(
            values
                .into_iter()
                .map(|(name, value)| Ok((name, project(value)?)))
                .collect::<Result<_, GraphArtifactError>>()?,
        ),
    })
}

/// Restore one free-form wire value from Crumb metadata.
pub(super) fn restore(value: Meta) -> Result<Value, GraphArtifactError> {
    Ok(match value {
        Meta::Null => Value::Null,
        Meta::Boolean(value) => Value::Bool(value),
        Meta::Integer(value) => {
            if let Ok(value) = i64::try_from(value) {
                Value::from(value)
            } else {
                Value::from(u64::try_from(value).map_err(|_| malformed("invalid graph integer"))?)
            }
        }
        Meta::Binary(value) => {
            let octets = <[u8; 8]>::try_from(value).map_err(|_| malformed("invalid graph float width"))?;
            Value::Number(
                serde_json::Number::from_f64(f64::from_le_bytes(octets))
                    .ok_or_else(|| malformed("invalid graph float"))?,
            )
        }
        Meta::Text(value) => Value::String(value),
        Meta::Symbol(_) => return Err(malformed("unexpected graph symbol")),
        Meta::List(values) => Value::Array(values.into_iter().map(restore).collect::<Result<_, _>>()?),
        Meta::Map(entries) => {
            let mut object = serde_json::Map::new();
            for (name, value) in entries {
                if object.insert(name, restore(value)?).is_some() {
                    return Err(malformed("duplicate graph field"));
                }
            }
            Value::Object(object)
        }
    })
}

/// Identify an invalid free-form value at the persisted artifact boundary.
fn malformed(reason: &str) -> GraphArtifactError {
    GraphArtifactError::Malformed(reason.into())
}
