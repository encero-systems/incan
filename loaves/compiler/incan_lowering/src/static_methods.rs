//! Lower static methods, including SDK static methods and their receivers and forwarders.

use incan_mir_plan_native::{
    Callee, CalleeKind, ExternalFunction, Function, Local, Operand, Parameter, Place, PlanType, Projection, RvalueKind,
    SourceSpan, TerminatorKind, Unwind, assign as plan_assign, block as plan_block, place as plan_place,
};
use incan_semantics_core::body_ir::{
    ArgumentBinding, ArgumentElement, BodyIrModule, GlobalPlace, LoafCallable, MethodTarget, OwnershipFact,
    Place as SourcePlace, PlaceOperand,
};
use incan_semantics_core::{IncanInputAccess, IncanType};

use crate::call_arguments::{SlotPolicy, call_parameter_type, has_defaulted_slots, ordered_slot_operands};
use crate::callable_calls::{emit_selected_body_call, lower_callable_result};
use crate::classes::{frame_type, function_name};
use crate::closure_lifting::synthesize;
use crate::closures::return_representation;
use crate::computed_statics::{guarded_static_call, initialize_module_statics, is_computed_static, static_owner};
use crate::decls::static_slot;
use crate::defaults::library_default_arguments;
use crate::explicit_arguments::explicit_place_argument;
use crate::frame::{Builder, read_place, terminate_call, value_type};
use crate::layout_types::{native_source_type, shared_receiver_type};
use crate::list_methods::call_destination;
use crate::method_calls::{instantiated_method_declaration, method_ordinary_operands, owner_method_index};
use crate::models::field_path;
use crate::nominal_instances::instance_arguments;
use crate::plan_indices::{plan_index, table_position};
use crate::static_projection_forwarder::StaticProjectionForwarder;
use crate::static_projections::prepare_projected_method;
use crate::static_sdk_forwarder::static_sdk_delegation;
use crate::static_storage::computed_static_type;
use crate::type_parameters::substitute;
use crate::types::static_method_result_type;

/// The checked call one static method lowers: its target, receiver read, storage and written arguments.
pub struct StaticCall<'a> {
    pub target: &'a MethodTarget,
    pub read: &'a PlaceOperand,
    pub global: &'a GlobalPlace,
    pub arguments: &'a [ArgumentElement],
    pub destination: &'a Option<SourcePlace>,
}

/// Resolve a checked type against the frame's tables.
fn frame_carrier(builder: &Builder, ty: &IncanType) -> Result<PlanType, String> {
    native_source_type(
        builder.constructors(),
        builder.nominals(),
        builder.enums(),
        &builder.unions,
        ty,
        &builder.intrinsics,
        "",
    )
}

/// The standard library method a call on this computed static delegates to, by the same selection its declaration
/// made: a model static whose method slot no retained body fills.
pub fn static_sdk_call<'m>(
    module: &'m BodyIrModule,
    builder: &Builder,
    target: &MethodTarget,
    global: &GlobalPlace,
) -> Result<Option<&'m LoafCallable>, String> {
    let Some(canonical) = target.canonical.as_ref() else {
        return Ok(None);
    };
    let owner = frame_carrier(builder, &global.ty)?;
    if !matches!(owner, PlanType::Model(..)) {
        return Ok(None);
    }
    static_sdk_delegation(module, &owner, canonical)
}

/// Call a checked SDK method under the actual static guard after evaluating its bound ordinary arguments. The
/// forwarder is the one the frame's declaration closed; lowering claims it from the call's operation recipe.
pub fn lower_static_sdk_method(
    module: &BodyIrModule,
    builder: &mut Builder,
    delegation: &LoafCallable,
    call: &StaticCall<'_>,
    span: &SourceSpan,
) -> Result<(), String> {
    let StaticCall {
        target,
        read,
        global,
        arguments,
        destination,
    } = *call;
    require_supported_static_sdk_call(delegation, call)?;
    let slot = static_slot(&builder.program.statics, global)?;
    if !is_computed_static(&builder.program.statics[slot]) {
        return Err("this standard library static method requires a computed static receiver".into());
    }
    let forwarder = claimed_forwarder(builder)?;
    let crate::closure_evaluator::LiftedDeclaration::StaticSdk(forwarder) = forwarder.as_ref() else {
        return Err("checked static method recipe names another helper than its forwarder".into());
    };
    match forwarder.receiver() {
        PlanType::ModelRef(..) if read.fact == OwnershipFact::Borrow => {}
        PlanType::ModelMutRef(..) if read.fact == OwnershipFact::MutBorrow => {}
        PlanType::ModelRef(..) => return Err("the standard library static method requires a shared receiver".into()),
        _ => return Err("the standard library static method requires a mutable receiver".into()),
    }
    let ordinary_types = forwarder.ordinary_types();
    let operands = if has_defaulted_slots(&target.binding) {
        library_default_arguments(
            module,
            builder,
            delegation,
            &target.binding,
            &arguments[1..],
            &ordinary_types,
            span,
            1,
        )?
    } else {
        let policy = SlotPolicy {
            offset: 1,
            ..SlotPolicy::default()
        };
        ordered_slot_operands(builder, &target.binding, arguments, &ordinary_types, span, &policy)?
    };
    let result = forwarder.result().clone();
    let name = forwarder.name().to_owned();
    let method = builder.claim_declared(forwarder.external(), span)?.callee(builder);
    synthesize(builder, forwarder.lower(method));
    let owner_module = static_owner(&builder.program.statics[slot]);
    initialize_module_statics(builder, &owner_module, span)?;
    let output = call_destination(builder, destination, result.clone(), span)?;
    let callee = guarded_static_call(builder, slot, name, read.fact == OwnershipFact::MutBorrow)?;
    lower_callable_result(builder, callee, operands, output, result, span)
}

/// Read the forwarder the frame's declaration closed for this call, before any operand is evaluated.
fn claimed_forwarder(builder: &Builder) -> Result<std::sync::Arc<crate::closure_evaluator::LiftedDeclaration>, String> {
    use incan_mir_plan_native::operation_recipe::{CallOperation, OperationRoute};
    let claim =
        builder.require_operation(internal_models_native::namespace_operation_sites::OperationInput::Primary)?;
    let OperationRoute::Call(CallOperation::Declared(effect)) = &claim.recipe().route else {
        return Err("checked static method has another native operation recipe".into());
    };
    builder.recipe_helper(claim.effects(), *effect)
}

/// A computed static's SDK method call passes only inferred inputs to an unprojected receiver, with no explicit trait
/// or type arguments, and its checked binding covers every argument and declared parameter.
fn require_supported_static_sdk_call(delegation: &LoafCallable, call: &StaticCall<'_>) -> Result<(), String> {
    let StaticCall {
        target,
        read,
        arguments,
        ..
    } = *call;
    if let Some(frame) = delegation.declaration_frame()
        && frame
            .params
            .iter()
            .any(|parameter| parameter.input_access != IncanInputAccess::Inferred)
    {
        return Err("unsupported Body IR explicit input through a computed static SDK method".into());
    }
    if !read.place.projection.is_empty() || arguments.is_empty() {
        return Err("standard library static method argument count or projected receiver is unsupported".into());
    }
    if target.loaf_trait.is_some() || !target.type_args.is_empty() || !delegation.native_type_arguments.is_empty() {
        return Err("standard library static methods cannot supply explicit trait or method type parameters".into());
    }
    match &target.binding {
        ArgumentBinding::Resolved {
            arguments: bound,
            defaulted_slots,
            ..
        } => {
            if bound.len() + 1 != arguments.len()
                || bound.len() + defaulted_slots.len() + 1 != delegation.parameters.len()
            {
                return Err("standard library static method argument binding is unsupported".into());
            }
        }
        _ => return Err("standard library static method arguments have no checked binding".into()),
    }
    Ok(())
}

/// Validate canonical storage, selected receiver passing and a nonescaping result before calling under its guard.
pub fn lower_static_method_body(
    module: &BodyIrModule,
    builder: &mut Builder,
    call: &StaticCall<'_>,
    span: &SourceSpan,
) -> Result<(), String> {
    let StaticCall {
        target,
        read,
        global,
        arguments,
        destination,
    } = *call;
    let slot = static_slot(&builder.program.statics, global)?;
    let projected_mutation = read.fact == OwnershipFact::MutBorrow && !read.place.projection.is_empty();
    if !projected_mutation && !is_computed_static(&builder.program.statics[slot]) {
        return Err("unsupported Body IR noncomputed global method receiver".into());
    }
    let owner = frame_carrier(builder, &global.ty)?;
    if !projected_mutation && !matches!(owner, PlanType::Model(..)) {
        return Err("unsupported Body IR nonmodel global method receiver".into());
    }
    let selected = computed_static_type(builder, &read.place, global)?;
    let index = owner_method_index(module, target, &selected, builder)?;
    let body = instantiated_method_declaration(module, builder, target, index, arguments, span)?;
    let frame = crate::call_arguments::CallFrame {
        signature: body.as_ref(),
        template: &module.bodies[index],
    };
    let receiver = frame_type(
        builder.constructors(),
        builder.nominals(),
        builder.enums(),
        &body.locals[0],
        &builder.intrinsics,
        "",
    )?;
    match &receiver {
        PlanType::ModelMutRef(..) => {
            if read.fact != OwnershipFact::MutBorrow {
                return Err("unsupported Body IR global method without checked mutable receiver".into());
            }
        }
        PlanType::ModelRef(..) | PlanType::EnumRef(..) => {
            if read.fact != OwnershipFact::Borrow {
                return Err("unsupported Body IR global method without checked shared receiver".into());
            }
        }
        _ => return Err("unsupported Body IR global method receiver frame".into()),
    }
    let declared_result = frame_carrier(builder, &body.return_type)?;
    let result = return_representation(&body, declared_result)?;
    if !static_method_result_type(&result) {
        return Err("unsupported Body IR global method borrowed or unproven result".into());
    }
    let operands = method_ordinary_operands(module, builder, target, arguments, frame, span)?;
    let mut symbol = function_name(module, &body);
    if projected_mutation {
        let (callee, arguments) = prepare_projected_method(
            builder,
            &read.place,
            operands,
            result,
            span,
            |frame, place, mut arguments, output| {
                let operand = explicit_place_argument(
                    frame,
                    place,
                    OwnershipFact::MutBorrow,
                    &receiver,
                    IncanInputAccess::Exclusive,
                    span,
                )?;
                arguments.insert(0, operand);
                terminate_call(frame, CalleeKind::Planned(symbol), arguments, output, span);
                Ok(())
            },
        )?;
        return emit_selected_body_call(module, builder, frame, callee, arguments, destination, span);
    }
    let owner_module = static_owner(&builder.program.statics[slot]);
    initialize_module_statics(builder, &owner_module, span)?;
    if !read.place.projection.is_empty() {
        let fields = field_path(
            builder.tables(),
            owner.clone(),
            &read.place.projection,
            read.place.projection.len(),
        )?;
        let inputs = operands
            .iter()
            .map(|operand| value_type(builder, operand))
            .collect::<Result<_, _>>()?;
        let root_reference = shared_receiver_type(owner)?;
        let wrapper = StaticProjectionForwarder::name(
            &builder.name,
            &builder.program.statics[slot],
            &builder.program.decorated_bindings,
            &builder.helper_site_suffix(),
        );
        let forwarder = StaticProjectionForwarder::new(wrapper.clone(), root_reference, inputs, result.clone(), span);
        synthesize(builder, forwarder.lower(symbol, receiver, fields));
        symbol = wrapper;
    }
    let callee = guarded_static_call(builder, slot, symbol, read.fact == OwnershipFact::MutBorrow)?;
    emit_selected_body_call(module, builder, frame, callee, operands, destination, span)
}
