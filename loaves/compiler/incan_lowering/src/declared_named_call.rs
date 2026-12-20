//! Emit directly admitted calls from their selected ABI and written argument bindings.

use incan_mir_plan_native::operation_recipe::{
    CallOperation, OperandAccess, OperandSource, OperationEffect, OperationOperand, OperationRecipe, OperationResult,
    OperationRoute,
};
use incan_mir_plan_native::{CalleeKind, ExternalFunction, Operand, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{
    ArgumentBinding, ArgumentElement, Body, BodyIrModule, BoundArgument, LoafCallable, NamedCallableTarget, Place,
};
use incan_semantics_core::{IncanInputAccess, SemanticSourceTargetKind, SymbolOrigin};
use internal_models_native::namespace_operation_sites::OperationInput;

use super::emit_instantiated_external;
use crate::call_arguments::{CallFrame, call_argument_operand};
use crate::frame::Builder;
use crate::helper_sites::HelperSite;
use crate::list_methods::call_destination;
use crate::operation_cursor::OperationClaim;

/// Identify a direct metadata call while diagnosing the absence of its admitted operation.
pub(super) fn expects_recipe(
    callable: &LoafCallable,
    target: &NamedCallableTarget,
    arguments: &[ArgumentElement],
) -> bool {
    callable.canonical.kind == SemanticSourceTargetKind::RustItem
        && matches!(callable.canonical.origin, SymbolOrigin::RustCrate(_))
        && callable.type_parameters.is_empty()
        && callable.declaration_frame().is_none()
        && !crate::nominal_frames::future_result_type(&callable.return_type)
        && callable.parameters.len() == arguments.len()
        && crate::nominal_frames::fixed_written_arguments(target, arguments)
}

/// Verify each written input against the admitted binding before materializing any native argument.
pub(crate) fn lower(
    builder: &mut Builder,
    claim: &OperationClaim,
    target: &NamedCallableTarget,
    arguments: &[ArgumentElement],
    destination: &Option<Place>,
    span: &SourceSpan,
) -> Result<(), String> {
    let declaration = claimed_external(claim, span)?;
    let operands = closed_operands(builder, claim.recipe(), target, arguments, span, None)?;
    let output = call_destination(builder, destination, declaration.return_type.clone(), span)?;
    emit_instantiated_external(builder, declaration, operands, output)
}

/// Rebuild the declared native signature from the claim's target, operand carriers and result ABI, so the emitted
/// call and the frame's roster entry are the one value declaration preparation selected.
pub(crate) fn claimed_external(claim: &OperationClaim, span: &SourceSpan) -> Result<ExternalFunction, String> {
    let (callee, result) = closed_signature(claim)?;
    let (path, type_arguments) = match callee {
        CalleeKind::External(path) => (path.clone(), Vec::new()),
        CalleeKind::Instantiated(path, types) => (path.clone(), types.clone()),
        _ => return Err("native declared call has an incompatible target".into()),
    };
    let parameters = claim
        .recipe()
        .operands
        .iter()
        .map(|operand| {
            operand
                .ty
                .as_ref()
                .cloned()
                .ok_or("native declared call lost a parameter ABI")
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ExternalFunction {
        path,
        type_arguments,
        parameters,
        return_type: result.clone(),
        span: span.clone(),
    })
}

/// Emit the claimed native call with already materialized operands, retaining its declaration in the roster.
pub(crate) fn emit_claimed_external(
    builder: &mut Builder,
    claim: &OperationClaim,
    operands: Vec<Operand>,
    output: incan_mir_plan_native::Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let declaration = claimed_external(claim, span)?;
    if declaration.parameters.len() != operands.len() {
        return Err("native declared call has an incompatible operand count".into());
    }
    emit_instantiated_external(builder, declaration, operands, output)
}

/// Call the admitted source owner while preserving the original result and explicit input profile.
pub(crate) fn lower_source(
    module: &BodyIrModule,
    builder: &mut Builder,
    claim: &OperationClaim,
    frame: CallFrame<'_>,
    target: &NamedCallableTarget,
    arguments: &[ArgumentElement],
    destination: &Option<Place>,
    span: &SourceSpan,
) -> Result<(), String> {
    let (callee, result) = closed_signature(claim)?;
    if !matches!(callee, CalleeKind::Planned(_)) {
        return Err("native source call has an incompatible target".into());
    }
    let operands = closed_operands(
        builder,
        claim.recipe(),
        target,
        arguments,
        span,
        Some((module, frame.signature)),
    )?;
    crate::explicit_arguments::validate_source_input_call(module, builder, frame)?;
    let output = call_destination(builder, destination, result.clone(), span)?;
    crate::callable_calls::lower_callable_result(builder, callee.clone(), operands, output, result.clone(), span)
}

/// Borrow the target and result ABI from the same declared call occurrence.
pub(crate) fn closed_signature(claim: &OperationClaim) -> Result<(&CalleeKind, &PlanType), String> {
    let recipe = claim.recipe();
    let OperationRoute::Call(CallOperation::Declared(effect)) = recipe.route else {
        return Err("native named call has an incompatible recipe".into());
    };
    let Some(OperationEffect::Target { callee, .. }) = claim.effects().get(effect) else {
        return Err("native named call has no declared effect".into());
    };
    let OperationResult::Temporary(result) = &recipe.result else {
        return Err("native named call has no declared result ABI".into());
    };
    Ok((&callee.kind, result))
}

/// Check the exact named binding before materializing any admitted carrier.
fn closed_operands(
    builder: &mut Builder,
    recipe: &OperationRecipe,
    target: &NamedCallableTarget,
    arguments: &[ArgumentElement],
    span: &SourceSpan,
    source: Option<(&BodyIrModule, &Body)>,
) -> Result<Vec<Operand>, String> {
    let mode = if source.is_some() {
        if !crate::nominal_frames::positioned_free_arguments(target, arguments) {
            return Err("native named call has an incompatible binding".into());
        }
        InvocationInputs::Source { offset: 0 }
    } else {
        InvocationInputs::Native
    };
    DeclaredInputs::new(&target.binding, arguments, &recipe.operands, mode)?.materialize(builder, span, source)
}

/// The argument action and existing helper slot numbering of one invocation.
#[derive(Clone, Copy)]
enum InvocationInputs {
    Native,
    Source { offset: usize },
}

/// An admitted written-to-bound map, ready to materialize after any separate receiver loan.
pub(crate) struct DeclaredInputs<'a> {
    written: &'a [ArgumentElement],
    instructions: &'a [OperationOperand],
    slots: Option<&'a [BoundArgument]>,
    defaults: &'a [usize],
    mode: InvocationInputs,
}

impl<'a> DeclaredInputs<'a> {
    /// Check a method's ordinary arguments independently of its first receiver slot.
    pub(crate) fn method(
        binding: &'a ArgumentBinding,
        written: &'a [ArgumentElement],
        instructions: &'a [OperationOperand],
    ) -> Result<Self, String> {
        Self::new(binding, written, instructions, InvocationInputs::Source { offset: 1 })
    }

    /// Check every written and omitted slot without creating a temporary or evaluating an argument.
    fn new(
        binding: &'a ArgumentBinding,
        written: &'a [ArgumentElement],
        instructions: &'a [OperationOperand],
        mode: InvocationInputs,
    ) -> Result<Self, String> {
        let slots = binding.slot_arguments();
        let defaults = match binding {
            ArgumentBinding::Resolved { defaulted_slots, .. }
            | ArgumentBinding::ResolvedDeclarationOrder { defaulted_slots, .. } => defaulted_slots.as_slice(),
            ArgumentBinding::UnresolvedPositional => &[],
        };
        let native = matches!(mode, InvocationInputs::Native);
        if instructions.len() != written.len() + defaults.len()
            || slots.is_some_and(|slots| slots.len() != written.len())
            || written.iter().any(|argument| argument.as_one().is_none())
            || !defaults.is_empty() && !matches!(mode, InvocationInputs::Source { offset: 0 })
        {
            return Err("native call has an incompatible binding".into());
        }
        let inputs = Self {
            written,
            instructions,
            slots,
            defaults,
            mode,
        };
        let declaration_order = matches!(binding, ArgumentBinding::ResolvedDeclarationOrder { .. });
        for position in 0..written.len() {
            let slot = inputs.slot(position);
            if declaration_order && position > 0 && inputs.slot(position - 1) >= slot {
                return Err("unsupported Body IR binding outside declaration order".into());
            }
            if !instructions.get(slot).is_some_and(|operand| {
                operand.source == OperandSource::Written(position)
                    && operand.ty.is_some()
                    && input_access(&operand.access, native).is_some()
            }) {
                return Err("native call changed a written operand position or ABI".into());
            }
        }
        let issued_defaults = instructions.iter().enumerate().filter_map(|(slot, operand)| {
            (operand.source == OperandSource::Default(slot)
                && operand.ty.is_some()
                && input_access(&operand.access, native).is_some())
            .then_some(slot)
        });
        if !issued_defaults.eq(defaults.iter().copied()) {
            return Err("native source call changed its omitted operand positions".into());
        }
        Ok(inputs)
    }

    /// Place one authored operand into its already validated ABI slot.
    fn slot(&self, position: usize) -> usize {
        self.slots.map_or(position, |slots| slots[position].slot)
    }

    /// Materialize operands in source evaluation order and return them in declaration order.
    pub(crate) fn materialize(
        self,
        builder: &mut Builder,
        span: &SourceSpan,
        source: Option<(&BodyIrModule, &Body)>,
    ) -> Result<Vec<Operand>, String> {
        let (native, offset) = match self.mode {
            InvocationInputs::Native => (true, 0),
            InvocationInputs::Source { offset } => (false, offset),
        };
        let mut operands = std::iter::repeat_with(|| None)
            .take(self.instructions.len())
            .collect::<Vec<_>>();
        for (written, argument) in self.written.iter().enumerate() {
            let slot = self.slot(written);
            let instruction = &self.instructions[slot];
            let (Some(value), Some(ty), Some(access)) = (
                argument.as_one(),
                instruction.ty.as_ref(),
                input_access(&instruction.access, native),
            ) else {
                return Err("native call lost its prepared argument ABI".into());
            };
            operands[slot] = Some(builder.at_helper_site(HelperSite::CallInput(slot + offset), |builder| {
                let materialize =
                    |builder: &mut Builder| call_argument_operand(builder, value, ty, span, native, access);
                if native || offset != 0 {
                    materialize(builder)
                } else {
                    builder.at_scalar_input(OperationInput::BoundParameter(slot), value, materialize)
                }
            })?);
        }
        if let Some((module, body)) = source {
            for &slot in self.defaults {
                let instruction = &self.instructions[slot];
                let (Some(ty), Some(access)) = (instruction.ty.as_ref(), input_access(&instruction.access, false))
                else {
                    return Err("native source call lost its prepared default ABI".into());
                };
                operands[slot] = Some(crate::defaults::evaluate_default_input(
                    module,
                    builder,
                    body,
                    slot,
                    (ty, access),
                    span,
                    false,
                )?);
            }
        }
        operands
            .into_iter()
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| "native call lost a bound operand".into())
    }
}

/// Interpret the admitted argument action as the input contract used by native parameter emission.
fn input_access(access: &OperandAccess, native: bool) -> Option<IncanInputAccess> {
    match (access, native) {
        (OperandAccess::Materialize, _) => Some(IncanInputAccess::Inferred),
        (OperandAccess::Shared, false) => Some(IncanInputAccess::Shared),
        (OperandAccess::Exclusive, false) => Some(IncanInputAccess::Exclusive),
        (OperandAccess::OwnedInput, false) => Some(IncanInputAccess::Owned),
        (OperandAccess::InferredShared, false) => Some(IncanInputAccess::InferredShared),
        _ => None,
    }
}
