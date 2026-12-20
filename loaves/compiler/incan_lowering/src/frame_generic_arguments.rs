//! Close source call operands against the retained checked generic signature.

use incan_mir_plan_native::{Callee, EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{Body, BodyIrModule, CallableParam};
use incan_semantics_core::{IncanInputAccess, IncanType, SemanticSourceTargetKind};
use internal_models_native::namespace_nominal_records::{FrameDemandFacts, NativeCallFacts, NativeOperandFacts};
use internal_models_native::namespace_operation_sites::OperationAddress;

use crate::call_arguments::declare_instantiated_parameter_type;
use crate::frame_method_arguments::CheckedCallableRequest;
use crate::frame_native_operands::declare_parameter_operand;
use crate::function_frames::FrameSelection;
use crate::generic_callable_defaults::GenericCallableDefault;
use crate::operation_recipes::OperationClosure;
use crate::program_context::ProgramContext;
use crate::type_parameters::instantiated_signature_result;

/// Close only the used parameter signatures, leaving the executable instance to its declaration owner.
#[allow(clippy::too_many_arguments)] // The retained binding and the two effect inventories share one frame.
pub(crate) fn declare_bound_operands(
    frame: &FrameSelection<'_>,
    callee: &Body,
    operands: &[NativeOperandFacts],
    bound: &[incan_semantics_core::IncanType],
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
    mut selected: impl FnMut(&NativeOperandFacts, PlanType, CallableParam),
) -> Result<Option<IncanType>, String> {
    if operands.is_empty() {
        return Ok(None);
    }
    let result = instantiated_signature_result(callee, bound)?;
    for input in operands {
        let parameter = callee
            .params
            .get(input.parameter)
            .ok_or("checked generic source operand lost its declared slot")?;
        let (expected, parameter) = declare_instantiated_parameter_type(
            frame.program,
            callee,
            parameter,
            bound,
            &result,
            frame.unions,
            intrinsics,
            frame.file,
        )?;
        declare_parameter_operand(
            frame,
            input,
            (&expected, parameter.input_access),
            intrinsics,
            span,
            externals,
            effects,
        )?;
        selected(input, expected, parameter);
    }
    Ok(Some(result))
}

/// Whether this free function has an ordinary native ABI at a fully supplied scalar application.
pub(crate) fn supports_fixed_invocation(
    module: &BodyIrModule,
    program: &ProgramContext,
    callee: &Body,
) -> Result<bool, String> {
    let Some(identity) = &callee.canonical else {
        return Ok(false);
    };
    Ok(identity.kind == SemanticSourceTargetKind::Function
        && identity.namespace == incan_semantics_core::SymbolNamespace::OrdinaryLexical
        && identity.scope_discriminant.is_none()
        && !callee.span.is_generated()
        && !callee.is_async
        && matches!(callee.return_type, IncanType::TypeVar(_) | IncanType::Primitive(_))
        && callee.explicit_result_dependency().is_none()
        && callee.params.iter().all(|parameter| {
            parameter.kind == incan_semantics_core::IncanCallableParamKind::Normal
                && matches!(
                    parameter.input_access,
                    IncanInputAccess::Inferred | IncanInputAccess::InferredShared
                )
        })
        && !program.constructors.open_callees.contains_key(identity)
        && crate::nominal_frames::per_instantiation_binding_index(module, identity).is_none()
        && !program.recorded.is_generator(callee)?)
}

/// Prepare the checked generic operands once, then retain the required application and any complete invocation ABI.
#[allow(clippy::too_many_arguments)] // The selected call spans the declaration's linkage and instance inventories.
pub(crate) fn declare_source_application(
    frame: &FrameSelection<'_>,
    call: &NativeCallFacts,
    (position, callee): (usize, &Body),
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    (externals, effects): (&mut Vec<ExternalFunction>, &mut Vec<Callee>),
    callable_storage: &mut crate::callable_item_declarations::StoredItemUses,
    instances: &mut Vec<CheckedCallableRequest>,
    (facts, forwarded, default_bindings): (
        Option<&FrameDemandFacts>,
        &[GenericCallableDefault],
        Option<Vec<IncanType>>,
    ),
    operation: Option<(&mut OperationClosure, OperationAddress)>,
) -> Result<(), String> {
    let bound =
        default_bindings.map_or_else(|| crate::frame_call_types::close_arguments(frame, &call.arguments), Ok)?;
    let mut positioned = if let Some((operations, address)) = operation
        && frame.body.type_parameters.is_empty()
        && call.uses_positioned_generic_abi()
        && call.operands.len() == callee.params.len()
        && supports_fixed_invocation(frame.module, frame.program, callee)?
    {
        Some(FixedInvocation::new(operations, address, callee.params.len()))
    } else {
        None
    };
    // The instance's operands use the same storage arguments as its emitted instantiation.
    let instance = matches!(
        call.target.kind,
        SemanticSourceTargetKind::Function | SemanticSourceTargetKind::Method
    ) && callee.type_parameters.len() == bound.len()
        && crate::nominal_frames::closed_arguments(&bound);
    let owned_callable_slots = if instance {
        crate::generic_callables::declared_owned_callable_slots(
            frame,
            callee,
            &bound,
            call.ordinary_operands(),
            intrinsics,
            None,
        )?
    } else {
        Vec::new()
    };
    let storage = if owned_callable_slots.is_empty() {
        std::borrow::Cow::Borrowed(&bound)
    } else {
        std::borrow::Cow::Owned(crate::type_parameters::callable_storage_arguments(
            callee,
            &bound,
            &owned_callable_slots,
        )?)
    };
    let result = declare_bound_operands(
        frame,
        callee,
        call.ordinary_operands(),
        &storage,
        intrinsics,
        span,
        externals,
        effects,
        |input, expected, parameter| {
            callable_storage.retain_bound_parameter(call.start, input, &expected, parameter.input_access, span);
            if let Some(selected) = &mut positioned {
                selected.parameters[input.parameter] = Some(parameter.ty);
                selected.written.push((expected, parameter.input_access));
            }
        },
    )?;
    if !instance {
        return Ok(());
    }
    let callable_defaults = crate::generic_callable_defaults::declared_defaults(frame, call, callee, facts, forwarded)?;
    let invocation_issued = positioned.is_some();
    if let Some(selected) = positioned {
        if !owned_callable_slots.is_empty() || !callable_defaults.is_empty() {
            return Err("fixed source application gained a callable adapter or supplier".into());
        }
        let result = result.map_or_else(|| instantiated_signature_result(callee, &bound), Ok)?;
        selected.finish(frame, call, callee, (&bound, &result), intrinsics, span)?;
    }
    instances.push(CheckedCallableRequest {
        position,
        arguments: bound,
        owned_callable_slots,
        callable_defaults,
        invocation_issued,
    });
    Ok(())
}

/// The ordinary signature in declaration order and its native operands in written order.
struct FixedInvocation<'a> {
    owner: &'a mut OperationClosure,
    address: OperationAddress,
    parameters: Vec<Option<IncanType>>,
    written: Vec<(PlanType, IncanInputAccess)>,
}

impl<'a> FixedInvocation<'a> {
    /// Reserve just the two orders required to name the application and materialize its written arguments.
    fn new(owner: &'a mut OperationClosure, address: OperationAddress, arity: usize) -> Self {
        Self {
            owner,
            address,
            parameters: vec![None; arity],
            written: Vec::with_capacity(arity),
        }
    }

    /// Close the selected application's native symbol and result using the same concrete ABI as its input routines.
    fn finish(
        self,
        frame: &FrameSelection<'_>,
        call: &NativeCallFacts,
        callee: &Body,
        (bound, result): (&[IncanType], &IncanType),
        intrinsics: &[EnumDeclaration],
        span: &SourceSpan,
    ) -> Result<(), String> {
        if self.parameters.iter().any(Option::is_none) {
            return Err("fixed source application lost a declared parameter".into());
        }
        let name = crate::classes::positioned_instance_name(
            frame.module,
            callee,
            bound,
            (self.parameters.len(), self.parameters.iter().flatten()),
            result,
        )?;
        let carrier = crate::layout_types::native_source_type(
            &frame.program.constructors,
            &frame.program.nominals,
            &frame.program.enums,
            frame.unions,
            result,
            intrinsics,
            frame.file,
        )?;
        self.owner.source_call(
            self.address,
            (call, 0),
            name,
            (self.written, Vec::new()),
            crate::closures::return_representation(callee, carrier)?,
            span,
        )
    }
}
