//! Bind the kernel's transient serde projection to the closed, typed sharing pools.

use std::collections::{BTreeMap, HashMap};

use incan_crumb_codec::crumb::hash::{Binary, Field as ValueField, Node, Value};
use incan_crumb_codec::crumb::rows::Meta;

use super::super::{ExecutableRepresentationError, malformed};
use super::schema::{Field, Models, Storage};

/// One original scalar or edges into the pools dictated by the checked declaration, never arbitrary field names.
#[derive(PartialEq, Eq, Hash)]
pub(super) enum Bound {
    Null,
    Boolean(bool),
    Integer(i128),
    Text(String),
    Binary(Vec<u8>),
    Children(Vec<u32>),
    Alternative(Vec<u8>, Vec<u32>),
}

/// Equal values share a slot within their complete declared storage type.
#[derive(Default)]
pub(super) struct Pool {
    pub nodes: HashMap<Bound, u32>,
}

/// One selected checked record's pool ownership; all immutable declarations are borrowed from the generation.
pub(super) struct Binding {
    pub models: &'static Models,
    pub pools: BTreeMap<String, Pool>,
}

impl Binding {
    /// Assign a checked value one stable slot after selecting its declared children, as the former table did.
    pub fn select(&mut self, storage: &str, value: Meta) -> Result<u32, ExecutableRepresentationError> {
        let models = self.models;
        let shape = models
            .storage
            .get(storage)
            .ok_or_else(|| malformed(format!("missing checked storage {storage}")))?;
        let node = match &shape.node {
            Node::Scalar(name) => scalar(value, name)?,
            Node::Container(name, _) => self.container(name, &shape.arguments, value)?,
            Node::Nominal(kind, _, _) => self.nominal(storage, kind, value)?,
            _ => return Err(malformed(format!("unsupported checked storage {storage}"))),
        };
        if !self.pools.contains_key(storage) {
            self.pools.insert(storage.to_owned(), Pool::default());
        }
        let pool = self
            .pools
            .get_mut(storage)
            .ok_or_else(|| malformed("missing checked pool owner"))?;
        let next = u32::try_from(pool.nodes.len()).map_err(|_| malformed("too many checked pool values"))?;
        Ok(*pool.nodes.entry(node).or_insert(next))
    }

    /// Bind one structural container in one traversal, with each child selected under its declared type.
    fn container(
        &mut self,
        name: &str,
        arguments: &[String],
        value: Meta,
    ) -> Result<Bound, ExecutableRepresentationError> {
        if name == "option" && matches!(value, Meta::Null) {
            return Ok(Bound::Null);
        }
        let Meta::List(items) = value else {
            return Err(malformed(format!("expected checked {name} sequence")));
        };
        let mut children = Vec::new();
        match (name, arguments) {
            ("option", [argument]) => {
                let [value]: [Meta; 1] = items.try_into().map_err(|_| malformed("checked option arity"))?;
                children.push(self.select(argument, value)?);
            }
            ("list" | "set", [argument]) => {
                let storage = argument;
                for item in items {
                    children.push(self.select(storage, item)?);
                }
            }
            ("tuple", arguments) if items.len() == arguments.len() => {
                for (argument, item) in arguments.iter().zip(items) {
                    children.push(self.select(argument, item)?);
                }
            }
            ("map", [key, value]) => {
                let key = key;
                let value = value;
                for pair in items {
                    let Meta::List(pair) = pair else {
                        return Err(malformed("checked map pair"));
                    };
                    let [left, right]: [Meta; 2] = pair.try_into().map_err(|_| malformed("checked map pair arity"))?;
                    children.push(self.select(key, left)?);
                    children.push(self.select(value, right)?);
                }
            }
            _ => return Err(malformed(format!("invalid checked {name} container"))),
        }
        Ok(Bound::Children(children))
    }

    /// Select only fields and alternatives declared for this exact nominal type.
    fn nominal(&mut self, storage: &str, kind: &str, value: Meta) -> Result<Bound, ExecutableRepresentationError> {
        let models = self.models;
        let nominal = models
            .nominal
            .get(storage)
            .ok_or_else(|| malformed(format!("missing checked nominal {storage}")))?;
        if kind == "record" {
            return Ok(Bound::Children(self.fields(&nominal.fields, nominal.tuple, value)?));
        }
        let Meta::List(tagged) = value else {
            return Err(malformed(format!("expected checked enum {storage}")));
        };
        let [Meta::Text(tag), value]: [Meta; 2] =
            tagged.try_into().map_err(|_| malformed("checked alternative arity"))?
        else {
            return Err(malformed("checked alternative has no tag"));
        };
        let variant = nominal
            .variants
            .get(&tag)
            .ok_or_else(|| malformed(format!("undeclared checked alternative {storage}::{tag}")))?;
        Ok(Bound::Alternative(
            variant.identity.clone(),
            self.fields(&variant.fields, variant.tuple, value)?,
        ))
    }

    /// Bind struct fields by declaration name and tuple/newtype fields by their fixed declaration order.
    fn fields(
        &mut self,
        fields: &[Field],
        tuple: bool,
        value: Meta,
    ) -> Result<Vec<u32>, ExecutableRepresentationError> {
        if fields.is_empty() && matches!(value, Meta::Null) {
            return Ok(vec![]);
        }
        if tuple {
            let values = if fields.len() == 1 {
                vec![value]
            } else {
                let Meta::List(values) = value else {
                    return Err(malformed("checked tuple fields"));
                };
                values
            };
            if fields.len() != values.len() {
                return Err(malformed("checked tuple field arity"));
            }
            return fields
                .iter()
                .zip(values)
                .map(|(field, value)| self.select(&field.storage, value))
                .collect();
        }
        let Meta::Map(values) = value else {
            return Err(malformed("checked nominal fields are not named"));
        };
        let count = values.len();
        let mut values = values.into_iter().collect::<HashMap<_, _>>();
        if values.len() != count {
            return Err(malformed("duplicate checked field"));
        }
        let mut selected = Vec::with_capacity(fields.len());
        for field in fields {
            let value = match values.remove(&field.name) {
                Some(value) => value,
                None => self.absent(field)?,
            };
            selected.push(self.select(&field.storage, value)?);
        }
        if !values.is_empty() {
            return Err(malformed(format!("undeclared checked fields: {:?}", values.keys())));
        }
        Ok(selected)
    }

    /// Graph descriptions retain fields omitted by native serde only when their declaration supplies empty absence.
    fn absent(&self, field: &Field) -> Result<Meta, ExecutableRepresentationError> {
        if field.storage == "enum@706b6465705f" {
            return Ok(Meta::List(vec![Meta::Text("unknown".to_owned()), Meta::Null]));
        }
        match &self
            .models
            .storage
            .get(&field.storage)
            .ok_or_else(|| malformed("missing checked field type"))?
            .node
        {
            Node::Container(name, _) if name == "option" => Ok(Meta::Null),
            Node::Container(name, _) if matches!(name.as_str(), "list" | "set" | "map") => Ok(Meta::List(vec![])),
            _ => Err(malformed(format!("checked field {} is absent", field.name))),
        }
    }
}

/// Keep scalar domains intact; their declared widths are enforced by the standard typed Crumb writer.
fn scalar(value: Meta, storage: &str) -> Result<Bound, ExecutableRepresentationError> {
    Ok(match (value, storage) {
        (Meta::List(values), "binary") => Bound::Binary(
            values
                .into_iter()
                .map(|value| {
                    let Meta::Integer(value) = value else {
                        return Err(malformed("checked byte is not an integer"));
                    };
                    u8::try_from(value).map_err(|error| malformed(error.to_string()))
                })
                .collect::<Result<Vec<_>, _>>()?,
        ),
        (Meta::Boolean(value), "boolean") => Bound::Boolean(value),
        (Meta::Text(value), "string") => Bound::Text(value),
        (Meta::Binary(value), "binary" | "fp32" | "fp64" | "u128") => Bound::Binary(value),
        (Meta::Integer(value), name) if name.starts_with('i') || name.starts_with('u') => Bound::Integer(value),
        _ => return Err(malformed(format!("invalid checked {storage} scalar"))),
    })
}

/// A child reference is always an unsigned local pool slot, never a stored logical number.
pub(super) fn reference(slot: u32) -> Value {
    Value::Integer(false, u128::from(slot))
}

/// Move each distinct interned node into the typed value its pool model declares.
pub(super) fn value(
    node: Bound,
    storage: &Storage,
    name: &str,
    models: &Models,
) -> Result<Value, ExecutableRepresentationError> {
    Ok(match node {
        Bound::Null => Value::Absent,
        Bound::Boolean(value) => Value::Boolean(value),
        Bound::Integer(value) => Value::Integer(value < 0, value.unsigned_abs()),
        Bound::Text(value) => Value::Text(value),
        Bound::Binary(mut value) => match &storage.node {
            Node::Scalar(name) if name == "fp32" || name == "fp64" => {
                value.reverse();
                Value::Float(value)
            }
            Node::Scalar(name) if name == "u128" => {
                let bytes: [u8; 16] = value.try_into().map_err(|_| malformed("wide checked integer width"))?;
                Value::Integer(false, u128::from_le_bytes(bytes))
            }
            _ => Value::Binary(Binary::from(value)),
        },
        Bound::Alternative(identity, children) => {
            let nominal = models
                .nominal
                .get(name)
                .ok_or_else(|| malformed("missing checked alternative type"))?;
            let name = nominal
                .by_identity
                .get(&identity)
                .ok_or_else(|| malformed("missing checked alternative identity"))?;
            let variant = nominal
                .variants
                .get(name)
                .ok_or_else(|| malformed("missing checked alternative"))?;
            Value::Enum(identity, member_values(&variant.fields, children)?)
        }
        Bound::Children(children) => match &storage.node {
            Node::Nominal(_, _, _) => Value::Record(member_values(
                &models
                    .nominal
                    .get(name)
                    .ok_or_else(|| malformed("missing checked record type"))?
                    .fields,
                children,
            )?),
            Node::Container(kind, _) => container_value(kind, children)?,
            _ => return Err(malformed("checked scalar has child slots")),
        },
    })
}

/// Place fixed member identities beside their references without retaining logical field names in the row.
fn member_values(fields: &[Field], children: Vec<u32>) -> Result<Vec<ValueField>, ExecutableRepresentationError> {
    if fields.len() != children.len() {
        return Err(malformed("checked member count"));
    }
    Ok(fields
        .iter()
        .zip(children)
        .map(|(field, slot)| ValueField {
            identity: field.identity.clone(),
            canonical: field.canonical,
            absent: 'r',
            value: reference(slot),
        })
        .collect())
}

/// Materialize the declared outer constructor only; nested payloads are references to independently typed pools.
fn container_value(kind: &str, children: Vec<u32>) -> Result<Value, ExecutableRepresentationError> {
    Ok(match kind {
        "option" => {
            let [slot]: [u32; 1] = children.try_into().map_err(|_| malformed("checked option slots"))?;
            Value::Some(Box::new(reference(slot)))
        }
        "list" => Value::List(children.into_iter().map(reference).collect()),
        "set" => Value::Set(children.into_iter().map(reference).collect()),
        "tuple" => Value::Tuple(children.into_iter().map(reference).collect()),
        "map" if children.len() % 2 == 0 => Value::Map(
            children
                .chunks_exact(2)
                .map(|pair| (reference(pair[0]), reference(pair[1])))
                .collect(),
        ),
        _ => return Err(malformed("invalid checked pool constructor")),
    })
}
