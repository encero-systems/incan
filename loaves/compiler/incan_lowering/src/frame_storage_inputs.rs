//! Choose the cursor and pair storage of a frame's locals from its checked statements.

use std::collections::BTreeSet;
use std::convert::Infallible;

use incan_mir_plan_native::{ListLeaf, PlanType};
use incan_semantics_core::body_ir::{Body, Operand, OwnershipFact, Rvalue, Statement, StatementKind};

use crate::generators::generator_shape;
use crate::lists::{is_builtin_iteration, list_parameter_type};
use crate::owned_iteration::dictionary_iterator;
use crate::pair_generators::observe_pair_slot;
use crate::range_storage_inputs::{RangeReaders, RangeStorage};
use crate::tuple_iterators::zip_shape;

/// The local slots whose native storage iteration decides, each one past its local's index.
#[derive(Default)]
pub(crate) struct FrameStorage {
    /// Slots a builtin iteration polls.
    pub(crate) polls: BTreeSet<i64>,
    /// Polled slots whose checked initializer moves an owned source.
    pub(crate) taking: BTreeSet<i64>,
    /// Slots whose producer or alias lends a generator of pairs.
    pub(crate) pairs: BTreeSet<i64>,
    /// Builtin ranges stored as their bounds, and the cursors that each start from one.
    pub(crate) ranges: RangeStorage,
}

impl FrameStorage {
    /// Read every storage choice of one frame. Nested callables have their own storage.
    pub(crate) fn of(body: &Body) -> Self {
        let mut pairs = BTreeSet::new();
        let inputs = body
            .params
            .iter()
            .map(|parameter| i64::from(parameter.local.0) + 1)
            .collect();
        let mut storage = Self::cursors(&body.block.stmts, &inputs, None, |statement| {
            observe_pair_slot(body, &statement.kind, &mut pairs);
        });
        storage.pairs = pairs;
        storage
    }

    /// Read the slots that the loops of a closure's own frame poll or take. A default argument's computation also
    /// hands its `result` to the call, which reads it as the value itself.
    pub(crate) fn of_closure(statements: &[Statement], result: Option<&Operand>) -> Self {
        Self::cursors(statements, &BTreeSet::new(), result, |_| {})
    }

    /// Read only the slots a consuming cursor takes, for a caller that lays out no pair storage.
    pub(crate) fn taking_slots(body: &Body) -> BTreeSet<i64> {
        Self::cursors(&body.block.stmts, &BTreeSet::new(), None, |_| {}).taking
    }

    /// Collect each builtin cursor's poll slot, the moves that initialize one of those slots, and the ranges stored as
    /// bounds. `inputs` are parameter slots, whose storage the signature decides.
    fn cursors(
        statements: &[Statement],
        inputs: &BTreeSet<i64>,
        result: Option<&Operand>,
        mut observe: impl FnMut(&Statement),
    ) -> Self {
        let mut storage = Self::default();
        let mut ranges = RangeReaders::default();
        if let Some(result) = result {
            ranges.observe_operand(result);
        }
        let _: Result<(), Infallible> = visit_frame_statements(statements, &mut |statement| {
            match &statement.kind {
                StatementKind::IterNext { iterator, protocol, .. } if is_builtin_iteration(protocol) => {
                    if let Operand::Place(read) = iterator
                        && let Some(local) = read.place.local_id()
                    {
                        storage.polls.insert(i64::from(local.0) + 1);
                    }
                }
                StatementKind::Assign {
                    place,
                    rvalue: Rvalue::Use(Operand::Place(read)),
                } if place.projection.is_empty() && read.fact == OwnershipFact::Move => {
                    // A moved value stored through a cursor's entry projection does not initialize the cursor.
                    storage
                        .taking
                        .extend(place.local_id().map(|local| i64::from(local.0) + 1));
                }
                _ => {}
            }
            ranges.observe(statement);
            observe(statement);
            Ok(())
        });
        let Self { polls, taking, .. } = &mut storage;
        taking.retain(|local| polls.contains(local));
        storage.ranges = ranges.settle(&storage.polls, inputs);
        storage
    }

    /// The storage of the slot that holds a value of type `ty`: a stored range's bounds, the cursor of a loop that
    /// takes or polls it, or `ty` itself.
    pub(crate) fn cursor(&self, slot: i64, ty: PlanType) -> Result<PlanType, String> {
        if self.ranges.values.contains(&slot) {
            return Ok(PlanType::RangeValue);
        }
        if self.ranges.cursors.contains(&slot) {
            // Each initialization starts and owns a fresh cursor over the stored bounds.
            return Ok(PlanType::Generator(ListLeaf::Int, 0));
        }
        if self.taking.contains(&slot) {
            // Only a whole initializer grants consumption. A dictionary moves its keys in the map's traversal order;
            // an entry replacement through a borrowed cursor never changes that cursor's storage.
            return match ty {
                PlanType::List(leaf, depth) => Ok(PlanType::ListIntoIter(leaf, depth)),
                PlanType::Dict(key, value) => Ok(dictionary_iterator(&key, &value)),
                PlanType::Generator(..) | PlanType::ZipIterator(..) => Ok(ty),
                _ => Err("unsupported Body IR consuming iteration outside an owned collection".into()),
            };
        }
        if self.polls.contains(&slot) {
            Ok(iterator_storage(ty))
        } else {
            Ok(ty)
        }
    }
}

/// A builtin cursor keeps a copyable frozen handle, a zip or generator poll reference, or a list view.
fn iterator_storage(ty: PlanType) -> PlanType {
    if let PlanType::FrozenCollectionRef(name, arguments) = ty {
        return PlanType::FrozenCollection(name, arguments);
    }
    let ty = zip_shape(&ty).map_or(ty, |(left, right)| PlanType::ZipIteratorMutRef(left, right));
    match generator_shape(&ty) {
        Some((leaf, depth)) => PlanType::GeneratorMutRef(leaf, depth),
        None => list_parameter_type(&ty, false),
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
