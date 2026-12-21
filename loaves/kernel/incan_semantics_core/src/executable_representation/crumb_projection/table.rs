//! A checked record's shared Crumb values. Field names, type displays and equal nested facts have one slot.

use std::collections::HashMap;

use incan_crumb_codec::crumb::rows::Meta;

use super::{ExecutableRepresentationError, malformed};

const MAX_DEPTH: usize = 512;
const MAX_VALUES: usize = 16_777_216;
const MAX_TEXT_BYTES: usize = 1_073_741_824;
const FIELDS: &str = "fields";

/// Slots contain one original scalar or edges to earlier slots in this record.
#[derive(PartialEq, Eq, Hash)]
enum Node {
    Null,
    Boolean(bool),
    Integer(i128),
    Text(String),
    Binary(Vec<u8>),
    Symbol(String),
    List(Vec<u32>),
    Map(Vec<(u32, u32)>),
}

#[derive(Default)]
struct Table {
    nodes: HashMap<Node, u32>,
}

impl Table {
    /// Assign a stable slot after selecting all children. Traversal order fixes the slots before hashing.
    fn select(&mut self, value: Meta) -> Result<u32, ExecutableRepresentationError> {
        let node = match value {
            Meta::Null => Node::Null,
            Meta::Boolean(flag) => Node::Boolean(flag),
            Meta::Integer(number) => Node::Integer(number),
            Meta::Text(text) => Node::Text(text),
            Meta::Binary(bytes) => Node::Binary(bytes),
            Meta::Symbol(name) => Node::Symbol(name),
            Meta::List(items) => Node::List(
                items
                    .into_iter()
                    .map(|item| self.select(item))
                    .collect::<Result<_, _>>()?,
            ),
            Meta::Map(mut fields) => {
                fields.sort_unstable_by(|left, right| left.0.cmp(&right.0));
                if fields.windows(2).any(|pair| pair[0].0 == pair[1].0) {
                    return Err(malformed("duplicate checked field"));
                }
                let mut slots = Vec::with_capacity(fields.len());
                for (name, value) in fields {
                    let key = self.select(Meta::Text(name))?;
                    let value = self.select(value)?;
                    slots.push((key, value));
                }
                Node::Map(slots)
            }
        };
        let next = u32::try_from(self.nodes.len()).map_err(|_| malformed("too many checked value slots"))?;
        Ok(*self.nodes.entry(node).or_insert(next))
    }
}

impl Node {
    /// Move the distinct node once into the record's Crumb value table.
    fn into_meta(self) -> Meta {
        match self {
            Self::Null => Meta::Null,
            Self::Boolean(flag) => Meta::Boolean(flag),
            Self::Integer(number) => Meta::Integer(number),
            Self::Text(text) => Meta::Text(text),
            Self::Binary(bytes) => Meta::Binary(bytes),
            Self::Symbol(name) => Meta::Symbol(name),
            Self::List(slots) => Meta::List(slots.into_iter().map(reference).collect()),
            Self::Map(fields) => {
                let slots = fields
                    .into_iter()
                    .flat_map(|(key, value)| [reference(key), reference(value)]);
                Meta::Map(vec![(FIELDS.into(), Meta::List(slots.collect()))])
            }
        }
    }
}

/// Write one Crumb table in dependency order, followed by its root slot.
pub(super) fn write(value: Meta) -> Result<Meta, ExecutableRepresentationError> {
    let mut table = Table::default();
    let root = table.select(value)?;
    let mut values = (0..table.nodes.len()).map(|_| Meta::Null).collect::<Vec<_>>();
    for (node, slot) in table.nodes {
        let slot = usize::try_from(slot).map_err(|error| malformed(error.to_string()))?;
        values[slot] = node.into_meta();
    }
    Ok(Meta::List(vec![Meta::List(values), reference(root)]))
}

/// A Crumb integer that identifies a local value rather than carrying an authored number.
fn reference(slot: u32) -> Meta {
    Meta::Integer(i128::from(slot))
}

/// Read the root through earlier slots only and charge expanded values, even when many edges share a slot.
pub(super) fn read(value: Meta) -> Result<Meta, ExecutableRepresentationError> {
    let Meta::List(fields) = value else {
        return Err(malformed("expected checked value table"));
    };
    let Ok([Meta::List(values), root]) = <[Meta; 2]>::try_from(fields) else {
        return Err(malformed("invalid checked value table"));
    };
    let root = slot(&root, values.len())?;
    let mut budget = Expansion {
        remaining_values: MAX_VALUES,
        remaining_text: MAX_TEXT_BYTES,
    };
    budget.value(&values, root, 0)
}

/// Admit an address within the portion of the table already produced.
fn slot(value: &Meta, limit: usize) -> Result<usize, ExecutableRepresentationError> {
    match value {
        Meta::Integer(slot) => usize::try_from(*slot).ok().filter(|&slot| slot < limit),
        _ => None,
    }
    .ok_or_else(|| malformed("invalid checked value slot"))
}

struct Expansion {
    remaining_values: usize,
    remaining_text: usize,
}

impl Expansion {
    /// Reconstruct one owned value for the existing typed serde reader.
    fn value(&mut self, table: &[Meta], index: usize, depth: usize) -> Result<Meta, ExecutableRepresentationError> {
        if depth >= MAX_DEPTH || self.remaining_values == 0 {
            return Err(malformed("checked value exceeds its expanded depth or member budget"));
        }
        self.remaining_values -= 1;
        match &table[index] {
            Meta::List(values) => values
                .iter()
                .map(|value| self.value(table, slot(value, index)?, depth + 1))
                .collect::<Result<Vec<_>, _>>()
                .map(Meta::List),
            Meta::Map(fields) => self.fields(table, index, depth, fields),
            value => self.scalar(value),
        }
    }

    /// Restore a map and keep the original Crumb requirement for strictly ordered field names.
    fn fields(
        &mut self,
        table: &[Meta],
        index: usize,
        depth: usize,
        fields: &[(String, Meta)],
    ) -> Result<Meta, ExecutableRepresentationError> {
        let [(key, Meta::List(members))] = fields else {
            return Err(malformed("invalid checked value field table"));
        };
        if key != FIELDS || members.len() % 2 != 0 {
            return Err(malformed("invalid checked value fields"));
        }
        let mut fields = Vec::<(String, Meta)>::with_capacity(members.len() / 2);
        for pair in members.chunks_exact(2) {
            let key = slot(&pair[0], index)?;
            let value = slot(&pair[1], index)?;
            let Meta::Text(key) = &table[key] else {
                return Err(malformed("invalid checked value field name"));
            };
            if fields.last().is_some_and(|(last, _)| last >= key) {
                return Err(malformed("unordered or duplicate checked field"));
            }
            self.charge_text(key.len())?;
            fields.push((key.clone(), self.value(table, value, depth + 1)?));
        }
        Ok(Meta::Map(fields))
    }

    /// Bind owned text and binary bytes to the expansion budget before copying them out of the table.
    fn scalar(&mut self, value: &Meta) -> Result<Meta, ExecutableRepresentationError> {
        match value {
            Meta::Text(value) | Meta::Symbol(value) => self.charge_text(value.len())?,
            Meta::Binary(value) => self.charge_text(value.len())?,
            _ => {}
        }
        Ok(value.clone())
    }

    /// Keep a small wire value from expanding past the original record byte boundary.
    fn charge_text(&mut self, bytes: usize) -> Result<(), ExecutableRepresentationError> {
        self.remaining_text = self
            .remaining_text
            .checked_sub(bytes)
            .ok_or_else(|| malformed("checked value exceeds its expanded byte budget"))?;
        Ok(())
    }
}
