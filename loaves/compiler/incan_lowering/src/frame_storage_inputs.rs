//! Project checked cursor and pair storage before a native frame opens its executable.

use incan_semantics_core::body_ir::{Body, Operand, OwnershipFact, Rvalue, Statement, StatementKind};
use internal_models_native::namespace_nominal_records::{FrameStorageFacts, TextLoopFacts};

use crate::lists::is_builtin_iteration;
use crate::pair_generators::observe_pair_slot;

/// Accumulate all cursor choices while walking the frame's own checked statements.
#[derive(Default)]
pub(crate) struct FrameStorageProjection {
    facts: FrameStorageFacts,
    moves: Vec<i64>,
    text_loops: Vec<TextLoopFacts>,
}

impl FrameStorageProjection {
    /// Project the same storage for a directly available checked frame.
    pub(crate) fn for_body(body: &Body) -> FrameStorageFacts {
        let mut storage = Self::default();
        let _: Result<(), std::convert::Infallible> =
            visit_frame_statements(&body.block.stmts, true, &mut |statement| {
                storage.observe(body, statement);
                Ok(())
            });
        storage.finish()
    }

    /// Lend only consuming cursor slots when carrier discovery has no need for native pair storage.
    pub(crate) fn taking_slots(body: &Body) -> Vec<i64> {
        let mut storage = Self::default();
        let _: Result<(), std::convert::Infallible> =
            visit_frame_statements(&body.block.stmts, true, &mut |statement| {
                storage.observe_cursor(&statement.kind);
                Ok(())
            });
        storage.finish().taking
    }

    /// Observe one statement. Nested callables have their own storage and are visited separately.
    pub(crate) fn observe(&mut self, body: &Body, statement: &Statement) {
        self.observe_cursor(&statement.kind);
        observe_pair_slot(body, &statement.kind, &mut self.facts.pairs);
        if let StatementKind::Loop { body: region } = &statement.kind {
            let mut roots = crate::text_positions::invariant_roots(region);
            roots.retain(|&slot| crate::frame_text_reads::could_cache_string(body, slot));
            if !roots.is_empty() {
                self.text_loops.push(TextLoopFacts {
                    scope: region.scope.0 as usize,
                    start: statement.span.start,
                    roots,
                });
            }
        }
    }

    /// Record the builtin cursor's poll slot or checked move into it.
    fn observe_cursor(&mut self, kind: &StatementKind) {
        match kind {
            StatementKind::IterNext { iterator, protocol, .. } if is_builtin_iteration(protocol) => {
                if let Operand::Place(read) = iterator
                    && let Some(local) = read.place.local_id()
                {
                    self.facts.polls.push(i64::from(local.0) + 1);
                }
            }
            StatementKind::Assign {
                place,
                rvalue: Rvalue::Use(Operand::Place(read)),
            } if read.fact == OwnershipFact::Move => {
                if let Some(local) = place.local_id() {
                    self.moves.push(i64::from(local.0) + 1);
                }
            }
            _ => {}
        }
    }

    /// Keep a move as a consuming materialization only if the selected frame polls that slot.
    pub(crate) fn finish(mut self) -> FrameStorageFacts {
        self.moves.retain(|local| self.facts.polls.contains(local));
        self.facts.taking = self.moves;
        if !self.text_loops.is_empty() {
            self.text_loops.sort_by_key(|facts| (facts.scope, facts.start));
            self.facts.text_loops = Some(std::sync::Arc::from(self.text_loops));
        }
        self.facts
    }
}

/// Visit declarations in source order. Namespace projection collects scoped race arms separately, while callers
/// inspecting an authored body can include their statements in the same traversal.
pub(crate) fn visit_frame_statements<E>(
    statements: &[Statement],
    include_race_arms: bool,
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
                    visit_frame_statements(&arm.guard_stmts, include_race_arms, visit)?;
                    visit_frame_statements(&arm.body_stmts, include_race_arms, visit)?;
                }
            }
            StatementKind::Race { arms, .. } if include_race_arms => {
                for arm in arms {
                    visit_frame_statements(&arm.body.stmts, include_race_arms, visit)?;
                }
            }
            StatementKind::Loop { body } | StatementKind::UnsafeRegion { body, .. } => {
                visit_frame_statements(&body.stmts, include_race_arms, visit)?;
            }
            StatementKind::If {
                then_block, else_block, ..
            } => {
                visit_frame_statements(&then_block.stmts, include_race_arms, visit)?;
                if let Some(nested) = else_block {
                    visit_frame_statements(&nested.stmts, include_race_arms, visit)?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}
