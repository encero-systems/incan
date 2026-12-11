//! Project literal closure declarations whose capture storage follows directly from checked local types.

use std::collections::BTreeMap;

use incan_semantics_core::IncanType;
use incan_semantics_core::body_ir::{
    Body, CallableTarget, Callee, Operand, OwnershipFact, Rvalue, Statement, StatementKind,
};
use internal_models_native::namespace_nominal_records::{CallableArgumentFacts, ClosureFrameFacts};

use crate::call_arguments::has_defaulted_slots;
use crate::nominal_frames::whole_slot;
use crate::partial_callables::default_flags;
use crate::shared_callables::scalar_capture;
use crate::types::primitive_type;

/// Literal callable and argument selections at reached top-level statements.
#[derive(Default)]
pub(super) struct Projection {
    live: BTreeMap<usize, usize>,
    pub(super) closures: Vec<ClosureFrameFacts>,
    pub(super) arguments: Vec<CallableArgumentFacts>,
}

impl Projection {
    /// Keep a callable locally available until its checked destination changes or its value is dropped.
    pub(super) fn observe(&mut self, owner: &Body, statement: &Statement, position: usize) {
        match &statement.kind {
            StatementKind::Assign { place, rvalue } => {
                let moved = match rvalue {
                    Rvalue::Use(Operand::Place(read)) if read.fact == OwnershipFact::Move => {
                        whole_slot(&read.place).and_then(|source| self.live.remove(&source))
                    }
                    _ => None,
                };
                if let Some(local) = place.local_id() {
                    self.live.remove(&local.index());
                }
                if let Some(closure) = project(owner, statement, position) {
                    self.live.insert(closure.destination, position);
                    self.closures.push(closure);
                } else if let Some((destination, source)) = whole_slot(place).zip(moved) {
                    self.live.insert(destination, source);
                }
            }
            StatementKind::Call {
                destination,
                callee,
                args,
                ..
            } => {
                if !self.live.is_empty()
                    && let Callee::Function(CallableTarget::Named(target)) = callee
                    && target.builtin.is_none()
                    && target.type_args.is_empty()
                    && target.receiver_type.is_none()
                    && let Some(identity) = &target.canonical
                    && !has_defaulted_slots(&target.binding)
                    && let Some(arguments) = target.binding.slot_arguments()
                    && args.len() == arguments.len()
                {
                    for (element, bound) in args.iter().zip(arguments) {
                        if let Some(Operand::Place(read)) = element.as_one()
                            && read.place.projection.is_empty()
                            && let Some(local) = read.place.local_id()
                            && let Some(&source) = self.live.get(&local.index())
                        {
                            self.arguments.push(CallableArgumentFacts {
                                statement: position,
                                start: statement.span.start,
                                target: identity.clone(),
                                slot: bound.slot,
                                source,
                            });
                        }
                    }
                }
                if let Some(local) = destination.as_ref().and_then(|place| place.local_id()) {
                    self.live.remove(&local.index());
                }
            }
            StatementKind::Drop { local } => {
                self.live.remove(&local.index());
            }
            StatementKind::Expr { .. } => {}
            _ => self.live.clear(),
        }
    }
}

/// Capture the stable helper site and the scalar binding locals. Neither evaluator statements nor operands escape.
fn project(owner: &Body, statement: &Statement, position: usize) -> Option<ClosureFrameFacts> {
    let StatementKind::Assign {
        place,
        rvalue: Rvalue::Closure {
            params,
            captured_operands,
            body,
        },
    } = &statement.kind
    else {
        return None;
    };
    let destination = place.local_id()?.index();
    if owner.locals.get(destination).is_none()
        || !place.projection.is_empty()
        || body.function_item
        || body.original_callable.is_some()
        || body
            .native_storage
            .as_ref()
            .is_some_and(|storage| !storage.move_capture)
        || captured_operands.len() != body.capture_locals.len()
    {
        return None;
    }
    for (operand, local) in captured_operands.iter().zip(&body.capture_locals) {
        let binding = owner.locals.get(local.index())?;
        let IncanType::Primitive(ty) = &binding.ty else {
            return None;
        };
        if !scalar_capture(&primitive_type(ty).ok()?) {
            return None;
        }
        if let Operand::Place(read) = operand {
            if !read.place.projection.is_empty()
                || !matches!(
                    read.fact,
                    OwnershipFact::Copy | OwnershipFact::Move | OwnershipFact::Clone
                )
            {
                return None;
            }
            let source = owner.locals.get(read.place.local_id()?.index())?;
            if source.ty != binding.ty {
                return None;
            }
        }
    }
    Some(ClosureFrameFacts {
        statement: position,
        start: statement.span.start,
        destination,
        captures: body.capture_locals.iter().map(|local| local.index()).collect(),
        defaults: default_flags(params),
        consumes: body.consumes_environment,
        send: body.native_storage.as_ref().is_some_and(|storage| storage.send),
        sync: body.native_storage.as_ref().is_some_and(|storage| storage.sync),
    })
}
