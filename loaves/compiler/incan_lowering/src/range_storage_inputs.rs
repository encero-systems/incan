//! Store a builtin range as its bounds when only loops and generator expressions read it, so that each of those
//! readers starts its own cursor and no list is built.

use incan_lang::lang::builtins::BuiltinFnId;
use incan_semantics_core::body_ir::{
    CallableTarget, Callee, Operand, Place, Rvalue, Statement, StatementKind, StorageAccess,
};
use std::collections::{BTreeMap, BTreeSet};

/// How one execution frame writes and reads the slots that can hold a builtin range. Entries never outlive that
/// frame's storage selection.
#[derive(Default)]
pub(crate) struct RangeReaders {
    /// Slots a builtin `range(...)` call writes whole.
    producers: BTreeSet<i64>,
    /// Whole copies of one slot into another, `(source, destination)`, in source order.
    copies: Vec<(i64, i64)>,
    /// Slots read or written any other way: their value has to be the list itself.
    observed: BTreeSet<i64>,
    /// Slots written whole by anything other than a range call or a whole copy.
    written: BTreeSet<i64>,
}

/// The slots of one frame that hold a builtin range as its bounds, and the cursors started from them.
#[derive(Default)]
pub(crate) struct RangeStorage {
    /// Slots that store a range value: each producer and every binding that copies one.
    pub(crate) values: BTreeSet<i64>,
    /// Polled slots each initialization of which starts a fresh cursor from a stored range value.
    pub(crate) cursors: BTreeSet<i64>,
}

impl RangeReaders {
    /// Record a read that is no statement of the frame, such as the result a default argument's computation hands to
    /// its call: the reader takes the value itself, so a range in that slot is the list.
    pub(crate) fn observe_operand(&mut self, operand: &Operand) {
        if let Operand::Place(read) = operand {
            self.observed.extend(slot_of(&read.place));
        }
    }

    /// Record how the statement writes and reads whole slots during the existing frame walk. A generator
    /// expression's whole source is the one read that is neither a copy nor an observation: the expression starts
    /// its own cursor from it.
    pub(crate) fn observe(&mut self, statement: &Statement) {
        let mut range_call = false;
        let mut generator_source: Option<&Operand> = None;
        match &statement.kind {
            StatementKind::Call {
                callee: Callee::Function(CallableTarget::Named(target)),
                destination: Some(place),
                ..
            } if target.builtin == Some(BuiltinFnId::Range) => {
                if let Some(slot) = whole_slot(place) {
                    self.producers.insert(slot);
                    range_call = true;
                }
            }
            StatementKind::Assign {
                place,
                rvalue: Rvalue::Use(source),
            } => {
                if let (Some(source), Some(destination)) = (whole_operand_slot(source), whole_slot(place)) {
                    self.copies.push((source, destination));
                    return;
                }
            }
            StatementKind::Assign {
                rvalue: Rvalue::Generator { source, .. },
                ..
            } if whole_operand_slot(source).is_some() => generator_source = Some(source),
            _ => {}
        }
        statement.kind.visit_storage_accesses(|access| match access {
            StorageAccess::Operand(read, _) if generator_source.is_some_and(|source| std::ptr::eq(source, read)) => {}
            StorageAccess::Operand(Operand::Place(read), _) => self.observed.extend(slot_of(&read.place)),
            StorageAccess::Destination(place) if place.projection.is_empty() => {
                if !range_call {
                    self.written.extend(slot_of(place));
                }
            }
            StorageAccess::Destination(place) => self.observed.extend(slot_of(place)),
            _ => {}
        });
    }

    /// Settle which slots store range values once every statement is recorded. A slot stays a range value only when
    /// every write gives it one and every read copies it into another range value, starts a cursor whose every
    /// initialization reads a range value, or is a generator expression's source. `inputs` are the frame's parameter
    /// slots, whose storage the caller decides.
    pub(crate) fn settle(self, polls: &BTreeSet<i64>, inputs: &BTreeSet<i64>) -> RangeStorage {
        let mut values: BTreeSet<i64> = self
            .producers
            .iter()
            .chain(self.copies.iter().map(|(_, destination)| destination))
            .copied()
            .filter(|slot| {
                !self.observed.contains(slot)
                    && !self.written.contains(slot)
                    && !polls.contains(slot)
                    && !inputs.contains(slot)
            })
            .collect();
        // Only copies that touch a candidate can change the answer, and each cursor is checked against the sources of
        // its own initializations, so a pass costs the range copies, not every copy of the frame.
        let copies: Vec<(i64, i64)> = self
            .copies
            .iter()
            .filter(|(source, destination)| values.contains(source) || values.contains(destination))
            .copied()
            .collect();
        let mut initializers: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
        for &(source, destination) in &self.copies {
            if polls.contains(&destination) && !self.written.contains(&destination) {
                initializers.entry(destination).or_default().push(source);
            }
        }
        // A pass that removes nothing ends the walk, so it runs at most once per candidate slot, plus one.
        loop {
            let before = values.len();
            for &(source, destination) in &copies {
                let from_value = values.contains(&source);
                if values.contains(&destination) && !from_value {
                    values.remove(&destination);
                } else if from_value && !values.contains(&destination) {
                    let cursor = initializers
                        .get(&destination)
                        .is_some_and(|sources| sources.iter().all(|source| values.contains(source)));
                    if !cursor {
                        values.remove(&source);
                    }
                }
            }
            if values.len() == before {
                break;
            }
        }
        let cursors = copies
            .iter()
            .filter(|(source, destination)| values.contains(source) && !values.contains(destination))
            .map(|&(_, destination)| destination)
            .collect();
        RangeStorage { values, cursors }
    }
}

/// The frame-relative slot of a place's root local, whole or projected.
fn slot_of(place: &Place) -> Option<i64> {
    place.local_id().map(|local| i64::from(local.0) + 1)
}

/// A whole source local has one frame-relative slot; projections cannot transfer the range producer itself.
fn whole_slot(place: &Place) -> Option<i64> {
    place.projection.is_empty().then(|| slot_of(place)).flatten()
}

/// Extract a whole producer read without manufacturing a cursor identity for constants or projected elements.
fn whole_operand_slot(operand: &Operand) -> Option<i64> {
    match operand {
        Operand::Place(read) => whole_slot(&read.place),
        Operand::Constant(_) => None,
    }
}
