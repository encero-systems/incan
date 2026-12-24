//! Choose lazy storage only for a fresh builtin range consumed directly as a cursor.

use incan_lang::lang::builtins::BuiltinFnId;
use incan_semantics_core::body_ir::{
    CallableTarget, Callee, Operand, Place, Rvalue, Statement, StatementKind, StorageAccess,
};
use std::collections::{BTreeMap, BTreeSet};

/// Direct readers of range producers in one execution frame; entries never outlive that frame's storage selection.
#[derive(Default)]
pub(crate) struct RangeReaders(BTreeMap<i64, Reads>);

/// A range remains lazy only with no read or one direct cursor transfer. Ordinary aliases keep list semantics.
#[derive(Default)]
struct Reads {
    count: usize,
    cursor: Option<i64>,
    generator: bool,
}

impl RangeReaders {
    /// Record each producer and its direct storage accesses during the existing frame walk.
    pub(crate) fn observe(&mut self, statement: &Statement) {
        if let StatementKind::Call {
            callee: Callee::Function(CallableTarget::Named(target)),
            destination: Some(place),
            ..
        } = &statement.kind
            && target.builtin == Some(BuiltinFnId::Range)
            && let Some(slot) = whole_slot(place)
        {
            self.0.insert(slot, Reads::default());
        }
        statement.kind.visit_storage_accesses(|access| {
            let place = match access {
                StorageAccess::Operand(Operand::Place(read), _) => &read.place,
                StorageAccess::Destination(place) if !place.projection.is_empty() => place,
                _ => return,
            };
            if let Some(reads) = place
                .local_id()
                .and_then(|local| self.0.get_mut(&(i64::from(local.0) + 1)))
            {
                reads.count += 1;
            }
        });
        match &statement.kind {
            StatementKind::Assign {
                place,
                rvalue: Rvalue::Use(source),
            } => {
                if let Some(reads) = whole_operand_slot(source).and_then(|slot| self.0.get_mut(&slot)) {
                    reads.cursor = whole_slot(place);
                }
            }
            StatementKind::Assign {
                rvalue: Rvalue::Generator { source, .. },
                ..
            } => {
                if let Some(reads) = whole_operand_slot(source).and_then(|slot| self.0.get_mut(&slot)) {
                    reads.generator = true;
                }
            }
            _ => {}
        }
    }

    /// Finish after cursor selection, retaining only producers whose one consumer needs no list observation.
    pub(crate) fn lazy(self, polls: &BTreeSet<i64>) -> BTreeSet<i64> {
        self.0
            .into_iter()
            .filter_map(|(slot, reads)| {
                (reads.count == 0
                    || (reads.count == 1
                        && (reads.generator || reads.cursor.is_some_and(|cursor| polls.contains(&cursor)))))
                .then_some(slot)
            })
            .collect()
    }
}

/// A whole source local has one frame-relative slot; projections cannot transfer the range producer itself.
fn whole_slot(place: &Place) -> Option<i64> {
    place
        .projection
        .is_empty()
        .then(|| place.local_id())
        .flatten()
        .map(|local| i64::from(local.0) + 1)
}

/// Extract a whole producer read without manufacturing a cursor identity for constants or projected elements.
fn whole_operand_slot(operand: &Operand) -> Option<i64> {
    match operand {
        Operand::Place(read) => whole_slot(&read.place),
        Operand::Constant(_) => None,
    }
}
