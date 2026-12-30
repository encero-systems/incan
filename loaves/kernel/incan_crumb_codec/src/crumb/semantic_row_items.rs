//! Bare Crumb items: one root value, read under a dictionary its reader already holds.
//!
//! A row envelope lists every description its rows may use, so a store that keeps thousands of one-row values under
//! one dictionary pays that list in every value. An item is the root value alone: one format byte, the root
//! description's selector K, the closure digest of the descriptions the root can reach, and the root's typed cell.
//!
//! An item never names a dictionary slot. A nested nominal cell is found by its own K, as in a row, so the bytes do
//! not depend on the dictionary's order or on descriptions the root cannot reach. The closure digest covers the K
//! and D digest of every description the root reaches; a reader whose dictionary describes any of them differently
//! refuses the item instead of reading its bytes under another meaning.

use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Mutex;

use super::columns::{Budget, Refused};
use super::hash::{self, Node, RowView, Value};
use super::row_cells::read_root;
use super::row_cursor::{Place, Positioned, Span, at};
use super::row_write::write_root_charged;
use super::rows::Stored;
use crate::crumb::wide_count;

/// The one item format this codec writes and reads.
pub const ITEM_FORMAT: u8 = 1;

/// The domain of a closure digest, so it never equals another Crumb digest over the same bytes.
const CLOSURE_DOMAIN: &[u8] = b"crumb-item-closure/1\x00";

/// One admitted item: the slot of its root description and its validated value.
pub struct Item {
    /// The root description's slot in the reader's dictionary.
    pub slot: usize,
    /// The validated root value.
    pub value: Value,
    /// Bytes, elements and starting depth used to validate the value.
    pub read_allowance: (u64, u64, u64),
    /// The root cell's offset and length within the item.
    pub origin: usize,
    pub length: usize,
}

/// The closure digest of each root one dictionary has written or read an item of. A store writes and reads thousands
/// of items of a few roots under one dictionary, so each root's closure is walked and hashed once, not once per item.
/// One cache belongs to one dictionary: its holder keeps the two together.
#[derive(Debug, Default)]
pub struct Closures(Mutex<HashMap<usize, Closure>>);

/// One computed closure digest and what computing it charged.
#[derive(Clone, Copy, Debug)]
struct Closure {
    digest: [u8; 32],
    bytes: u64,
    elements: u64,
    /// The least starting depth the walk has succeeded under; the walk needs no more than that.
    depth: u64,
}

impl Closures {
    /// The closure digest of the root at `slot` of `dictionary`, the dictionary this cache belongs to. A cached digest
    /// charges exactly what computing it charged, so whether an item is admitted under an allowance never depends on
    /// what was read before it.
    pub fn digest(&self, slot: usize, dictionary: &[Stored], budget: &mut Budget) -> Result<[u8; 32], Refused> {
        let cached = self.held().get(&slot).copied();
        if let Some(closure) = cached
            && budget.depth() >= closure.depth
        {
            budget.elements(closure.elements)?;
            budget.bytes(closure.bytes)?;
            return Ok(closure.digest);
        }
        let (bytes, elements) = budget.left();
        let depth = budget.depth();
        let digest = closure_digest(slot, dictionary, budget)?;
        let (bytes_left, elements_left) = budget.left();
        let closure = Closure {
            digest,
            bytes: bytes - bytes_left,
            elements: elements - elements_left,
            depth: cached.map_or(depth, |known| known.depth.min(depth)),
        };
        self.held().insert(slot, closure);
        Ok(digest)
    }

    /// How many roots' closures this cache holds.
    pub fn len(&self) -> usize {
        self.held().len()
    }

    /// Whether no closure has been computed yet.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The held closures, taken over even when an earlier holder panicked.
    fn held(&self) -> std::sync::MutexGuard<'_, HashMap<usize, Closure>> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Write `value` under the description at `slot` as one item; `closures` is the cache of this dictionary.
pub fn write_item(
    slot: usize,
    value: &Value,
    dictionary: &[Stored],
    closures: &Closures,
    budget: &mut Budget,
) -> Result<Vec<u8>, Refused> {
    let entry = dictionary.get(slot).ok_or("missing_description")?;
    let cell = write_root_charged(entry, value, dictionary, budget)?;
    let closure = closures.digest(slot, dictionary, budget)?;
    let mut output = vec![ITEM_FORMAT];
    hash::unsigned(&mut output, wide_count(entry.key.len()));
    output.extend_from_slice(&entry.key);
    output.extend_from_slice(&closure);
    output.extend_from_slice(&cell);
    budget.bytes(output.len())?;
    Ok(output)
}

/// Admit one item under `dictionary`: its root must be a description there, the descriptions it reaches must be the
/// ones it was written with, and its cell must be a complete value of the root.
pub fn read_item(
    data: &[u8],
    dictionary: &[Stored],
    closures: &Closures,
    mapped: Option<&RowView>,
    budget: &mut Budget,
) -> Positioned<Item> {
    let mut cursor = Span::new(data, 0);
    let format = cursor.take(1, budget)?;
    if format[0] != ITEM_FORMAT {
        return Err(at("unsupported_profile", 0));
    }
    let key_offset = cursor.absolute();
    let key = cursor.frame(budget)?;
    budget.bytes(key.len().saturating_mul(2)).place(key_offset)?;
    let slot = dictionary
        .binary_search_by(|entry| entry.key.as_slice().cmp(key))
        .map_err(|_| at("missing_description", key_offset))?;
    let closure_offset = cursor.absolute();
    let written = cursor.take(32, budget)?;
    if closures
        .digest(slot, dictionary, budget)
        .place(closure_offset)?
        .as_slice()
        != written
    {
        return Err(at("description_mismatch", closure_offset));
    }
    let origin = cursor.absolute();
    let raw = cursor.rest(budget)?;
    let (bytes, elements) = budget.left();
    let depth = budget.depth();
    let value = read_root(&dictionary[slot], raw, origin, dictionary, mapped, budget)?;
    let (bytes_left, elements_left) = budget.left();
    Ok(Item {
        slot,
        value,
        read_allowance: (bytes - bytes_left, elements - elements_left, depth),
        origin,
        length: raw.len(),
    })
}

/// The SHA-256 of the K and D digest of every description the root at `slot` reaches, the root included, in K order.
pub fn closure_digest(slot: usize, dictionary: &[Stored], budget: &mut Budget) -> Result<[u8; 32], Refused> {
    let mut reached = vec![false; dictionary.len()];
    let mut pending = vec![slot];
    reached[slot] = true;
    while let Some(next) = pending.pop() {
        let entry = &dictionary[next];
        let fields = entry
            .fields
            .iter()
            .chain(entry.variants.iter().flat_map(|variant| &variant.fields));
        for node in std::iter::once(&entry.selector).chain(fields.map(|field| &field.storage)) {
            reach(node, dictionary, &mut reached, &mut pending, budget)?;
        }
    }
    let mut digest = Sha256::new();
    digest.update(CLOSURE_DOMAIN);
    for (entry, _) in dictionary.iter().zip(&reached).filter(|(_, reached)| **reached) {
        budget.elements(1)?;
        budget.bytes(entry.key.len() + entry.digest.len())?;
        let mut framed = Vec::with_capacity(entry.key.len() + entry.digest.len() + 4);
        hash::frame(&mut framed, &entry.key);
        hash::frame(&mut framed, &entry.digest);
        digest.update(framed);
    }
    Ok(digest.finalize().into())
}

/// Mark every description a stored type names, and queue the ones not yet reached.
fn reach(
    node: &Node,
    dictionary: &[Stored],
    reached: &mut [bool],
    pending: &mut Vec<usize>,
    budget: &mut Budget,
) -> Result<(), Refused> {
    budget.elements(1)?;
    budget.enter()?;
    let result = match node {
        Node::Nominal(_, _, arguments) => {
            let key = hash::closed_selector_plan(node, Some(&mut *budget))?;
            budget.bytes(key.len().saturating_mul(2))?;
            let index = dictionary
                .binary_search_by(|entry| key.compare_bytes(&entry.key).reverse())
                .map_err(|_| "missing_description")?;
            if !reached[index] {
                reached[index] = true;
                pending.push(index);
            }
            arguments
                .iter()
                .try_for_each(|argument| reach(argument, dictionary, reached, pending, budget))
        }
        Node::Container(_, arguments) => arguments
            .iter()
            .try_for_each(|argument| reach(argument, dictionary, reached, pending, budget)),
        Node::Reference(argument) => reach(argument, dictionary, reached, pending, budget),
        _ => Ok(()),
    };
    budget.leave();
    result
}

#[cfg(test)]
#[path = "semantic_row_items_tests.rs"]
mod tests;
