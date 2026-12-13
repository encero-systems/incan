//! Ordered carrier requirements of statements, independent of executable lowering.

use std::convert::Infallible;

use incan_semantics_core::body_ir::{Block, Body, CallableTarget, Callee, Constant, Operand, Rvalue, StatementKind};
use incan_semantics_core::{CanonicalSymbolId, IncanType, SemanticSourceTargetKind};
use internal_models_native::namespace_nominal_records::FrameCarrierRead;

use crate::frame_storage_inputs::FrameStorageProjection;
use crate::nominal_frames::closed_arguments;
use crate::static_matches::pattern_locals;

/// One borrow into the original statements or their independently published carrier facts.
pub(crate) enum CarrierRead<'a> {
    Call(&'a CanonicalSymbolId, &'a [IncanType], bool),
    Argument(&'a IncanType),
    Iteration(Option<usize>),
    MatchBinding(usize),
    StoredWalk(usize),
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
pub(crate) fn record_carrier_reads(body: &Body, taking: &[i64]) -> Vec<FrameCarrierRead> {
    let mut reads = Vec::new();
    let _: Result<(), Infallible> = visit_block(&body.block, taking, &mut |read| {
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
    let taking = FrameStorageProjection::taking_slots(body);
    visit_block(&body.block, &taking, visit)
}

/// Visit a nested checked block without allocating its carrier demands.
fn visit_block<'a, E>(
    block: &'a Block,
    taking: &[i64],
    visit: &mut impl FnMut(CarrierRead<'a>) -> Result<(), E>,
) -> Result<(), E> {
    for statement in &block.stmts {
        visit_statement(&statement.kind, taking, visit)?;
    }
    Ok(())
}

/// Project the carrier-bearing fields of one checked statement and visit its child blocks.
fn visit_statement<'a, E>(
    kind: &'a StatementKind,
    taking: &[i64],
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
                && taking.contains(&(i64::from(local.0) + 1))
            {
                visit(CarrierRead::Iteration(
                    destination.local_id().map(|local| local.index()),
                ))?;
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
                    visit_statement(&statement.kind, taking, visit)?;
                }
            }
        }
        StatementKind::Race { arms, .. } => {
            for arm in arms {
                visit_block(&arm.body, taking, visit)?;
            }
        }
        StatementKind::Loop { body } | StatementKind::UnsafeRegion { body, .. } => {
            visit_block(body, taking, visit)?;
        }
        StatementKind::If {
            then_block, else_block, ..
        } => {
            visit_block(then_block, taking, visit)?;
            if let Some(block) = else_block {
                visit_block(block, taking, visit)?;
            }
        }
        _ => {}
    }
    Ok(())
}
