//! Invoke checked providers only on the allowed edge of their authority decision.

use incan_lang::lang::stdlib;
use incan_mir_plan_native::{
    Carrier, Operand, PlanType, RvalueKind, SourceSpan, TerminatorKind, assign as plan_assign,
};
use incan_semantics_core::body_ir::{
    ArgumentBinding, ArgumentElement, Body, BodyIrModule, BuiltinFnId, Callee, Constant as SourceConstant, HelperOp,
    NamedCallableTarget, Operand as SourceOperand, Place as SourcePlace, ProviderActivationState,
    ProviderOperationPlan,
};
use incan_semantics_core::{
    CompilerNodeId, IncanPrimitiveType, IncanType, SemanticSourceTargetKind, SymbolOrigin, canonical_module_identity,
};

use crate::assignments::assignment_place;
use crate::builtins::ScalarBuiltin;
use crate::callable_calls::lower_named_target;
use crate::formatting::display_operand;
use crate::frame::{
    Builder, drop_owned, emit_declared_external, forget_owned, place_type, read_place, temporary, text_literal,
};
use crate::frame_runtime::{FrameRuntimeCall, ScalarFormatter};
use crate::matches::join_branch_owners;
use crate::operand_borrows::borrow_text_operand;
use crate::options::{carrier_layout, replace_owned_destination};
use crate::plan_indices::{plan_index, table_position};
use crate::sequence_builtins::source_operand_type;
use crate::text_plan::owned_literal;
use crate::unions::carrier_injection;

/// Bind the checked provider operation and its evaluated argument slots to the ordinary call path.
///
/// An authored provider carries the declaration locator checked for local calls. A published provider has a
/// package identity and links through that identity.
pub(super) fn operation_target(plan: &ProviderOperationPlan, argument_count: usize) -> NamedCallableTarget {
    let direct_call_id = if matches!(plan.operation.origin, SymbolOrigin::Module(_)) {
        canonical_module_identity(&plan.operation)
            .map(|module| CompilerNodeId::declaration_at(&module, plan.operation.declaration_span))
    } else {
        None
    };
    NamedCallableTarget {
        name: plan.operation.declaration_name.clone(),
        direct_call_id,
        builtin: None,
        type_args: Vec::new(),
        binding: ArgumentBinding::resolved_positional(argument_count),
        canonical: Some(plan.operation.clone()),
        receiver_type: None,
        trait_arguments: None,
    }
}

/// Project the linkage used to decide a checked provider request or to construct a restriction.
pub(super) fn visit_authority_calls(
    body: &Body,
    callee: &Callee,
    arguments: &[ArgumentElement],
    destination: Option<&SourcePlace>,
    mut visit: impl FnMut(&'static str),
) {
    match callee {
        Callee::ProviderOperation(plan) if plan.provider.state == ProviderActivationState::Active => {
            for input in plan.inputs.iter().filter(|input| input.scope_dimension.is_some()) {
                if let Some(argument) = arguments.get(input.slot).and_then(ArgumentElement::as_one) {
                    visit_scope_text(argument, Some(&input.ty), &mut visit);
                }
            }
            visit(FrameRuntimeCall::ProviderRefusal.path());
            if let Some(truth) = ScalarBuiltin::select(BuiltinFnId::Bool, &PlanType::StringRef) {
                visit(truth.path());
            }
            visit(FrameRuntimeCall::ConcatText.path());
        }
        Callee::Helper(HelperOp::BuildRestriction) => {
            for argument in arguments.iter().skip(1).filter_map(ArgumentElement::as_one) {
                let ty = match argument {
                    SourceOperand::Place(read) => read
                        .place
                        .local_id()
                        .and_then(|local| body.locals.get(local.index()))
                        .map(|local| &local.ty),
                    _ => None,
                };
                visit_scope_text(argument, ty, &mut visit);
            }
            let lexical = destination
                .and_then(SourcePlace::local_id)
                .and_then(|local| body.locals.get(local.index()))
                .is_some_and(|local| matches!(&local.ty, IncanType::RustInteropPath(path) if path == stdlib::RESTRICTION_GUARD_TYPE));
            let operation = if lexical {
                FrameRuntimeCall::EnterCapabilityScope
            } else {
                FrameRuntimeCall::RestrictionSpecification
            };
            visit(operation.path());
        }
        _ => {}
    }
}

/// Retain the conversion needed by an already checked scope argument before the runtime sees its text.
fn visit_scope_text(value: &SourceOperand, ty: Option<&IncanType>, visit: &mut impl FnMut(&'static str)) {
    use IncanPrimitiveType::{Bool, FrozenStr, Int};
    let display = match (value, ty) {
        (SourceOperand::Constant(SourceConstant::Str(_)), _) => return,
        (SourceOperand::Constant(SourceConstant::FrozenStr(_)), _) => {
            visit(FrameRuntimeCall::ConcatText.path());
            None
        }
        (SourceOperand::Constant(SourceConstant::Int(_)), _) | (_, Some(IncanType::Primitive(Int))) => {
            Some(PlanType::Int)
        }
        (SourceOperand::Constant(SourceConstant::Bool(_)), _) | (_, Some(IncanType::Primitive(Bool))) => {
            Some(PlanType::Bool)
        }
        (_, Some(IncanType::Primitive(FrozenStr))) => Some(PlanType::FrozenStr),
        (_, Some(IncanType::Ref(ty))) if matches!(ty.as_ref(), IncanType::RustInteropPath(path) if path == "str") => {
            visit(FrameRuntimeCall::ConcatText.path());
            None
        }
        _ => None,
    };
    if let Some(formatter) = display.as_ref().and_then(ScalarFormatter::for_type) {
        visit(formatter.path());
    }
    visit(FrameRuntimeCall::AuthorityScopeText.path());
}

/// Decide an admitted operation before calling its retained native target. A refusal constructs the checked error.
pub(super) fn lower_provider_call(
    module: &BodyIrModule,
    builder: &mut Builder,
    plan: &ProviderOperationPlan,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if plan.provider.state != ProviderActivationState::Active
        || plan.operation.kind != SemanticSourceTargetKind::Function
        || plan.required_capability.kind != SemanticSourceTargetKind::Capability
        || plan.inputs.len() != arguments.len()
    {
        return Err("invalid checked provider invocation".into());
    }
    let destination_place = destination
        .as_ref()
        .ok_or("provider call has no checked Result destination")?;
    let output = assignment_place(builder, destination_place, span)?;
    let (result_owner, result) = carrier_layout(builder, &place_type(&builder.locals, &output))?;
    if result.carrier != Carrier::Result {
        return Err("provider operation requires a checked Result carrier".into());
    }
    let [error_type] = result.variants[1].fields.as_slice() else {
        return Err("provider operation has no checked error carrier".into());
    };

    // ---- Authority decision ----
    let request = plan.authority_request();
    let encoded = serde_json::to_string(&request).map_err(|error| error.to_string())?;
    let scope = projected_scope(builder, plan, arguments, span)?;
    let reason = temporary(builder, PlanType::String, span);
    FrameRuntimeCall::ProviderRefusal.emit(builder, vec![text_literal(&encoded, span), scope], reason.clone(), span);
    let reason_ref = temporary(builder, PlanType::StringRef, span);
    builder.emit(plan_assign(
        reason_ref.clone(),
        RvalueKind::Borrow(reason.clone()),
        span,
    ));
    let denied = temporary(builder, PlanType::Bool, span);
    let truth = ScalarBuiltin::select(BuiltinFnId::Bool, &PlanType::StringRef)
        .ok_or("checked authority decision has no text condition")?;
    emit_declared_external(
        builder,
        truth.declare(span),
        vec![read_place(reason_ref, false, span)],
        denied.clone(),
        span,
    );
    let invoke = builder.new_block(span);
    let deny = builder.new_block(span);
    let join = builder.new_block(span);
    builder.finish(
        TerminatorKind::SwitchBool(read_place(denied, false, span), invoke, deny),
        span,
    );
    let before = builder.owned.clone();

    // ---- Native call and typed denial ----
    builder.select(invoke);
    drop_owned(builder, reason.local, span);
    let target = operation_target(plan, arguments.len());
    lower_named_target(module, builder, &target, arguments, destination, span)?;
    let call_owners = builder.owned.clone();
    let call_end = i64::try_from(builder.current).map_err(|error| error.to_string())?;

    builder.select(deny);
    builder.owned = before;
    let denial = materialize_denial(builder, error_type, &request, reason, span)?;
    replace_owned_destination(builder, output, RvalueKind::Enum(result_owner, 1, vec![denial]), span);
    let deny_owners = builder.owned.clone();
    let deny_end = i64::try_from(builder.current).map_err(|error| error.to_string())?;
    builder.owned = join_branch_owners(builder, join, &[call_end, deny_end], &[call_owners, deny_owners], span)?;
    builder.select(join);
    Ok(())
}

/// Borrow the actual, already evaluated argument slots that supply capability scope dimensions.
fn projected_scope(
    builder: &mut Builder,
    plan: &ProviderOperationPlan,
    arguments: &[ArgumentElement],
    span: &SourceSpan,
) -> Result<Operand, String> {
    let mut parts = Vec::new();
    for input in &plan.inputs {
        let Some(dimension) = &input.scope_dimension else {
            continue;
        };
        let value = arguments
            .get(input.slot)
            .and_then(ArgumentElement::as_one)
            .ok_or("provider scope attribute has no evaluated argument")?;
        parts.push(text_literal(dimension, span));
        parts.push(scope_text(builder, value, span)?);
    }
    Ok(scope_slice(builder, parts, span))
}

/// Borrow an evaluated text argument or render one checked scalar scope value in the authority wire format.
fn scope_text(builder: &mut Builder, value: &SourceOperand, span: &SourceSpan) -> Result<Operand, String> {
    if let SourceOperand::Constant(SourceConstant::Str(text)) = value {
        return Ok(text_literal(text, span));
    }
    let source = match source_operand_type(builder, value, span)? {
        PlanType::Int | PlanType::Bool => {
            let value = display_operand(builder, value, span)?;
            let reference = temporary(builder, PlanType::StringRef, span);
            builder.emit(plan_assign(reference.clone(), RvalueKind::Borrow(value), span));
            read_place(reference, false, span)
        }
        _ => borrow_text_operand(builder, value, span)?,
    };
    let projected = temporary(builder, PlanType::StrRef, span);
    FrameRuntimeCall::AuthorityScopeText.emit(builder, vec![source], projected.clone(), span);
    Ok(read_place(projected, false, span))
}

/// Carry the small stack array of borrowed scope attributes across the runtime check.
fn scope_slice(builder: &mut Builder, parts: Vec<Operand>, span: &SourceSpan) -> Operand {
    let length = plan_index(parts.len());
    let array = temporary(builder, PlanType::StrArray(length), span);
    builder.emit(plan_assign(array.clone(), RvalueKind::Array(parts), span));
    let reference = temporary(builder, PlanType::StrArrayRef(length), span);
    builder.emit(plan_assign(reference.clone(), RvalueKind::Borrow(array), span));
    let slice = temporary(builder, PlanType::StrSlice, span);
    builder.emit(plan_assign(
        slice.clone(),
        RvalueKind::UnsizeSlice(read_place(reference, false, span)),
        span,
    ));
    read_place(slice, false, span)
}

/// Build the value or enter its lexical scope from the same checker-selected declaration and scope operands.
pub(super) fn lower_restriction(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    let Some((ArgumentElement::One(SourceOperand::Constant(SourceConstant::Str(declaration))), attributes)) =
        arguments.split_first()
    else {
        return Err("Restriction has no checked capability declaration".into());
    };
    let output = assignment_place(
        builder,
        destination.as_ref().ok_or("Restriction has no result slot")?,
        span,
    )?;
    let result = place_type(&builder.locals, &output);
    let mut parts = Vec::with_capacity(attributes.len());
    for value in attributes {
        parts.push(scope_text(
            builder,
            value.as_one().ok_or("invalid Restriction attribute")?,
            span,
        )?);
    }
    let scope = scope_slice(builder, parts, span);
    if result == PlanType::NativeClosure(vec![PlanType::Unit], true, true) {
        FrameRuntimeCall::EnterCapabilityScope.emit(
            builder,
            vec![text_literal(declaration, span), scope],
            output.clone(),
            span,
        );
        builder.owned.push(output.local);
        return Ok(());
    }

    let PlanType::Model(owner, _) = result else {
        return Err("Restriction result does not use the standard model".into());
    };
    let model = builder
        .nominals()
        .get(table_position(owner))
        .ok_or("invalid Restriction model index")?;
    if !is_runtime_model(&model.canonical, stdlib::RESTRICTION_TYPE_NAME) || model.fields.len() != 1 {
        return Err("Restriction has an invalid standard model layout".into());
    }
    let encoded = temporary(builder, PlanType::String, span);
    FrameRuntimeCall::RestrictionSpecification.emit(
        builder,
        vec![text_literal(declaration, span), scope],
        encoded.clone(),
        span,
    );
    forget_owned(builder, encoded.local);
    replace_owned_destination(
        builder,
        output,
        RvalueKind::Model(owner, vec![read_place(encoded, true, span)]),
        span,
    );
    Ok(())
}

/// Match a standard runtime carrier through its checked declaring package.
fn is_runtime_model(canonical: &incan_semantics_core::CanonicalSymbolId, name: &str) -> bool {
    let std_package = stdlib::STDLIB_NAMESPACES
        .iter()
        .find(|module| module.name == stdlib::STDLIB_RUNTIME)
        .and_then(|module| module.package);
    canonical.declaration_name == name
        && canonical.kind == SemanticSourceTargetKind::Model
        && matches!(&canonical.origin, SymbolOrigin::Package { library, .. } if Some(library.as_str()) == std_package)
}

/// Construct the standard denial model and inject it into the exact error carrier the checker admitted.
fn materialize_denial(
    builder: &mut Builder,
    error: &PlanType,
    request: &incan_semantics_core::authority::AuthorityRequest,
    reason: incan_mir_plan_native::Place,
    span: &SourceSpan,
) -> Result<incan_mir_plan_native::Operand, String> {
    let (model, fields) = denial_model(builder, error)?;
    let capability = owned_literal(builder, &request.suggested_grant, span);
    let operation = owned_literal(builder, &request.operation.declaration_path(), span);
    let values = [capability, operation, reason];
    let operands = fields
        .iter()
        .map(|&field| read_place(values[field].clone(), true, span))
        .collect();
    for value in values {
        forget_owned(builder, value.local);
    }
    let PlanType::Model(owner, _) = model else {
        return Err("provider denial carrier is not a model".into());
    };
    let denial = temporary(builder, model.clone(), span);
    builder.emit(plan_assign(denial.clone(), RvalueKind::Model(owner, operands), span));
    let operation = carrier_injection(builder, read_place(denial, true, span), &model, error)?;
    let payload = temporary(builder, error.clone(), span);
    builder.emit(plan_assign(payload.clone(), operation, span));
    Ok(read_place(payload, true, span))
}

/// Identify the compiler-owned standard model by its declaration owner, including a member of an error union.
fn denial_model(builder: &Builder, error: &PlanType) -> Result<(PlanType, Vec<usize>), String> {
    if let PlanType::Model(owner, _) = error {
        let declaration = builder
            .nominals()
            .get(table_position(*owner))
            .ok_or("invalid denial model index")?;
        let canonical = &declaration.canonical;
        if is_runtime_model(canonical, stdlib::CAPABILITY_DENIED_TYPE_NAME) {
            let fields = declaration
                .fields
                .iter()
                .map(|name| match name.as_str() {
                    "capability" => Ok(0),
                    "operation" => Ok(1),
                    "reason" => Ok(2),
                    _ => Err("invalid CapabilityDenied field".to_owned()),
                })
                .collect::<Result<Vec<_>, _>>()?;
            if fields.len() == 3 {
                return Ok((error.clone(), fields));
            }
        }
    }
    if let Ok((_, union)) = carrier_layout(builder, error)
        && union.carrier == Carrier::Declared
    {
        for variant in union.variants {
            if let [member] = variant.fields.as_slice()
                && matches!(member, PlanType::Model(_, _))
                && let Ok(model) = denial_model(builder, member)
            {
                return Ok(model);
            }
        }
    }
    Err("provider Result cannot carry the standard CapabilityDenied model".into())
}
