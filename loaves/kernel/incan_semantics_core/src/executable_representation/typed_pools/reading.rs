//! Expand only the selected typed record, bounding shared-graph expansion before allocating domain owners.

use incan_crumb_codec::crumb::hash::{Node, Value};
use incan_crumb_codec::crumb::rows::Meta;

use super::super::{ExecutableRepresentationError, malformed};
use super::schema::{Field, Models};
use super::{Opened, read_slot, root_type};

struct Expansion<'a> {
    record: &'a Opened<'a>,
    models: &'static Models,
    remaining_values: usize,
    remaining_bytes: usize,
}

impl Opened<'_> {
    /// Expand the one independently selected record, preserving the previous table's amplification bounds.
    pub(super) fn expand(&self) -> Result<Meta, ExecutableRepresentationError> {
        Expansion {
            record: self,
            models: super::schema::models()?,
            remaining_values: 16_777_216,
            remaining_bytes: 1_073_741_824,
        }
        .value(&root_type(self.kind)?, self.root, 0)
    }
}

impl Expansion<'_> {
    /// Follow a checked field into its declared pool; unknown slots and cyclic graphs fail within the same budget.
    fn value(&mut self, storage: &str, slot: u32, depth: usize) -> Result<Meta, ExecutableRepresentationError> {
        if depth >= 512 || self.remaining_values == 0 {
            return Err(malformed("checked value exceeds expanded depth or member budget"));
        }
        self.remaining_values -= 1;
        let values = self
            .record
            .pools
            .get(storage)
            .ok_or_else(|| malformed(format!("missing selected checked pool {storage}")))?;
        let slot = usize::try_from(slot).map_err(|error| malformed(error.to_string()))?;
        let value = values
            .get(slot)
            .ok_or_else(|| malformed(format!("invalid slot in checked pool {storage}")))?;
        let models = self.models;
        let shape = models
            .storage
            .get(storage)
            .ok_or_else(|| malformed("missing checked storage model"))?;
        match &shape.node {
            Node::Scalar(name) => self.scalar(name, value),
            Node::Container(kind, _) => self.container(kind, &shape.arguments, value, depth),
            Node::Nominal(kind, _, _) => {
                let nominal = models
                    .nominal
                    .get(storage)
                    .ok_or_else(|| malformed("missing checked nominal model"))?;
                if kind == "record" {
                    let Value::Record(fields) = value else {
                        return Err(malformed("checked record pool has another value kind"));
                    };
                    return self.fields(&nominal.fields, nominal.tuple, fields, depth);
                }
                let Value::Enum(identity, fields) = value else {
                    return Err(malformed("checked enum pool has another value kind"));
                };
                let name = nominal
                    .by_identity
                    .get(identity)
                    .ok_or_else(|| malformed("unknown checked alternative identity"))?;
                let variant = nominal
                    .variants
                    .get(name)
                    .ok_or_else(|| malformed("missing checked alternative"))?;
                let payload = self.fields(&variant.fields, variant.tuple, fields, depth)?;
                self.bytes(variant.name.len())?;
                Ok(Meta::List(vec![Meta::Text(variant.name.clone()), payload]))
            }
            _ => Err(malformed("unsupported selected checked type")),
        }
    }

    /// Restore the declared structural constructor and follow each child once per resulting domain owner.
    fn container(
        &mut self,
        kind: &str,
        arguments: &[String],
        value: &Value,
        depth: usize,
    ) -> Result<Meta, ExecutableRepresentationError> {
        let child =
            |reader: &mut Self, storage: &str, value: &Value| reader.value(storage, read_slot(value)?, depth + 1);
        match (kind, arguments, value) {
            ("option", [_], Value::Absent) => Ok(Meta::Null),
            ("option", [argument], Value::Some(value)) => Ok(Meta::List(vec![child(self, argument, value)?])),
            ("list" | "set", [argument], Value::List(items) | Value::Set(items)) => items
                .iter()
                .map(|value| child(self, argument, value))
                .collect::<Result<Vec<_>, _>>()
                .map(Meta::List),
            ("tuple", arguments, Value::Tuple(items)) if arguments.len() == items.len() => arguments
                .iter()
                .zip(items)
                .map(|(storage, value)| child(self, storage, value))
                .collect::<Result<Vec<_>, _>>()
                .map(Meta::List),
            ("map", [key, value], Value::Map(items)) => items
                .iter()
                .map(|(left, right)| Ok(Meta::List(vec![child(self, key, left)?, child(self, value, right)?])))
                .collect::<Result<Vec<_>, _>>()
                .map(Meta::List),
            _ => Err(malformed("checked pool constructor differs from its declared type")),
        }
    }

    /// Restore the serde boundary's field layout from fixed selectors; serialized values contain no field names.
    fn fields(
        &mut self,
        shape: &[Field],
        tuple: bool,
        fields: &[incan_crumb_codec::crumb::hash::Field],
        depth: usize,
    ) -> Result<Meta, ExecutableRepresentationError> {
        if shape.len() != fields.len() {
            return Err(malformed("checked nominal field count differs from its model"));
        }
        let mut values = Vec::with_capacity(shape.len());
        for field in shape {
            let value = fields
                .iter()
                .find(|value| value.identity == field.identity)
                .ok_or_else(|| malformed("checked nominal field is missing"))?;
            values.push(self.value(&field.storage, read_slot(&value.value)?, depth + 1)?);
        }
        if tuple {
            if values.len() == 1 {
                return values.pop().ok_or_else(|| malformed("checked newtype has no value"));
            }
            return Ok(Meta::List(values));
        }
        if fields.is_empty() {
            return Ok(Meta::Null);
        }
        shape
            .iter()
            .zip(values)
            .map(|(field, value)| {
                self.bytes(field.name.len())?;
                Ok((field.name.clone(), value))
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Meta::Map)
    }

    /// Copy scalar payloads into their one restored native owner, charging the exact bytes before allocating.
    fn scalar(&mut self, storage: &str, value: &Value) -> Result<Meta, ExecutableRepresentationError> {
        Ok(match value {
            Value::Boolean(value) => Meta::Boolean(*value),
            Value::Integer(false, value) => match i128::try_from(*value) {
                Ok(value) => Meta::Integer(value),
                Err(_) if storage == "u128" => {
                    self.bytes(16)?;
                    Meta::Binary(value.to_le_bytes().to_vec())
                }
                Err(_) => return Err(malformed("checked integer exceeds its logical domain")),
            },
            Value::Integer(true, value) => Meta::Integer(if *value == (1_u128 << 127) {
                i128::MIN
            } else {
                -i128::try_from(*value).map_err(|error| malformed(error.to_string()))?
            }),
            Value::Text(value) => {
                self.bytes(value.len())?;
                Meta::Text(value.clone())
            }
            Value::Binary(value) => {
                self.bytes(value.as_ref().len())?;
                Meta::Binary(value.as_ref().to_vec())
            }
            Value::Float(value) => {
                self.bytes(value.len())?;
                let mut bits = value.clone();
                bits.reverse();
                Meta::Binary(bits)
            }
            _ => return Err(malformed("checked scalar pool has another value kind")),
        })
    }

    /// A compact shared graph cannot expand beyond the former executable publication byte allowance.
    fn bytes(&mut self, count: usize) -> Result<(), ExecutableRepresentationError> {
        self.remaining_bytes = self
            .remaining_bytes
            .checked_sub(count)
            .ok_or_else(|| malformed("checked value exceeds expanded byte budget"))?;
        Ok(())
    }
}

/// Select an existing primitive pool for the fixed scalar-boundary test.
#[cfg(test)]
pub(super) fn scalar_fixture(record: &Opened<'_>, storage: &str) -> Result<Meta, ExecutableRepresentationError> {
    Expansion {
        record,
        models: super::schema::models()?,
        remaining_values: 16_777_216,
        remaining_bytes: 1_073_741_824,
    }
    .value(storage, record.root, 0)
}
