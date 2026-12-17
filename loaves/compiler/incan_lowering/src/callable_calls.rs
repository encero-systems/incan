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
use crate::call_arguments::{SlotPolicy, ordered_slot_operands};
use crate::callable_values::owned_callable_value;
use crate::calls::{lower_loaf_call, ordered_arguments};
use crate::carrier_operands::boundary_plan_operand;
use crate::checked_values::scalar_place;
use crate::classes::function_name;
use crate::closures::{callable_copy_type, return_representation};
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
use crate::reflection::lower_static_field_metadata;
use crate::statements::is_nominal_type;
use crate::string_conversion::string_conversion_callee;
use crate::traits::{close_trait_dispatch_arguments, instantiate_type, instantiated_for_adoption, is_lazy_method_body};
use crate::type_parameters::{
    indexed_associated_type_arguments, instantiate_with_argument_models, request_instance, request_projected_instance,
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
    let PlanType::Enum(owner, _) = target else {
        return Ok(value);
    };
    if *owner < plan_index(builder.enums().len()) {
        return Ok(value);
    }
    let declaration = &builder.intrinsics[table_position(carrier_position(*owner))];
    let source = value_type(builder, &value)?;
    if declaration.carrier != Carrier::Declared || !callable_copy_type(&source) {
        return Ok(value);
    }
    let signature = match &source {
        PlanType::FunctionPointer(signature) | PlanType::FunctionItem(_, signature) => signature.clone(),
        _ => return Ok(value),
    };
    for variant in &declaration.variants {
        if variant.fields.len() == 1 && variant.fields[0] == PlanType::Closure(signature.clone()) {
            return owned_callable_value(builder, value, &signature, span);
        }
    }
    Ok(value)
}

/// Close checked call arguments in their trait and method scopes without demanding a runtime value layout.
fn close_type_arguments(builder: &Builder, arguments: &[IncanType]) -> Result<Vec<IncanType>, String> {
    let retained = close_trait_dispatch_arguments(&builder.trait_environment, arguments.to_vec());
    retained
        .iter()
        .map(|argument| {
            let projected = crate::argument_models::close_projected_type(argument, &builder.argument_model_bindings)?;
            substitute(&projected, &builder.type_parameters, &builder.type_arguments)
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
    lower_local_call(module, builder, target, body, arguments, destination, span)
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
    static_receiver_owner(builder, module, target)?;
    let mut closed = indexed_associated_type_arguments(builder.constructors(), target.receiver_type.as_ref(), &[])?;
    closed.extend(close_type_arguments(builder, &target.type_args)?);
    let models = crate::argument_models::close_argument_model_inputs(builder, &target.argument_models)?;
    let typed_body = instantiate_with_argument_models(body, &closed, &[], std::sync::Arc::clone(&models))?;
    let mut owned = owned_callable_slots(builder, body, &typed_body, arguments, &target.binding, 0, &mut closed)?;
    for (index, parameter) in body.params.iter().enumerate() {
        let IncanType::TypeVar(binder) = &parameter.ty else {
            continue;
        };
        let Some(model) = models.iter().find(|model| model.binder == *binder) else {
            continue;
        };
        let Some(argument) = body.type_parameters.iter().position(|name| name == binder) else {
            continue;
        };
        if matches!(closed[argument].callable_view_signature(), IncanType::Function { .. })
            && model.signature.parameters.iter().any(|slot| slot.parameter.has_default)
        {
            let slot = plan_index(index);
            if !owned.contains(&slot) {
                owned.push(slot);
            }
        }
    }
    if !models.is_empty() {
        owned.sort_unstable();
    }
    let mut concrete_body = if owned.is_empty() {
        typed_body
    } else {
        instantiate_with_argument_models(body, &closed, &owned, std::sync::Arc::clone(&models))?
    };
    if !models.is_empty() {
        crate::options::retain_projected_call_carriers(module, builder, &concrete_body)?;
    }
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
    request_projected_instance(
        &mut builder.instances,
        body,
        closed,
        owned,
        false,
        callable_defaults,
        models,
    );
    lower_local_call(module, builder, target, &concrete_body, arguments, destination, span)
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
    let operands = ordered_arguments(module, builder, &target.binding, arguments, body, span)?;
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
    validate_source_input_call(module, builder, body)?;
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
    let CalleeKind::Instantiated(path, type_arguments) = &callee else {
        return Err("open native call did not retain its checked type arguments".into());
    };
    let parameters = operands
        .iter()
        .map(|operand| value_type(builder, operand))
        .collect::<Result<_, _>>()?;
    builder.externals.push(ExternalFunction {
        path: path.clone(),
        type_arguments: type_arguments.clone(),
        parameters,
        return_type: result.clone(),
        span: span.clone(),
    });
    let output = call_destination(builder, destination, result.clone(), span)?;
    lower_callable_result(builder, callee, operands, output, result, span)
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

/// Return whether a retained adoption records this associated target as its checked trait slot.
fn is_trait_associated_target(module: &BodyIrModule, target: &NamedCallableTarget) -> bool {
    match &target.canonical {
        Some(identity) => module
            .trait_implementations
            .iter()
            .any(|implementation| implementation.method == *identity),
        None => false,
    }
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
    body: &Body,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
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
    let operands = ordered_arguments(module, builder, &target.binding, arguments, body, span)?;
    if body.is_async {
        let Some(place) = destination else {
            return Err("unsupported Body IR async call without carrier".into());
        };
        let output = scalar_place(builder, place, span)?;
        return construct_future(module, builder, body, operands, output, span);
    }
    let callee = CalleeKind::Planned(function_name(module, body));
    emit_selected_body_call(module, builder, body, callee, operands, destination, span)
}

/// Preserve the selected body's result carrier and unwind cleanup for direct and guarded static calls.
pub fn emit_selected_body_call(
    module: &BodyIrModule,
    builder: &mut Builder,
    body: &Body,
    callee: CalleeKind,
    operands: Vec<Operand>,
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    validate_source_input_call(module, builder, body)?;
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
    let mut owned_closure = false;
    if matches!(result_type, PlanType::Closure(_) | PlanType::BorrowingClosure(_)) {
        // The destination's function type takes the returned closure's own boxed representation.
        if output.projection != incan_mir_plan_native::Projection::Whole {
            return Err("unsupported Body IR projected closure result".into());
        }
        builder.locals[table_position(output.local)].ty = result_type.clone();
        owned_closure = true;
    } else if matches!(result_type, PlanType::Model(..))
        && matches!(place_type(&builder.locals, &output), PlanType::FunctionPointer(_))
        && output.projection == incan_mir_plan_native::Projection::Whole
    {
        // The selected body returns the same checked adopter on every path. Keep that carrier in the call temporary.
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
        terminate_call(builder, callee, operands, result.clone(), span);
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
        terminate_call(builder, callee, operands, output, span);
    }
    Ok(())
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
    if target.trait_arguments.is_none() && !is_trait_associated_target(module, &target) {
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
    let selected = owner_implementation(module, target.canonical.as_ref(), None, arguments.as_deref(), &owner)?;
    let body_index = associated_default_body(
        module,
        builder,
        &selected.identity,
        &owner,
        selected.adoption.as_deref(),
    )?;
    if Some(&selected.identity) == target.canonical.as_ref() {
        return Ok((target, body_index));
    }
    let resolved = target.to_mut();
    resolved.direct_call_id = body_index
        .or_else(|| builder.program.body_indices.unique(&selected.identity))
        .map(|index| module.bodies[index].direct_call_id.clone());
    resolved.canonical = Some(selected.identity);
    Ok((target, body_index))
}

/// Find the associated default specialized to the selected owner and adoption of the shared trait slot.
fn associated_default_body(
    module: &BodyIrModule,
    builder: &Builder,
    identity: &CanonicalSymbolId,
    owner: &PlanType,
    adoption: Option<&[TraitTypeArgument]>,
) -> Result<Option<usize>, String> {
    let mut selected: Option<usize> = None;
    for index in builder.program.body_indices.candidates(identity) {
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
                    builder.constructors(),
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
