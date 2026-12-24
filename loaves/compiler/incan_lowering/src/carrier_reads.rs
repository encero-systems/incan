//! Ordered carrier requirements of statements, independent of executable lowering.

use std::collections::BTreeSet;
use std::convert::Infallible;

use incan_semantics_core::body_ir::{
    Block, Body, CallableTarget, Callee, Constant, LocalDecl, Operand, Rvalue, StatementKind,
};
use incan_semantics_core::{CanonicalSymbolId, IncanType, SemanticSourceTargetKind};
use internal_models_native::namespace_nominal_records::FrameCarrierRead;

use crate::frame_storage_inputs::FrameStorage;
use crate::hashed_walks::walked_collection;
use crate::nominal_frames::closed_arguments;
use crate::static_matches::pattern_locals;

/// One borrow into the original statements or their independently published carrier facts.
pub(crate) enum CarrierRead<'a> {
    Call(&'a CanonicalSymbolId, &'a [IncanType], bool),
    Argument(&'a IncanType),
    Iteration(Option<usize>),
    MatchBinding(usize),
    /// The checked type of this local names the collections that a native hash iterator walks.
    StoredWalk(usize),
}

/// The frame facts that select an iteration's carrier.
#[derive(Clone, Copy)]
struct CarrierFrame<'a> {
    /// Slots whose iterator consumes its list.
    taking: &'a BTreeSet<i64>,
    locals: &'a [LocalDecl],
}

impl CarrierRead<'_> {
    /// Keep a carrier action in the source namespace's planning evidence.
    fn record(self) -> FrameCarrierRead {
        match self {
            Self::Call(target, arguments, rebindable) => FrameCarrierRead::Call {
                target: target.clone(),
                arguments: arguments.to_vec(),
                rebindable,
            },
            Self::Argument(ty) => FrameCarrierRead::Argument(ty.clone()),
            Self::Iteration(item) => FrameCarrierRead::Iteration(item),
            Self::MatchBinding(local) => FrameCarrierRead::MatchBinding(local),
            Self::StoredWalk(local) => FrameCarrierRead::StoredWalk(local),
        }
    }
}

impl<'a> From<&'a FrameCarrierRead> for CarrierRead<'a> {
    /// Lend the same action layout discovery would read from a live statement.
    fn from(read: &'a FrameCarrierRead) -> Self {
        match read {
            FrameCarrierRead::Call {
                target,
                arguments,
                rebindable,
            } => Self::Call(target, arguments, *rebindable),
            FrameCarrierRead::Argument(ty) => Self::Argument(ty),
            FrameCarrierRead::Iteration(item) => Self::Iteration(*item),
            FrameCarrierRead::MatchBinding(local) => Self::MatchBinding(*local),
            FrameCarrierRead::StoredWalk(local) => Self::StoredWalk(*local),
        }
    }
}

/// Capture carrier inputs without retaining a second statement tree.
pub(crate) fn record_carrier_reads(body: &Body) -> Vec<FrameCarrierRead> {
    let mut reads = Vec::new();
    let _: Result<(), Infallible> = visit_carrier_reads(body, &mut |read| {
        reads.push(read.record());
        Ok(())
    });
    reads
}

/// Visit each carrier-producing operation in the same order used to assign native layout slots.
pub(crate) fn visit_carrier_reads<'a, E>(
    body: &'a Body,
    visit: &mut impl FnMut(CarrierRead<'a>) -> Result<(), E>,
) -> Result<(), E> {
    let taking = FrameStorage::taking_slots(body);
    let frame = CarrierFrame {
        taking: &taking,
        locals: &body.locals,
    };
    visit_block(&body.block, frame, visit)
}

/// Visit a nested checked block without allocating its carrier demands.
fn visit_block<'a, E>(
    block: &'a Block,
    frame: CarrierFrame<'_>,
    visit: &mut impl FnMut(CarrierRead<'a>) -> Result<(), E>,
) -> Result<(), E> {
    for statement in &block.stmts {
        visit_statement(&statement.kind, frame, visit)?;
    }
    Ok(())
}

/// Project the carrier-bearing fields of one checked statement and visit its child blocks.
fn visit_statement<'a, E>(
    kind: &'a StatementKind,
    frame: CarrierFrame<'_>,
    visit: &mut impl FnMut(CarrierRead<'a>) -> Result<(), E>,
) -> Result<(), E> {
    match kind {
        StatementKind::Call { callee, args, .. } => {
            if let Callee::Function(CallableTarget::Named(call)) = callee
                && let Some(target) = call
                    .canonical
                    .as_ref()
                    .filter(|target| target.kind == SemanticSourceTargetKind::Function)
                && closed_arguments(&call.type_args)
            {
                visit(CarrierRead::Call(
                    target,
                    &call.type_args,
                    call.direct_call_id.is_none() && call.builtin.is_none(),
                ))?;
            }
            if let Callee::Method(call) = callee
                && call
                    .canonical
                    .as_ref()
                    .is_some_and(crate::stored_members::is_stored_walk)
                && let Some(Operand::Place(read)) = args.first().and_then(|argument| argument.as_one())
                && let Some(local) = read.place.local_id()
                && matches!(
                    read.place.projection.as_slice(),
                    [] | [incan_semantics_core::body_ir::PlaceElem::Deref]
                )
            {
                visit(CarrierRead::StoredWalk(local.index()))?;
            }
            for argument in args {
                if let Some(Operand::Constant(Constant::FrozenAggregate(ty, _))) = argument.as_one() {
                    visit(CarrierRead::Argument(ty))?;
                }
            }
        }
        StatementKind::IterNext {
            destination, iterator, ..
        } => {
            if let Operand::Place(read) = iterator
                && let Some(local) = read.place.local_id()
            {
                if frame.taking.contains(&(i64::from(local.0) + 1)) {
                    visit(CarrierRead::Iteration(
                        destination.local_id().map(|local| local.index()),
                    ))?;
                } else if frame
                    .locals
                    .get(local.index())
                    .is_some_and(|local| walked_collection(&local.ty).is_some())
                {
                    visit(CarrierRead::StoredWalk(local.index()))?;
                }
            }
        }
        // A closure's loops run in the closure's own frame, but its locals are in the body's table.
        StatementKind::Assign {
            rvalue: Rvalue::Closure { body, .. },
            ..
        } => {
            let taking = FrameStorage::of_closure(&body.stmts).taking;
            let closure = CarrierFrame {
                taking: &taking,
                locals: frame.locals,
            };
            for statement in &body.stmts {
                visit_statement(&statement.kind, closure, visit)?;
            }
        }
        StatementKind::Assign {
            rvalue: Rvalue::Match { scrutinee, arms },
            ..
        } => {
            if matches!(scrutinee, Operand::Place(read) if read.place.global().is_some())
                && arms.iter().all(|arm| arm.guard.is_none())
            {
                for arm in arms {
                    let mut locals = Vec::new();
                    pattern_locals(&arm.pattern, &mut |local| locals.push(local));
                    for local in locals {
                        visit(CarrierRead::MatchBinding(local.index()))?;
                    }
                }
            }
            for arm in arms {
                for statement in arm.guard_stmts.iter().chain(&arm.body_stmts) {
                    visit_statement(&statement.kind, frame, visit)?;
                }
            }
        }
        StatementKind::Race { arms, .. } => {
            for arm in arms {
                visit_block(&arm.body, frame, visit)?;
            }
        }
        StatementKind::Loop { body } | StatementKind::UnsafeRegion { body, .. } => {
            visit_block(body, frame, visit)?;
        }
        StatementKind::If {
            then_block, else_block, ..
        } => {
            visit_block(then_block, frame, visit)?;
            if let Some(block) = else_block {
                visit_block(block, frame, visit)?;
            }
        }
        _ => {}
    }
    Ok(())
}
