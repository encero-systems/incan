//! Project callable suppliers and omission uses while the checker still owns executable statements.

use std::collections::{BTreeMap, BTreeSet};

use incan_semantics_core::body_ir::{
    ArgumentElement, Body, CallableTarget, Callee, LocalId, Operand, OperandAccess, Rvalue, Statement, StatementKind,
    StorageAccess,
};
use incan_semantics_core::{CanonicalSymbolId, IncanType};
use internal_models_native::namespace_nominal_records::{
    CallableDefaultInputs, CallableParameterUses, CallableSupplier, CallableSupply,
};

use crate::generic_callable_defaults::{forwards_callable_value, omission_binding, selected_call};

/// Record each immutable item assignment, generic forwarding edge, or direct omission site during the frame walk.
pub(crate) struct CallableDefaultProjection {
    parameters: BTreeMap<LocalId, usize>,
    uses: BTreeMap<usize, CallableParameterUses>,
    named: BTreeMap<LocalId, (CanonicalSymbolId, Vec<IncanType>)>,
    reassigned: BTreeSet<LocalId>,
    supplies: BTreeMap<usize, Vec<(usize, LocalId)>>,
}

impl CallableDefaultProjection {
    /// Limit omission witnesses to checked parameter slots that accept a concretely selected callable type.
    pub(crate) fn new(body: &Body) -> Self {
        let parameters: BTreeMap<_, _> = body
            .params
            .iter()
            .enumerate()
            .filter_map(|(slot, parameter)| {
                matches!(parameter.ty, IncanType::TypeVar(_)).then_some((parameter.local, slot))
            })
            .collect();
        let uses = parameters
            .values()
            .map(|&slot| (slot, CallableParameterUses::default()))
            .collect();
        Self {
            parameters,
            uses,
            named: BTreeMap::new(),
            reassigned: BTreeSet::new(),
            supplies: BTreeMap::new(),
        }
    }

    /// Project checked operations on whole locals. Invoking a mutable receiver preserves its selected item, while
    /// writing the slot or lending it to another operation can replace the supplier.
    pub(crate) fn observe<'body>(
        &mut self,
        statement: &Statement,
        declaration: impl FnOnce(&CanonicalSymbolId) -> Option<&'body Body>,
    ) {
        let mut invoked_receiver = None;
        let mut forwarded_values = Vec::new();
        match &statement.kind {
            StatementKind::Assign {
                place,
                rvalue:
                    Rvalue::Closure {
                        captured_operands,
                        body,
                        ..
                    },
            } if body.function_item && captured_operands.is_empty() && body.capture_locals.is_empty() => {
                if let Some(local) = place.local_id().filter(|_| place.projection.is_empty())
                    && let [
                        Statement {
                            kind:
                                StatementKind::Call {
                                    callee: Callee::Function(CallableTarget::Named(target)),
                                    ..
                                },
                            ..
                        },
                    ] = body.stmts.as_slice()
                    && target.builtin.is_none()
                    && let Some(identity) = &target.canonical
                    && self
                        .named
                        .insert(local, (identity.clone(), target.type_args.clone()))
                        .is_some()
                {
                    self.reassigned.insert(local);
                }
            }
            StatementKind::Call { callee, args, .. } => {
                invoked_receiver = args.first().and_then(ArgumentElement::as_one).filter(|operand| {
                    let Operand::Place(read) = operand else { return false };
                    read.place.local_id().is_some_and(|local| {
                        self.parameters.contains_key(&local)
                            && selected_call(callee, args, local).is_some_and(|(_, offset)| offset == 1)
                    })
                });
                self.observe_call(statement.span.start, callee, args, declaration, &mut forwarded_values);
            }
            StatementKind::Await { .. } | StatementKind::Race { .. } | StatementKind::Yield { .. } => {
                for &parameter in self.parameters.values() {
                    self.uses.entry(parameter).or_default().mutable = true;
                }
            }
            _ => {}
        }
        statement.kind.visit_storage_accesses(|access| {
            let local = match access {
                StorageAccess::Destination(place) => place.local_id(),
                StorageAccess::Operand(operand @ Operand::Place(read), OperandAccess::Write)
                    if !invoked_receiver.is_some_and(|receiver| std::ptr::eq(receiver, operand))
                        && !forwarded_values.iter().any(|value| std::ptr::eq(*value, operand)) =>
                {
                    read.place.local_id()
                }
                StorageAccess::Unsupported => {
                    for facts in self.uses.values_mut() {
                        facts.mutable = true;
                    }
                    None
                }
                _ => None,
            };
            if let Some(local) = local {
                if let Some(&parameter) = self.parameters.get(&local) {
                    self.uses.entry(parameter).or_default().mutable = true;
                }
                if !matches!(&statement.kind, StatementKind::Assign { rvalue: Rvalue::Closure { body, .. }, .. } if body.function_item) {
                    self.reassigned.insert(local);
                }
            }
        });
    }

    /// Keep a typed invocation's arity and the written argument positions of an ordinary generic call.
    fn observe_call<'args, 'body>(
        &mut self,
        start: usize,
        callee: &Callee,
        args: &'args [ArgumentElement],
        declaration: impl FnOnce(&CanonicalSymbolId) -> Option<&'body Body>,
        forwarded_values: &mut Vec<&'args Operand>,
    ) {
        for (&local, &parameter) in &self.parameters {
            if let Some((binding, _)) = selected_call(callee, args, local)
                && let Some((required, omitted)) = omission_binding(binding)
            {
                self.uses
                    .entry(parameter)
                    .or_default()
                    .invokes
                    .push((required, omitted.to_vec()));
            }
        }
        let Callee::Function(CallableTarget::Named(target)) = callee else {
            return;
        };
        let Some(identity) = target
            .canonical
            .as_ref()
            .filter(|_| target.receiver_type.is_none() && !target.type_args.is_empty())
        else {
            return;
        };
        let Some(bindings) = target.binding.slot_arguments() else {
            return;
        };
        let selected = declaration(identity);
        for (binding, argument) in bindings.iter().zip(args) {
            let Some(operand @ Operand::Place(read)) = argument.as_one() else {
                continue;
            };
            let Some(local) = read.place.local_id().filter(|_| read.place.projection.is_empty()) else {
                continue;
            };
            if let Some(&parameter) = self.parameters.get(&local) {
                self.uses
                    .entry(parameter)
                    .or_default()
                    .forwards
                    .push((identity.clone(), binding.slot));
            }
            if self.parameters.contains_key(&local) || self.named.contains_key(&local) {
                self.supplies.entry(start).or_default().push((binding.slot, local));
                if selected
                    .and_then(|body| body.params.get(binding.slot))
                    .is_some_and(forwards_callable_value)
                {
                    forwarded_values.push(operand);
                }
            }
        }
    }

    /// Bind each call-site supplier only if its checked local still has one immutable declaration.
    pub(crate) fn finish(self) -> CallableDefaultInputs {
        let supplies = self
            .supplies
            .into_iter()
            .filter_map(|(site, slots)| {
                let slots = slots
                    .into_iter()
                    .filter_map(|(parameter, local)| {
                        let source = if let Some(&slot) = self.parameters.get(&local) {
                            if self.uses.get(&slot).is_some_and(|uses| uses.mutable) {
                                return None;
                            }
                            CallableSupplier::Forwarded(slot)
                        } else {
                            let target = self.named.get(&local).filter(|_| !self.reassigned.contains(&local))?;
                            CallableSupplier::Named(target.0.clone(), target.1.clone())
                        };
                        Some(CallableSupply { parameter, source })
                    })
                    .collect::<Vec<_>>();
                (!slots.is_empty()).then_some((site, slots))
            })
            .collect();
        CallableDefaultInputs {
            parameters: self.uses,
            supplies,
        }
    }
}
