//! Close invocation operands and results against the selected native target.

use incan_mir_plan_native::operation_recipe::{
    OperandAccess, OperandSource, OperationEffect, OperationOperand, OperationRecipe, OperationResult, OperationRoute,
};
use incan_mir_plan_native::{Callee, CalleeKind, PlanType, SourceSpan};
use internal_models_native::namespace_operation_sites::OperationAddress;

use super::OperationClosure;

impl OperationClosure {
    /// Close the value ABI and both positions of every ordinary written argument.
    pub(crate) fn dynamic_call(
        &mut self,
        address: OperationAddress,
        call: &internal_models_native::namespace_nominal_records::NativeCallFacts,
        receiver: incan_mir_plan_native::operation_recipe::DynamicReceiver,
        signature: Vec<incan_mir_plan_native::PlanType>,
    ) -> Result<(), String> {
        use incan_mir_plan_native::operation_recipe::{CallOperation, DynamicReceiver};
        let (_, inputs) = signature.split_last().ok_or("checked callable has no result carrier")?;
        let local = call.receiver.ok_or("checked callable has no callee slot")?;
        let callee = OperationOperand {
            source: OperandSource::Local(local),
            access: match receiver {
                DynamicReceiver::Value => OperandAccess::Copy,
                DynamicReceiver::OwnedClosure | DynamicReceiver::BorrowingClosure => OperandAccess::Shared,
                DynamicReceiver::ExclusiveClosure => OperandAccess::Exclusive,
            },
            ty: None,
        };
        let arguments = call.operands.iter().enumerate().map(|(written, input)| {
            (
                input.parameter,
                OperandSource::Written(written),
                OperandAccess::Materialize,
                None,
            )
        });
        let operands = written_call_operands(inputs.len(), Some(callee), arguments)?;
        self.table.operations.push(OperationRecipe {
            address,
            route: OperationRoute::Call(CallOperation::Dynamic {
                callee: 0,
                signature,
                receiver,
            }),
            operands,
            result: call.result.map_or(OperationResult::None, OperationResult::Local),
        });
        Ok(())
    }

    /// Close ordinary Rust linkage and written-to-bound operands from the same metadata signature.
    pub(crate) fn external_call(
        &mut self,
        address: Option<OperationAddress>,
        call: &internal_models_native::namespace_nominal_records::NativeCallFacts,
        external: &incan_mir_plan_native::ExternalFunction,
    ) -> Result<(), String> {
        use incan_mir_plan_native::operation_recipe::CallOperation;
        let Some(address) = address.filter(|_| {
            call.uses_positioned_rust_abi()
                && !matches!(external.return_type, incan_mir_plan_native::PlanType::Future(_))
                && call.operands.len() == external.parameters.len()
        }) else {
            return Ok(());
        };
        let arguments = call.operands.iter().enumerate().map(|(written, input)| {
            (
                input.parameter,
                OperandSource::Written(written),
                OperandAccess::Materialize,
                external.parameters.get(input.parameter).cloned(),
            )
        });
        let operands = written_call_operands(external.parameters.len(), None, arguments)?;
        let effect = self.external_effect(external);
        self.table.operations.push(OperationRecipe {
            address,
            route: OperationRoute::Call(CallOperation::Declared(effect)),
            operands,
            result: OperationResult::Temporary(external.return_type.clone()),
        });
        Ok(())
    }

    /// Issue each distinct native call in this scope's roster once at the scope's entry site. A fixed runtime call's
    /// ABI does not depend on the operands it is given, so lowering claims it there by its target, from the same
    /// declaration the roster holds, wherever no checked address closes it.
    pub(crate) fn declared_natives<'a>(
        &mut self,
        externals: impl IntoIterator<Item = &'a incan_mir_plan_native::ExternalFunction>,
    ) {
        use internal_models_native::namespace_operation_sites::{LexicalComponent, LexicalSite, OperationInput};
        let mut issued: Vec<&incan_mir_plan_native::ExternalFunction> = Vec::new();
        for external in externals {
            if !issued.iter().any(|seen| {
                seen.path == external.path
                    && seen.type_arguments == external.type_arguments
                    && seen.parameters == external.parameters
                    && seen.return_type == external.return_type
            }) {
                issued.push(external);
            }
        }
        if issued.is_empty() {
            return;
        }
        let entry = LexicalSite {
            parent: None,
            component: LexicalComponent::Entry,
        };
        let mut sites = self.table.sites.iter().chain(&self.nested_sites);
        let site = match sites.position(|site| *site == entry) {
            Some(position) => internal_models_native::namespace_operation_sites::SiteOrdinal(position),
            None => self.nested_site(None, LexicalComponent::Entry),
        };
        for (position, external) in issued.into_iter().enumerate() {
            let address = OperationAddress {
                site,
                input: OperationInput::Element(position),
            };
            self.declared_call(address, external, OperandAccess::Materialize);
        }
    }

    /// Close a compiler-selected native call from the same declaration it adds to the frame's roster. Each written
    /// operand fills the declared parameter at its own position.
    pub(crate) fn declared_call(
        &mut self,
        address: OperationAddress,
        external: &incan_mir_plan_native::ExternalFunction,
        access: OperandAccess,
    ) {
        let effect = self.external_effect(external);
        self.written_call(
            address,
            effect,
            &external.parameters,
            access,
            external.return_type.clone(),
        );
    }

    /// Lend a compiler-issued helper the frame's executable reads by its checked name, without a call recipe of its
    /// own.
    pub(crate) fn lend_helper(&mut self, helper: usize) {
        let lent = OperationEffect::Helper {
            position: helper,
            evaluator: None,
        };
        if !self.table.effects.contains(&lent) {
            self.table.effects.push(lent);
        }
    }

    /// Close a call through the compiler-issued helper declared at `helper` in the frame's helper inventory. The
    /// helper's own header holds its ABI, so the executable reads it from the declaration instead of selecting it.
    pub(crate) fn declared_helper_call(&mut self, address: OperationAddress, helper: usize) {
        use incan_mir_plan_native::operation_recipe::CallOperation;
        let effect = self.table.effects.len();
        self.table.effects.push(OperationEffect::Helper {
            position: helper,
            evaluator: None,
        });
        self.table.operations.push(OperationRecipe {
            address,
            route: OperationRoute::Call(CallOperation::Declared(effect)),
            operands: Vec::new(),
            result: OperationResult::None,
        });
    }

    /// Close a compiler-selected source root with the same written operand rule as a declared native call.
    pub(crate) fn planned_root_call(
        &mut self,
        address: OperationAddress,
        name: String,
        (parameters, access): (&[PlanType], OperandAccess),
        result: PlanType,
        span: &SourceSpan,
    ) {
        let effect = self.table.effects.len();
        self.table.effects.push(OperationEffect::Target {
            callee: Callee {
                kind: CalleeKind::Planned(name),
                span: span.clone(),
            },
            external: None,
            declaration: None,
        });
        self.written_call(address, effect, parameters, access, result);
    }

    /// Bind each written operand to the parameter at its own position and retain the declared result ABI.
    fn written_call(
        &mut self,
        address: OperationAddress,
        effect: usize,
        parameters: &[PlanType],
        access: OperandAccess,
        result: PlanType,
    ) {
        use incan_mir_plan_native::operation_recipe::CallOperation;
        let operands = parameters
            .iter()
            .enumerate()
            .map(|(written, ty)| OperationOperand {
                source: OperandSource::Written(written),
                access,
                ty: Some(ty.clone()),
            })
            .collect();
        self.table.operations.push(OperationRecipe {
            address,
            route: OperationRoute::Call(CallOperation::Declared(effect)),
            operands,
            result: OperationResult::Temporary(result),
        });
    }

    /// Retain the selected source ABI in its bound slots after preparing the same written inputs. The checked call's
    /// `receiver_slots` leading slots name the invoked callable value, so the callee's slots follow them.
    pub(crate) fn source_call(
        &mut self,
        address: OperationAddress,
        (call, receiver_slots): (
            &internal_models_native::namespace_nominal_records::NativeCallFacts,
            usize,
        ),
        name: String,
        (parameters, defaults): (Vec<SourceParameter>, Vec<SourceParameter>),
        result: incan_mir_plan_native::PlanType,
        span: &incan_mir_plan_native::SourceSpan,
    ) -> Result<(), String> {
        let count = parameters.len() + defaults.len();
        if call
            .operands
            .iter()
            .map(|input| input.parameter)
            .chain(call.defaults.iter().copied())
            .any(|slot| slot < receiver_slots)
        {
            return Err("checked callable has an invalid bound slot".into());
        }
        let written = call
            .operands
            .iter()
            .zip(parameters)
            .enumerate()
            .map(|(written, (input, (ty, access)))| {
                (
                    input.parameter - receiver_slots,
                    OperandSource::Written(written),
                    source_input_access(access),
                    Some(ty),
                )
            });
        let omitted = call
            .defaults
            .iter()
            .map(|slot| slot - receiver_slots)
            .zip(defaults)
            .map(|(slot, (ty, access))| {
                (
                    slot,
                    OperandSource::Default(slot),
                    source_input_access(access),
                    Some(ty),
                )
            });
        let operands = written_call_operands(count, None, written.chain(omitted))?;
        self.planned_call(address, name, operands, result, span);
        Ok(())
    }

    /// Close the checked receiver loan and written bindings sharing this source method's declaration.
    pub(crate) fn receiver_call(
        &mut self,
        address: OperationAddress,
        call: &internal_models_native::namespace_nominal_records::NativeCallFacts,
        name: String,
        (slot, receiver): (usize, PlanType),
        parameters: Vec<SourceParameter>,
        result: PlanType,
        span: &SourceSpan,
    ) -> Result<(), String> {
        let access = match receiver {
            PlanType::ModelRef(..) | PlanType::EnumRef(..) => OperandAccess::Shared,
            PlanType::ModelMutRef(..) | PlanType::EnumMutRef(..) => OperandAccess::Exclusive,
            _ => return Err("checked source receiver has an incompatible native loan".into()),
        };
        let receiver = OperationOperand {
            source: OperandSource::Local(slot),
            access,
            ty: Some(receiver),
        };
        let count = parameters.len();
        let ordinary = call.ordinary_operands();
        if ordinary.len() != count {
            return Err("checked source method lost a written parameter".into());
        }
        let written = ordinary
            .iter()
            .zip(parameters)
            .enumerate()
            .map(|(position, (input, (ty, access)))| {
                // The checked receiver witness proves that each other bound parameter follows slot zero.
                (
                    input.parameter - 1,
                    OperandSource::Written(position),
                    source_input_access(access),
                    Some(ty),
                )
            });
        let operands = written_call_operands(count, Some(receiver), written)?;
        self.planned_call(address, name, operands, result, span);
        Ok(())
    }

    /// Record a source invocation whose signature and operand instructions have already been closed.
    fn planned_call(
        &mut self,
        address: OperationAddress,
        name: String,
        operands: Vec<OperationOperand>,
        result: PlanType,
        span: &SourceSpan,
    ) {
        use incan_mir_plan_native::operation_recipe::CallOperation;

        let effect = self.table.effects.len();
        self.table.effects.push(OperationEffect::Target {
            callee: Callee {
                kind: CalleeKind::Planned(name),
                span: span.clone(),
            },
            external: None,
            declaration: None,
        });
        self.table.operations.push(OperationRecipe {
            address,
            route: OperationRoute::Call(CallOperation::Declared(effect)),
            operands,
            result: OperationResult::Temporary(result),
        });
    }
}

type SourceParameter = (incan_mir_plan_native::PlanType, incan_semantics_core::IncanInputAccess);

/// Keep authored and inferred input access distinct at the selected source operand boundary.
fn source_input_access(access: incan_semantics_core::IncanInputAccess) -> OperandAccess {
    use incan_semantics_core::IncanInputAccess;
    match access {
        IncanInputAccess::Inferred => OperandAccess::Materialize,
        IncanInputAccess::Shared => OperandAccess::Shared,
        IncanInputAccess::Exclusive => OperandAccess::Exclusive,
        IncanInputAccess::Owned => OperandAccess::OwnedInput,
        IncanInputAccess::InferredShared => OperandAccess::InferredShared,
    }
}

/// Place checked written and omitted coordinates in their selected ABI slots.
fn written_call_operands(
    count: usize,
    receiver: Option<OperationOperand>,
    inputs: impl Iterator<
        Item = (
            usize,
            OperandSource,
            OperandAccess,
            Option<incan_mir_plan_native::PlanType>,
        ),
    >,
) -> Result<Vec<OperationOperand>, String> {
    let offset = usize::from(receiver.is_some());
    let mut arguments = receiver
        .map(Some)
        .into_iter()
        .chain(std::iter::repeat_with(|| None).take(count))
        .collect::<Vec<_>>();
    for (bound, source, access, ty) in inputs {
        let argument = arguments
            .get_mut(bound + offset)
            .ok_or("checked callable has an invalid bound slot")?;
        if argument.replace(OperationOperand { source, access, ty }).is_some() {
            return Err("checked callable binds a parameter twice".into());
        }
    }
    arguments
        .into_iter()
        .collect::<Option<_>>()
        .ok_or("checked callable left a parameter unbound".into())
}
