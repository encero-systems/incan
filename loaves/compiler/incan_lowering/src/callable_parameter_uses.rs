//! Record what a generic frame does with each callable parameter, so a caller's omissions resolve without its body.

use std::collections::BTreeMap;

use incan_semantics_core::CanonicalSymbolId;
use incan_semantics_core::IncanType;
use incan_semantics_core::body_ir::{
    ArgumentElement, Body, CallableTarget, Callee, LocalId, Operand, OperandAccess, Statement, StatementKind,
    StorageAccess,
};
use internal_models_native::namespace_nominal_records::CallableParameterUses;

use crate::generic_callable_defaults::{forwards_callable_value, omission_binding, selected_call};

/// The uses of every parameter whose type parameter can close to a concrete callable.
pub(crate) struct ParameterUses {
    parameters: BTreeMap<LocalId, usize>,
    uses: BTreeMap<usize, CallableParameterUses>,
}

impl ParameterUses {
    /// Start one row for each parameter that accepts a concretely selected callable type.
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
        Self { parameters, uses }
    }

    /// Record one statement's calls and writes. Invoking a mutable receiver keeps its selected item, while writing the
    /// slot or lending it to another operation can replace it.
    pub(crate) fn observe<'body>(
        &mut self,
        statement: &Statement,
        declaration: impl FnOnce(&CanonicalSymbolId) -> Option<&'body Body>,
    ) {
        if self.parameters.is_empty() {
            return;
        }
        let mut invoked_receiver = None;
        let mut forwarded_values = Vec::new();
        match &statement.kind {
            StatementKind::Call { callee, args, .. } => {
                invoked_receiver = args.first().and_then(ArgumentElement::as_one).filter(|operand| {
                    let Operand::Place(read) = operand else { return false };
                    read.place.local_id().is_some_and(|local| {
                        self.parameters.contains_key(&local)
                            && selected_call(callee, args, local).is_some_and(|(_, offset)| offset == 1)
                    })
                });
                self.observe_call(callee, args, declaration, &mut forwarded_values);
            }
            StatementKind::Await { .. } | StatementKind::Race { .. } | StatementKind::Yield { .. } => {
                self.replace_all();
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
                    self.replace_all();
                    None
                }
                _ => None,
            };
            if let Some(&parameter) = local.and_then(|local| self.parameters.get(&local)) {
                self.uses.entry(parameter).or_default().mutable = true;
            }
        });
    }

    /// Treat every parameter as replaceable from here on.
    fn replace_all(&mut self) {
        for uses in self.uses.values_mut() {
            uses.mutable = true;
        }
    }

    /// Keep a typed invocation's arity and omitted slots, and the parameters an ordinary generic call forwards.
    fn observe_call<'args, 'body>(
        &mut self,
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
            let Some(&parameter) = read
                .place
                .local_id()
                .filter(|_| read.place.projection.is_empty())
                .and_then(|local| self.parameters.get(&local))
            else {
                continue;
            };
            self.uses
                .entry(parameter)
                .or_default()
                .forwards
                .push((identity.clone(), binding.slot));
            if selected
                .and_then(|body| body.params.get(binding.slot))
                .is_some_and(forwards_callable_value)
            {
                forwarded_values.push(operand);
            }
        }
    }

    /// Hand over the recorded uses by parameter position.
    pub(crate) fn finish(self) -> BTreeMap<usize, CallableParameterUses> {
        self.uses
    }
}
