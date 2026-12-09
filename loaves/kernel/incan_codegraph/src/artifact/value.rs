//! Adapt the tagged graph projection to Crumb's metadata values, interning field names in the graph directory.

use std::collections::BTreeMap;

use serde_json::Value;

use super::super::GraphArtifactError;
use super::Meta;

/// Lower a projected graph value into the ordinary Crumb value grammar without preserving a second wire codec.
pub(super) fn project(value: Value, names: &mut BTreeMap<String, u32>) -> Result<Meta, GraphArtifactError> {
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
        Value::Array(values) => Meta::List(
            values
                .into_iter()
                .map(|value| project(value, names))
                .collect::<Result<_, _>>()?,
        ),
        Value::Object(values) => {
            let mut fields = Vec::with_capacity(values.len());
            for (name, value) in values {
                let next = u32::try_from(names.len()).map_err(|_| malformed("too many graph field names"))?;
                let index = *names.entry(name).or_insert(next);
                fields.push(Meta::List(vec![
                    Meta::Integer(i128::from(index)),
                    project(value, names)?,
                ]));
            }
            Meta::Map(vec![("fields".to_owned(), Meta::List(fields))])
        }
    })
}

/// Restore the graph's inspection projection from Crumb values with independently verified field names.
pub(super) fn restore(value: Meta, names: &[String]) -> Result<Value, GraphArtifactError> {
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
        Meta::List(values) => Value::Array(
            values
                .into_iter()
                .map(|value| restore(value, names))
                .collect::<Result<_, _>>()?,
        ),
        Meta::Map(entries) => restore_object(entries, names)?,
    })
}

/// Resolve each field slot against the directory without letting repeated slots overwrite another value.
fn restore_object(entries: Vec<(String, Meta)>, names: &[String]) -> Result<Value, GraphArtifactError> {
    let Ok([(kind, Meta::List(fields))]) = <[_; 1]>::try_from(entries) else {
        return Err(malformed("invalid graph object"));
    };
    if kind != "fields" {
        return Err(malformed("invalid graph object field list"));
    }
    let mut object = serde_json::Map::new();
    for field in fields {
        let Meta::List(pair) = field else {
            return Err(malformed("invalid graph field"));
        };
        let Ok([Meta::Integer(index), value]) = <[_; 2]>::try_from(pair) else {
            return Err(malformed("invalid graph field slot"));
        };
        let name = usize::try_from(index)
            .ok()
            .and_then(|index| names.get(index))
            .ok_or_else(|| malformed("unknown graph field slot"))?;
        if object.insert(name.clone(), restore(value, names)?).is_some() {
            return Err(malformed("duplicate graph field"));
        }
    }
    Ok(Value::Object(object))
}

/// Identify an invalid graph value at the persisted artifact boundary.
fn malformed(reason: &str) -> GraphArtifactError {
    GraphArtifactError::Malformed(reason.into())
}
