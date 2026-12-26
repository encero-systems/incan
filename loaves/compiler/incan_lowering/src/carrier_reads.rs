//! Ordered carrier requirements of statements, independent of executable lowering.

use std::borrow::Cow;
use std::collections::{BTreeSet, HashSet};
use std::convert::Infallible;

use incan_semantics_core::body_ir::{
    AggregateKind, Block, Body, CallableParamDefault, CallableTarget, Callee, Constant, LocalDecl, Operand, Rvalue,
    StatementKind,
};
use incan_semantics_core::{CanonicalSymbolId, IncanType, SemanticSourceTargetKind};
use internal_models_native::namespace_nominal_records::FrameCarrierRead;

use crate::constructor_fields::ConstructorFields;
use crate::frame_storage_inputs::FrameStorage;
use crate::hashed_walks::{polled_collection, walked_collection};
use crate::nominal_frames::closed_arguments;
use crate::static_matches::pattern_locals;

/// One borrow into the original statements or their independently published carrier facts.
pub(crate) enum CarrierRead<'a> {
    Call(&'a CanonicalSymbolId, &'a [IncanType], bool),
    Argument(Cow<'a, IncanType>),
    Iteration(Option<usize>),
    MatchBinding(usize),
    /// The checked type of this local names the collections that a native hash iterator walks.
    StoredWalk(usize),
}

/// The frame facts that select an iteration's carrier.
struct CarrierFrame<'a, 'frame> {
    /// Slots whose iterator consumes its list.
    taking: &'frame BTreeSet<i64>,
    locals: &'a [LocalDecl],
    constructors: &'frame ConstructorFields<'a>,
    /// One field demand per checked native owner and destination type within this frame.
    constructed: &'frame mut HashSet<(&'a CanonicalSymbolId, Option<&'a IncanType>)>,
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
            Self::Argument(ty) => FrameCarrierRead::Argument(ty.into_owned()),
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
            FrameCarrierRead::Argument(ty) => Self::Argument(Cow::Borrowed(ty)),
            FrameCarrierRead::Iteration(item) => Self::Iteration(*item),
            FrameCarrierRead::MatchBinding(local) => Self::MatchBinding(*local),
            FrameCarrierRead::StoredWalk(local) => Self::StoredWalk(*local),
        }
    }
}

/// Capture carrier inputs without retaining a second statement tree.
pub(crate) fn record_carrier_reads<'a>(body: &'a Body, constructors: &ConstructorFields<'a>) -> Vec<FrameCarrierRead> {
    let mut reads = Vec::new();
    let _: Result<(), Infallible> = visit_carrier_reads(body, constructors, &mut |read| {
        reads.push(read.record());
        Ok(())
    });
    reads
}

/// Visit each carrier-producing operation in the same order used to assign native layout slots.
pub(crate) fn visit_carrier_reads<'a, E>(
    body: &'a Body,
    constructors: &ConstructorFields<'a>,
    visit: &mut impl FnMut(CarrierRead<'a>) -> Result<(), E>,
) -> Result<(), E> {
    let taking = FrameStorage::taking_slots(body);
    let mut constructed = HashSet::new();
    let mut frame = CarrierFrame {
        taking: &taking,
        locals: &body.locals,
        constructors,
        constructed: &mut constructed,
    };
    visit_block(&body.block, &mut frame, visit)?;
    // A deferred default lowers in the frame of each call that omits it, but its statements address this body's local
    // table, so its carriers are this body's demands, as a closure's are.
    for parameter in &body.params {
        if let CallableParamDefault::Source(computation) = &parameter.default {
            let taking = FrameStorage::of_closure(&computation.stmts, Some(&computation.result)).taking;
            let mut default = CarrierFrame {
                taking: &taking,
                locals: &body.locals,
                constructors,
                constructed: frame.constructed,
            };
            for statement in &computation.stmts {
                visit_statement(&statement.kind, &mut default, visit)?;
            }
        }
    }
    Ok(())
}

/// Visit a nested checked block without allocating its carrier demands.
fn visit_block<'a, E>(
    block: &'a Block,
    frame: &mut CarrierFrame<'a, '_>,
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
    frame: &mut CarrierFrame<'a, '_>,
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
                    visit(CarrierRead::Argument(Cow::Borrowed(ty)))?;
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
                } else if frame.locals.get(local.index()).is_some_and(|local| {
                    walked_collection(&local.ty)
                        .or_else(|| polled_collection(&local.ty))
                        .is_some()
                }) {
                    visit(CarrierRead::StoredWalk(local.index()))?;
                }
            }
        }
        StatementKind::Assign {
            place,
            rvalue: Rvalue::Aggregate(AggregateKind::Constructor(target), _),
        } => {
            let destination = place
                .local_id()
                .and_then(|local| frame.locals.get(local.index()))
                .map(|local| &local.ty);
            if let Some(owner) = &target.canonical
                && frame.constructed.insert((owner, destination))
            {
                for ty in frame.constructors.types(target, destination) {
                    visit(CarrierRead::Argument(ty))?;
                }
            }
        }
        // A closure's loops run in the closure's own frame, but its locals are in the body's table.
        StatementKind::Assign {
            rvalue: Rvalue::Closure { params, body, .. },
            ..
        } => {
            for parameter in params {
                if !matches!(
                    parameter.default,
                    incan_semantics_core::body_ir::CallableParamDefault::Required
                ) {
                    visit(CarrierRead::Argument(Cow::Owned(
                        crate::callable_optionals::optional_input(parameter.ty.clone()),
                    )))?;
                }
            }
            let taking = FrameStorage::of_closure(&body.stmts, None).taking;
            let mut closure = CarrierFrame {
                taking: &taking,
                locals: frame.locals,
                constructors: frame.constructors,
                constructed: frame.constructed,
            };
            for statement in &body.stmts {
                visit_statement(&statement.kind, &mut closure, visit)?;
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
        StatementKind::Assert {
            kind: incan_semantics_core::body_ir::AssertionKind::Raises { .. },
            message: Some(Operand::Place(message)),
            ..
        } if message
            .place
            .local_id()
            .and_then(|local| frame.locals.get(local.index()))
            .is_some_and(|local| {
                matches!(&local.ty, IncanType::Function { params, return_type } if params.is_empty()
                && **return_type == IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Str))
            }) =>
        {
            visit(CarrierRead::Argument(Cow::Owned(
                crate::assertion_messages::failure_type(),
            )))?;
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
