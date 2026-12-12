//! Project literal closure declarations whose capture storage follows directly from checked local types.

use std::collections::BTreeMap;

use incan_semantics_core::body_ir::{
    Body, CallableTarget, Callee, LocalOrigin, Operand, OwnershipFact, Rvalue, Statement, StatementKind,
};
use incan_semantics_core::{IncanPrimitiveType, IncanType};
use internal_models_native::namespace_nominal_records::{
    CallableArgumentFacts, CallableArgumentSource, CallableItemFacts, ClosureBranch, ClosureCaptureAccess,
    ClosureCaptureSource, ClosureFrameFacts,
};

use crate::call_arguments::has_defaulted_slots;
use crate::nominal_frames::whole_slot;
use crate::partial_callables::default_flags;
use crate::shared_callables::scalar_capture;
use crate::types::primitive_type;

/// Literal callable and argument selections at reached top-level statements.
#[derive(Default)]
pub(crate) struct Projection {
    live: BTreeMap<usize, usize>,
    separate_evaluator_demands: bool,
    pub(crate) closures: Vec<ClosureFrameFacts>,
    pub(crate) arguments: Vec<CallableArgumentFacts>,
    pub(crate) items: Vec<CallableItemFacts>,
}

impl Projection {
    /// Keep executable role demands in independent namespace records.
    pub(crate) fn for_namespace() -> Self {
        Self {
            separate_evaluator_demands: true,
            ..Self::default()
        }
    }

    /// Keep a callable locally available until its checked destination changes or its value is dropped.
    pub(crate) fn observe(&mut self, owner: &Body, statement: &Statement, position: usize, branches: &[ClosureBranch]) {
        if let Some(item) = crate::callable_item_declarations::checked_named_item(owner, statement, position, branches)
        {
            self.items.push(item);
        }
        if !branches.is_empty() {
            if let Some(closure) = project(owner, statement, position, branches, self.separate_evaluator_demands) {
                self.closures.push(closure);
            }
            return;
        }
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
                if let Some(closure) = project(owner, statement, position, branches, self.separate_evaluator_demands) {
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
                if let Callee::Function(CallableTarget::Named(target)) = callee
                    && target.builtin.is_none()
                    && let Some(identity) = &target.canonical
                    && !has_defaulted_slots(&target.binding)
                {
                    let rust = matches!(identity.origin, incan_semantics_core::SymbolOrigin::RustCrate(_));
                    if rust || target.type_args.is_empty() && target.receiver_type.is_none() {
                        let binding = target.binding.slot_arguments();
                        if binding.is_some_and(|slots| args.len() == slots.len()) || rust && binding.is_none() {
                            for (position_in_call, element) in args.iter().enumerate() {
                                let slot = binding.map_or(position_in_call, |slots| slots[position_in_call].slot);
                                if let Some(Operand::Place(read)) = element.as_one()
                                    && read.place.projection.is_empty()
                                    && let Some(local) = read.place.local_id()
                                    && let Some(source) = self.argument_source(owner, local.index(), rust)
                                {
                                    self.arguments.push(CallableArgumentFacts {
                                        statement: position,
                                        start: statement.span.start,
                                        target: identity.clone(),
                                        slot,
                                        source,
                                    });
                                }
                            }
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

    /// Lend a live closure source or a checked whole local with an independent function-pointer representation.
    fn argument_source(&self, owner: &Body, local: usize, rust: bool) -> Option<CallableArgumentSource> {
        if let Some(&source) = self.live.get(&local) {
            return Some(CallableArgumentSource::Closure(source));
        }
        let binding = owner.locals.get(local)?;
        if !matches!(binding.ty, IncanType::Function { .. })
            || owner
                .callable_representation
                .as_ref()
                .is_some_and(|representation| representation.closure_holding_locals.contains(&binding.id))
        {
            return None;
        }
        if rust && binding.origin == LocalOrigin::Temporary {
            // A temporary from a native expression is not automatically a concrete function pointer.
            return None;
        }
        Some(CallableArgumentSource::Local(local))
    }
}

/// Capture the stable helper site and the binding storage. Neither evaluator statements nor operands escape.
fn project(
    owner: &Body,
    statement: &Statement,
    position: usize,
    branches: &[ClosureBranch],
    separate_evaluator_demands: bool,
) -> Option<ClosureFrameFacts> {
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
    let local = owner.locals.get(destination)?;
    if !branches.is_empty() && local.origin != LocalOrigin::Temporary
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
    let mut capture_sources = Vec::new();
    for (position, (operand, local)) in captured_operands.iter().zip(&body.capture_locals).enumerate() {
        let binding = owner.locals.get(local.index())?;
        let scalar = match &binding.ty {
            IncanType::Primitive(ty) if *ty != IncanPrimitiveType::Str => scalar_capture(&primitive_type(ty).ok()?),
            _ => false,
        };
        let Operand::Place(read) = operand else {
            // A literal already has the binding's value carrier.
            if scalar || binding.ty == IncanType::Primitive(IncanPrimitiveType::Str) {
                continue;
            }
            return None;
        };
        let access = ClosureCaptureAccess::from_ownership(read.fact)?;
        if scalar
            && matches!(access, ClosureCaptureAccess::Copy | ClosureCaptureAccess::Move)
            && read.place.local_id().is_some()
            && read.place.projection.iter().all(|step| {
                matches!(
                    step,
                    incan_semantics_core::body_ir::PlaceElem::Deref
                        | incan_semantics_core::body_ir::PlaceElem::Field { .. }
                )
            })
        {
            // A scalar place read carries no native allocation or copy effect.
            continue;
        }
        let source = whole_slot(&read.place)?;
        capture_sources.push(ClosureCaptureSource {
            position,
            source,
            access,
        });
    }
    let closure = ClosureFrameFacts {
        branches: branches.to_vec(),
        statement: position,
        start: statement.span.start,
        destination,
        captures: body.capture_locals.iter().map(|local| local.index()).collect(),
        shared_text: Vec::new(),
        capture_sources,
        defaults: default_flags(params),
        consumes: body.consumes_environment,
        send: body.native_storage.as_ref().is_some_and(|storage| storage.send),
        sync: body.native_storage.as_ref().is_some_and(|storage| storage.sync),
        formats: if separate_evaluator_demands {
            Vec::new()
        } else {
            crate::nominal_frames::closure_format_uses(owner, &body.stmts)
        },
    };
    Some(closure)
}
