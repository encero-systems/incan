//! Calls through callable values, closures held by carriers, and callable objects.

use std::borrow::Cow;

use incan_mir_plan_native::{
    CalleeKind, Carrier, ExternalFunction, Operand, Place, PlanType, RvalueKind, SourceSpan, assign as plan_assign,
    carrier_position,
};
use incan_semantics_core::body_ir::{
    ArgumentElement, Body, BodyIrModule, NamedCallableTarget, Place as SourcePlace, TraitTypeArgument,
};
use incan_semantics_core::{CanonicalSymbolId, IncanType, SymbolOrigin, canonical_module_identity};

use crate::async_::{construct_future, is_future};
use crate::builtin_calls::lower_builtin;
use crate::call_arguments::{CallFrame, SlotPolicy, ordered_slot_operands};
use crate::callable_values::owned_callable_value;
use crate::calls::{lower_loaf_call, ordered_arguments};
use crate::carrier_operands::boundary_plan_operand;
use crate::checked_values::scalar_place;
use crate::classes::function_name;
use crate::closures::return_representation;
use crate::collections::is_owned_collection;
use crate::derived_defaults::{is_derived_default, lower_derived_default};
use crate::enums::enum_type;
use crate::explicit_arguments::validate_source_input_call;
use crate::frame::{
    Builder, drop_owned, forget_moved_arguments, place_type, read_place, temporary, terminate_call, value_type,
};
use crate::generic_callable_defaults::{name_default_instance, named_default_suppliers};
use crate::generic_callables::owned_callable_slots;
use crate::layout_types::native_source_type;
use crate::list_methods::call_destination;
use crate::method_calls::nominal_owner;
use crate::model_values::{is_json_deserialize_method, lower_model_from_json};
use crate::models::model_type;
use crate::owner_implementations::owner_implementation;
use crate::plan_indices::{plan_index, table_position};
use crate::program_context::ProgramContext;
use crate::reflection::lower_static_field_metadata;
use crate::statements::is_nominal_type;
use crate::string_conversion::string_conversion_callee;
use crate::traits::{close_trait_dispatch_arguments, instantiate_type, instantiated_for_adoption, is_lazy_method_body};
use crate::type_parameters::{
    indexed_associated_type_arguments, instantiate_declaration, request_instance, request_instance_with_defaults,
    substitute,
};
use crate::validated_constructors::lower_validated_constructor;
use crate::value_enum_methods::{lower_value_enum_from_value, lower_value_enum_ordinal_encoding};
use crate::value_enums::value_enum_from_value_owner;

/// Fill an environment-owning payload selected by the retained union declaration, preserving captured values.
pub fn carrier_callable_operand(
    builder: &mut Builder,
    value: Operand,
    target: &PlanType,
    span: &SourceSpan,
) -> Result<Operand, String> {
    if !matches!(target, PlanType::Enum(..)) {
        return Ok(value);
    }
    let source = value_type(builder, &value)?;
    match carrier_callable_signature(&source, target, &builder.intrinsics) {
        Some(signature) => owned_callable_value(builder, value, signature, span),
        None => Ok(value),
    }
}

/// Select the exact callable payload of a checked union for declaration and value preparation.
pub(crate) fn carrier_callable_signature<'a>(
    source: &'a PlanType,
    target: &PlanType,
    intrinsics: &[incan_mir_plan_native::EnumDeclaration],
) -> Option<&'a [PlanType]> {
    let PlanType::Enum(owner, _) = target else { return None };
    if !incan_mir_plan_native::is_carrier_index(*owner) {
        return None;
    }
    let declaration = intrinsics.get(table_position(carrier_position(*owner)))?;
    let signature = match source {
        PlanType::FunctionPointer(signature) | PlanType::FunctionItem(_, signature) => signature,
        _ => return None,
    };
    (declaration.carrier == Carrier::Declared
        && declaration
            .variants
            .iter()
            .any(|variant| matches!(variant.fields.as_slice(), [PlanType::Closure(held)] if held == signature)))
    .then_some(signature)
}

/// Close checked call arguments in their trait and method scopes without demanding a runtime value layout.
fn close_type_arguments(builder: &Builder, arguments: &[IncanType]) -> Result<Vec<IncanType>, String> {
    let retained = close_trait_dispatch_arguments(&builder.trait_environment, arguments.to_vec());
    retained
        .iter()
        .map(|argument| {
            substitute(argument, &builder.type_parameters, &builder.type_arguments)
                .map_err(|reason| format!("{reason} in checked call arguments of {}", builder.name))
        })
        .collect()
}

/// Close checked call arguments where dispatch requires the arguments' admitted native carriers.
pub fn checked_type_arguments(builder: &Builder, arguments: &[IncanType]) -> Result<Vec<IncanType>, String> {
    let closed = close_type_arguments(builder, arguments)?;
    for concrete in &closed {
        native_source_type(
            builder.constructors(),
            builder.nominals(),
            builder.enums(),
            &builder.unions,
            concrete,
            &builder.intrinsics,
            "",
        )?;
    }
    Ok(closed)
}

/// Call a builtin, a retained project function, or a proven stdlib forwarder selected by canonical identity.
pub fn lower_named_target(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: &NamedCallableTarget,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if crate::stored_members::lower_stored_shape(module, builder, target, arguments, destination, span)?
        || crate::stored_reconstruction::lower_stored_reconstruction(
            module,
            builder,
            target,
            arguments,
            destination,
            span,
        )?
        || lower_static_field_metadata(builder, target, arguments, destination, span)?
    {
        return Ok(());
    }
    if let Some(builtin) = target.builtin {
        if !target.type_args.is_empty() {
            return Err("unsupported Body IR builtin type arguments".into());
        }
        return lower_builtin(builder, builtin, arguments, destination, span);
    }
    if lower_validated_constructor(module, builder, target, arguments, destination, span)? {
        return Ok(());
    }
    if is_derived_default(target) {
        return lower_derived_default(module, builder, target, destination, span);
    }
    if is_json_deserialize_method(target) {
        return lower_model_from_json(module, builder, target, arguments, destination, span);
    }
    if let Some((callee, result)) = string_conversion_callee(module, builder, target, span)? {
        let policy = SlotPolicy {
            owned: true,
            ..SlotPolicy::default()
        };
        let operands = ordered_slot_operands(builder, &target.binding, arguments, &[PlanType::String], span, &policy)?;
        // The result temporary is reserved before the destination, as the reference reserves it.
        let mut output = temporary(builder, result.clone(), span);
        if let Some(place) = destination {
            output = scalar_place(builder, place, span)?;
        }
        if place_type(&builder.locals, &output) != result {
            return Err("unsupported Body IR string conversion Result destination".into());
        }
        return lower_callable_result(builder, callee, operands, output, result, span);
    }
    if lower_value_enum_ordinal_encoding(module, builder, target, arguments, destination, span)? {
        return Ok(());
    }
    if let Some(owner) = value_enum_from_value_owner(module, target)? {
        return lower_value_enum_from_value(builder, owner, arguments, destination, span);
    }
    if crate::open_trait_calls::associated(builder, target, arguments, destination, span)? {
        return Ok(());
    }
    let (selected, associated_body) = static_receiver_target(module, builder, target)?;
    let target = selected.as_ref();
    let Some(identity) = &target.canonical else {
        return Err("unsupported Body IR builtin or unproven NamedCallableTarget".into());
    };
    let candidate = associated_body.or_else(|| builder.program.body_indices.unique(identity));
    let Some(index) = candidate else {
        return lower_loaf_call(module, builder, target, arguments, destination, span);
    };
    let body = &module.bodies[index];
    if !body.type_parameters.is_empty() {
        return lower_type_parameter_call(module, builder, target, body, arguments, destination, span);
    }
    if let Some(path) = builder.constructors().open_callees.get(identity).cloned() {
        let indexed = indexed_associated_type_arguments(
            builder.constructors(),
            target.receiver_type.as_ref(),
            &target.type_args,
        )?;
        let types = checked_type_arguments(builder, &indexed)?;
        return lower_open_call(
            module,
            builder,
            target,
            body,
            path,
            &types,
            arguments,
            destination,
            span,
        );
    }
    if !target.type_args.is_empty() {
        return Err("unsupported Body IR type arguments on a function without type parameters".into());
    }
    static_receiver_owner(builder, module, target)?;
    if is_lazy_method_body(module, body) {
        request_instance(&mut builder.instances, body, Vec::new(), Vec::new(), false);
    }
    lower_local_call(module, builder, target, body.into(), arguments, destination, span)
}

/// Schedule the checker-selected closed frame. Its signature and operations resolve the layouts they actually use.
fn lower_type_parameter_call(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: &NamedCallableTarget,
    body: &Body,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if let Some(cursor) = &builder.operation_cursor
        && builder.type_parameters.is_empty()
        && body.params.len() == arguments.len()
        && body.type_parameters.len() == target.type_args.len()
        && crate::nominal_frames::positioned_generic_arguments(target, arguments)
    {
        use internal_models_native::namespace_operation_sites::OperationInput;

        if let Some(claim) = cursor.claim(OperationInput::Callee) {
            validate_local_call_target(builder, target, body)?;
            return crate::calls::declared_call::lower_source(
                module,
                builder,
                &claim,
                body.into(),
                target,
                arguments,
                destination,
                span,
            );
        }
        if crate::frame_generic_arguments::supports_fixed_invocation(module, &builder.program, body)? {
            builder.require_operation(OperationInput::Callee)?;
        }
    }
    static_receiver_owner(builder, module, target)?;
    let mut closed = indexed_associated_type_arguments(builder.constructors(), target.receiver_type.as_ref(), &[])?;
    closed.extend(close_type_arguments(builder, &target.type_args)?);
    let typed_body = instantiate_declaration(body, &closed, &[])?;
    let owned = owned_callable_slots(builder, body, &typed_body, arguments, &target.binding, 0, &mut closed)?;
    let mut concrete_body = if owned.is_empty() {
        typed_body
    } else {
        instantiate_declaration(body, &closed, &owned)?
    };
    let callable_defaults = named_default_suppliers(module, builder, body, arguments, &target.binding)?;
    name_default_instance(&mut concrete_body, &callable_defaults)?;
    if let Some(path) = body
        .canonical
        .as_ref()
        .and_then(|identity| builder.constructors().open_callees.get(identity))
        .cloned()
    {
        if !owned.is_empty() || !callable_defaults.is_empty() || concrete_body.is_async {
            return Err("open forwarding requires the callee's declared callable storage and defaults".into());
        }
        return lower_open_call(
            module,
            builder,
            target,
            &concrete_body,
            path,
            &closed,
            arguments,
            destination,
            span,
        );
    }
    request_instance_with_defaults(&mut builder.instances, body, closed, owned, false, callable_defaults);
    let frame = CallFrame {
        signature: &concrete_body,
        template: body,
    };
    lower_local_call(module, builder, target, frame, arguments, destination, span)
}

/// Call the shared defining item with the checker's substitution and the same slots as any direct call.
#[allow(clippy::too_many_arguments)]
fn lower_open_call(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: &NamedCallableTarget,
    body: &Body,
    path: String,
    types: &[IncanType],
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    let operands = ordered_arguments(module, builder, &target.binding, arguments, body.into(), span)?;
    let native = |ty| {
        native_source_type(
            builder.constructors(),
            builder.nominals(),
            builder.enums(),
            &builder.unions,
            ty,
            &builder.intrinsics,
            &builder.file,
        )
    };
    let type_arguments = types.iter().map(native).collect::<Result<Vec<_>, _>>()?;
    emit_open_body_call(module, builder, body, path, type_arguments, operands, destination, span)
}

/// Issue a checked local generic call with the selected native signature and the ordinary unwind/ownership path.
#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_open_body_call(
    module: &BodyIrModule,
    builder: &mut Builder,
    body: &Body,
    path: String,
    type_arguments: Vec<PlanType>,
    operands: Vec<Operand>,
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    let declared = native_source_type(
        builder.constructors(),
        builder.nominals(),
        builder.enums(),
        &builder.unions,
        &body.return_type,
        &builder.intrinsics,
        &builder.file,
    )?;
    let result = return_representation(body, declared)?;
    validate_source_input_call(module, builder, body.into())?;
    emit_open_checked_call(
        builder,
        CalleeKind::Instantiated(path, type_arguments),
        operands,
        destination,
        result,
        span,
    )
}

/// Hand the checked open signature to rustc for normal trait or generic callable resolution.
pub(crate) fn emit_open_checked_call(
    builder: &mut Builder,
    callee: CalleeKind,
    operands: Vec<Operand>,
    destination: &Option<SourcePlace>,
    result: PlanType,
    span: &SourceSpan,
) -> Result<(), String> {
    let CalleeKind::Instantiated(path, type_arguments) = callee else {
        return Err("open native call did not retain its checked type arguments".into());
    };
    let parameters = operands
        .iter()
        .map(|operand| value_type(builder, operand))
        .collect::<Result<_, _>>()?;
    let declaration = ExternalFunction {
        path,
        type_arguments,
        parameters,
        return_type: result.clone(),
        span: span.clone(),
    };
    let call = builder.claim_declared(declaration, span)?;
    let output = call_destination(builder, destination, result, span)?;
    call.emit_result(builder, operands, output, span)
}

/// Authenticate an exact retained adapter slot before inspecting an unrelated call's operands.
pub fn has_adapter_slot(module: &BodyIrModule, slot: &CanonicalSymbolId) -> bool {
    module.nominal_declarations.iter().any(|declaration| {
        declaration.trait_adoptions.iter().any(|adoption| {
            adoption.primitive_adapter.is_some()
                && adoption.methods.as_ref().is_some_and(|methods| methods.contains(slot))
        })
    })
}

/// Return whether a retained adoption records this target as a checked trait slot.
pub(crate) fn retained_trait_slot(module: &BodyIrModule, identity: &CanonicalSymbolId) -> bool {
    module
        .trait_implementations
        .iter()
        .any(|implementation| &implementation.method == identity)
}

/// Resolve the retained nominal owner of an already closed associated receiver, when present.
fn static_receiver_owner(
    builder: &Builder,
    module: &BodyIrModule,
    target: &NamedCallableTarget,
) -> Result<Option<PlanType>, String> {
    let Some(receiver) = &target.receiver_type else {
        return Ok(None);
    };
    if let Some(owner) = enum_type(&module.enum_declarations, receiver) {
        return Ok(Some(owner));
    }
    if !builder.constructors().binders.is_empty() {
        let ty = native_source_type(
            builder.constructors(),
            builder.nominals(),
            builder.enums(),
            &builder.unions,
            receiver,
            &builder.intrinsics,
            &builder.file,
        )?;
        if matches!(ty, PlanType::Applied(..)) {
            return Ok(Some(ty));
        }
    }
    match model_type(builder.constructors(), &module.nominal_declarations, receiver, "")? {
        PlanType::Model(owner, name) => Ok(Some(PlanType::Model(owner, name))),
        _ => Err("unsupported Body IR nonnominal static receiver".into()),
    }
}

/// Call a canonical retained body; local span identities must agree when present.
fn lower_local_call(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: &NamedCallableTarget,
    frame: CallFrame<'_>,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    let body = frame.signature;
    validate_local_call_target(builder, target, body)?;
    if let Some(cursor) = &builder.operation_cursor
        && !body.is_async
        && crate::nominal_frames::positioned_source_arguments(target, arguments)
    {
        use internal_models_native::namespace_operation_sites::OperationInput;

        if let Some(claim) = cursor.claim(OperationInput::Callee) {
            return crate::calls::declared_call::lower_source(
                module,
                builder,
                &claim,
                frame,
                target,
                arguments,
                destination,
                span,
            );
        }
        if !frame.is_generator(&builder.program.recorded)? {
            builder.require_operation(OperationInput::Callee)?;
        }
    }
    let operands = ordered_arguments(module, builder, &target.binding, arguments, frame, span)?;
    if body.is_async {
        let Some(place) = destination else {
            return Err("unsupported Body IR async call without carrier".into());
        };
        let output = scalar_place(builder, place, span)?;
        return construct_future(module, builder, frame, operands, output, span);
    }
    let callee = CalleeKind::Planned(function_name(module, body));
    emit_selected_body_call(module, builder, frame, callee, operands, destination, span)
}

/// Verify that the checked source identity selected this exact local or published declaration.
fn validate_local_call_target(builder: &Builder, target: &NamedCallableTarget, body: &Body) -> Result<(), String> {
    match &target.direct_call_id {
        // Publication removes source-local call ids even within one package fragment. Its exact validated canonical
        // target selected this unique body; source modules still require their local span proof.
        None => match &body.canonical {
            Some(identity) => match &identity.origin {
                SymbolOrigin::Module(_) => {
                    if canonical_module_identity(identity).as_deref() == Some(builder.module_identity.as_str()) {
                        return Err("unsupported Body IR local NamedCallableTarget without direct identity".into());
                    }
                }
                SymbolOrigin::Package { .. } => {}
                _ => return Err("unsupported Body IR unproven NamedCallableTarget".into()),
            },
            None => return Err("unsupported Body IR unproven NamedCallableTarget".into()),
        },
        Some(call_id) => {
            if *call_id != body.direct_call_id {
                return Err("Body IR call identity disagrees with target body".into());
            }
        }
    }
    Ok(())
}

/// Preserve the selected body's result carrier and unwind cleanup for direct and guarded static calls.
pub(crate) fn emit_selected_body_call(
    module: &BodyIrModule,
    builder: &mut Builder,
    frame: CallFrame<'_>,
    callee: CalleeKind,
    operands: Vec<Operand>,
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    validate_source_input_call(module, builder, frame)?;
    let body = frame.signature;
    let declared = native_source_type(
        builder.constructors(),
        builder.nominals(),
        builder.enums(),
        &builder.unions,
        &body.return_type,
        &builder.intrinsics,
        &builder.file,
    )?;
    let result_type = return_representation(body, declared)?;
    let output = call_destination(builder, destination, result_type.clone(), span)?;
    lower_callable_result(builder, callee, operands, output, result_type, span)
}

/// Replace an owned return through its checked destination carrier, preserving unwind cleanup.
///
/// 1. Materialize owned results in their declared return carrier.
/// 2. Apply the ordinary checked value-boundary conversions before dropping the old destination.
/// 3. Transfer the converted owner to the destination; trivial results use their destination directly.
pub fn lower_callable_result(
    builder: &mut Builder,
    callee: CalleeKind,
    operands: Vec<Operand>,
    output: Place,
    result_type: PlanType,
    span: &SourceSpan,
) -> Result<(), String> {
    deliver_callable_result(builder, output, result_type, span, |builder, result| {
        terminate_call(builder, callee, operands, result, span);
        Ok(())
    })
}

/// Deliver one call's `result_type` into `output` through the steps `lower_callable_result` names. `call` terminates
/// the block with the call into the place it is given.
pub(crate) fn deliver_callable_result(
    builder: &mut Builder,
    output: Place,
    result_type: PlanType,
    span: &SourceSpan,
    call: impl FnOnce(&mut Builder, Place) -> Result<(), String>,
) -> Result<(), String> {
    let owned_closure = matches!(result_type, PlanType::Closure(_) | PlanType::BorrowingClosure(_));
    let whole = output.projection == incan_mir_plan_native::Projection::Whole;
    if owned_closure && !whole {
        return Err("unsupported Body IR projected closure result".into());
    }
    if whole
        && retains_callable_result(&result_type, || {
            matches!(place_type(&builder.locals, &output), PlanType::FunctionPointer(_))
        })
    {
        builder.locals[table_position(output.local)].ty = result_type.clone();
    }
    if matches!(
        result_type,
        PlanType::String | PlanType::Parameter(..) | PlanType::Applied(..)
    ) || is_nominal_type(&result_type)
        || is_owned_collection(&result_type)
        || owned_closure
        || is_future(&result_type)
    {
        // 1. Materialize the result in its declared return carrier.
        let result = temporary(builder, result_type, span);
        call(builder, result.clone())?;
        builder.owned.push(result.local);
        // 2. Convert the checked boundary before replacing the old destination.
        let target_type = place_type(&builder.locals, &output);
        let value = boundary_plan_operand(builder, read_place(result, true, span), &target_type, span)?;
        drop_owned(builder, output.local, span);
        // 3. Transfer exactly the selected owner to its destination.
        forget_moved_arguments(builder, std::slice::from_ref(&value));
        let local = output.local;
        builder.emit(plan_assign(output, RvalueKind::Use(value), span));
        builder.owned.push(local);
    } else {
        call(builder, output)?;
    }
    Ok(())
}

/// Whether a whole destination must retain the selected callable's closed result carrier.
pub(crate) fn retains_callable_result(result: &PlanType, pointer_destination: impl FnOnce() -> bool) -> bool {
    matches!(result, PlanType::Closure(_) | PlanType::BorrowingClosure(_))
        || matches!(result, PlanType::Model(..)) && pointer_destination()
}

/// Select the concrete implementation of a trait associated call after closing its bounded receiver.
///
/// Close the receiver before dispatch and preserve it on the target so specialization sees its owner arguments.
/// Close trait arguments in the same frame and select any default by its adopter and those arguments.
fn static_receiver_target<'a>(
    module: &BodyIrModule,
    builder: &Builder,
    target: &'a NamedCallableTarget,
) -> Result<(Cow<'a, NamedCallableTarget>, Option<usize>), String> {
    let Some(receiver) = &target.receiver_type else {
        return Ok((Cow::Borrowed(target), None));
    };
    let retained = match &builder.trait_environment {
        Some(frame) => instantiate_type(receiver, &frame.receiver_type, &frame.arguments),
        None => receiver.clone(),
    };
    let closed = substitute(&retained, &builder.type_parameters, &builder.type_arguments)
        .map_err(|reason| format!("{reason} in static receiver of {}", target.name))?;
    let mut target = Cow::Borrowed(target);
    if closed != *receiver {
        target.to_mut().receiver_type = Some(closed);
    }
    if target.trait_arguments.is_none()
        && !target
            .canonical
            .as_ref()
            .is_some_and(|identity| retained_trait_slot(module, identity))
    {
        return Ok((target, None));
    }
    let Some(owner) = static_receiver_owner(builder, module, &target)? else {
        return Ok((target, None));
    };
    let arguments = target
        .trait_arguments
        .as_deref()
        .map(|arguments| checked_type_arguments(builder, arguments))
        .transpose()?;
    let (identity, body_index) = associated_method_body(
        module,
        &builder.program,
        target.canonical.as_ref(),
        arguments.as_deref(),
        &owner,
    )?;
    if Some(&identity) == target.canonical.as_ref() {
        return Ok((target, body_index));
    }
    let resolved = target.to_mut();
    resolved.direct_call_id = body_index
        .or_else(|| builder.program.body_indices.unique(&identity))
        .map(|index| module.bodies[index].direct_call_id.clone());
    resolved.canonical = Some(identity);
    Ok((target, body_index))
}

/// Resolve one checked associated slot for both the declaration roster and the executable call.
pub(crate) fn associated_method_body(
    module: &BodyIrModule,
    program: &ProgramContext,
    target: Option<&CanonicalSymbolId>,
    arguments: Option<&[IncanType]>,
    owner: &PlanType,
) -> Result<(CanonicalSymbolId, Option<usize>), String> {
    let selected = owner_implementation(module, target, None, arguments, owner)?;
    let body = associated_default_body(module, program, &selected.identity, owner, selected.adoption.as_deref())?;
    Ok((selected.identity, body))
}

/// Find the associated default specialized to the selected owner and adoption of the shared trait slot.
fn associated_default_body(
    module: &BodyIrModule,
    program: &ProgramContext,
    identity: &CanonicalSymbolId,
    owner: &PlanType,
    adoption: Option<&[TraitTypeArgument]>,
) -> Result<Option<usize>, String> {
    let mut selected: Option<usize> = None;
    for &index in program.body_indices.positions(identity) {
        let body = &module.bodies[index];
        if body.canonical.as_ref() != Some(identity) || !instantiated_for_adoption(body, adoption) {
            continue;
        }
        let Some(instantiation) = &body.trait_default_instantiation else {
            continue;
        };
        let concrete = match enum_type(&module.enum_declarations, &instantiation.receiver_type) {
            Some(enum_owner) => Some(enum_owner),
            None => nominal_owner(
                module,
                &model_type(
                    &program.constructors,
                    &module.nominal_declarations,
                    &instantiation.receiver_type,
                    "",
                )?,
            ),
        };
        if concrete.as_ref() != Some(owner) {
            continue;
        }
        if let Some(previous) = selected
            && module.bodies[previous] != *body
        {
            return Err("unsupported Body IR conflicting associated default executable bodies".into());
        }
        selected = Some(index);
    }
    Ok(selected)
}
