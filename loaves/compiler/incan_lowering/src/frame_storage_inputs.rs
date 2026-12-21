//! Choose the cursor and pair storage of a frame's locals from its checked statements.

use std::convert::Infallible;

use incan_semantics_core::body_ir::{Body, Operand, OwnershipFact, Rvalue, Statement, StatementKind};

use crate::lists::is_builtin_iteration;
use crate::pair_generators::observe_pair_slot;

/// The local slots whose native storage iteration decides, each one past its local's index.
#[derive(Default)]
pub(crate) struct FrameStorage {
    /// Slots a builtin iteration polls.
    pub(crate) polls: Vec<i64>,
    /// Polled slots whose checked initializer moves an owned source.
    pub(crate) taking: Vec<i64>,
    /// Slots whose producer or alias lends a generator of pairs.
    pub(crate) pairs: Vec<i64>,
}

impl FrameStorage {
    /// Read every storage choice of one frame. Nested callables have their own storage.
    pub(crate) fn of(body: &Body) -> Self {
        let mut pairs = Vec::new();
        let mut storage = Self::cursors(body, |statement| observe_pair_slot(body, &statement.kind, &mut pairs));
        storage.pairs = pairs;
        storage
    }

    /// Read only the slots a consuming cursor takes, for a caller that lays out no pair storage.
    pub(crate) fn taking_slots(body: &Body) -> Vec<i64> {
        Self::cursors(body, |_| {}).taking
    }

    /// Collect each builtin cursor's poll slot, and the moves that initialize one of those slots.
    fn cursors(body: &Body, mut observe: impl FnMut(&Statement)) -> Self {
        let mut storage = Self::default();
        let _: Result<(), Infallible> = visit_frame_statements(&body.block.stmts, &mut |statement| {
            match &statement.kind {
                StatementKind::IterNext { iterator, protocol, .. } if is_builtin_iteration(protocol) => {
                    if let Operand::Place(read) = iterator
                        && let Some(local) = read.place.local_id()
                    {
                        storage.polls.push(i64::from(local.0) + 1);
                    }
                }
                StatementKind::Assign {
                    place,
                    rvalue: Rvalue::Use(Operand::Place(read)),
                } if read.fact == OwnershipFact::Move => {
                    storage
                        .taking
                        .extend(place.local_id().map(|local| i64::from(local.0) + 1));
                }
                _ => {}
            }
            observe(statement);
            Ok(())
        });
        let Self { polls, taking, .. } = &mut storage;
        taking.retain(|local| polls.contains(local));
        storage
    }
}

/// Visit a frame's own statements in source order, including both race arms. A closure or generator owns the
/// statements in its body.
pub(crate) fn visit_frame_statements<E>(
    statements: &[Statement],
    visit: &mut impl FnMut(&Statement) -> Result<(), E>,
) -> Result<(), E> {
    for statement in statements {
        visit(statement)?;
        match &statement.kind {
            StatementKind::Assign {
                rvalue: Rvalue::Match { arms, .. },
                ..
            } => {
                for arm in arms {
                    visit_frame_statements(&arm.guard_stmts, visit)?;
                    visit_frame_statements(&arm.body_stmts, visit)?;
                }
            }
            StatementKind::Race { arms, .. } => {
                for arm in arms {
                    visit_frame_statements(&arm.body.stmts, visit)?;
                }
            }
            StatementKind::Loop { body } | StatementKind::UnsafeRegion { body, .. } => {
                visit_frame_statements(&body.stmts, visit)?;
            }
            StatementKind::If {
                then_block, else_block, ..
            } => {
                visit_frame_statements(&then_block.stmts, visit)?;
                if let Some(nested) = else_block {
                    visit_frame_statements(&nested.stmts, visit)?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}
