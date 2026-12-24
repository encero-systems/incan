//! Lower calls to library methods with their receivers, arguments, and results.

use incan_mir_plan_native::{CalleeKind, Operand, Place, PlanType, RvalueKind, SourceSpan, assign as plan_assign};
use incan_semantics_core::body_ir::{
    ArgumentElement, BinOp, BodyIrModule, LoafCallable, MethodTarget, Operand as SourceOperand, Place as SourcePlace,
};
use incan_semantics_core::{IncanType, generic};

use crate::async_::construct_boxed_future;
use crate::call_arguments::call_parameter_type;
use crate::callable_calls::checked_type_arguments;
use crate::callable_values::lower_callable_bound_call;
use crate::calls::{instantiated_external_call, library_call_operands, native_delegation};
use crate::checked_values::{clone_nominal_operand, scalar_place};
use crate::closures::return_representation;
use crate::derived_methods::{
    comparison_dunder, is_derived_clone, is_derived_display, lower_comparison_dunder, lower_derived_clone,
    receiver_declares_method, slot_name,
};
use crate::element_borrows::mutable_element_reference;
use crate::element_places::is_element_place;
use crate::fallible_factories::fallible_factory;
use crate::frame::{Builder, dereferenced_place, place_type, read_place, temporary};
use crate::function_frames::frame_parameter_type;
use crate::json_builtins::lower_model_json_builtin;
use crate::layout_types::{native_source_type, shared_receiver_type};
use crate::list_methods::{call_destination, materialized_receiver};
use crate::method_calls::{lower_authored_enum_inequality, receiver_fills_slot, receiver_method_identity};
use crate::model_values::is_json_serialize_method;
use crate::models::model_place;
use crate::nominal_instances::{instance_arguments, template_base};
use crate::operand_borrows::lower_display_str;
use crate::plan_indices::table_position;
use crate::sdk_generic_callables::{sdk_callable_type, sdk_callable_type_arguments, sdk_owned_callable_bindings};
use crate::shared_callables::shared_sdk_operands;
use crate::type_parameters::substitute;
use crate::unions::require_native_union_signature;

/// Call a stdlib method in the SDK crate that compiled it.
///
/// Borrow the retained receiver as the compiled crate declares it, then bind remaining arguments as for a local method.
/// The driver validates the complete signature against that crate's metadata.
///
/// An explicit trait implementation retains its native Self and trait arguments separately from owner binders. The
/// receiver closes owner placeholders, and the recorded native arguments select the exact compiled trait item.
pub fn lower_library_method(
    module: &BodyIrModule,
    builder: &mut Builder,
    delegation: &LoafCallable,
    target: &MethodTarget,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if !target.type_args.is_empty() && target.loaf_trait.is_none() {
        return Err("unsupported Body IR type arguments on a stdlib method".into());
    }
    if delegation.parameters.is_empty() || arguments.is_empty() {
        return Err("unsupported Body IR stdlib method without a receiver".into());
    }
    let names: Vec<String> = delegation.type_parameters.clone();
    let reference = library_receiver(builder, delegation, &arguments[0], span)?;
    let closed = library_method_arguments(builder, delegation, target, &reference, &names)?;
    let mut parameters = vec![place_type(&builder.locals, &reference)];
    let mut ordinary_types = library_ordinary_parameter_types(builder, delegation, &names, &closed)?;
    let owned = sdk_owned_callable_bindings(builder, delegation, &target.binding, arguments, &ordinary_types)?;
    if delegation.declaration_frame().is_none() {
        for (index, ty) in ordinary_types.iter_mut().enumerate() {
            *ty = sdk_callable_type(builder, &delegation.parameters[index + 1], &names, &closed, &owned)?;
        }
    }
    parameters.extend(ordinary_types.iter().cloned());
    let argument_types = boxed_closure_argument_types(&ordinary_types);
    let result = library_method_result(builder, delegation, target, destination, &names, &closed, span)?;
    let ordinary = library_method_operands(
        module,
        builder,
        delegation,
        target,
        arguments,
        (&argument_types, &ordinary_types),
        span,
    )?;
    let mut operands = vec![read_place(reference.clone(), true, span)];
    operands.extend(ordinary);
    let type_arguments = sdk_callable_type_arguments(builder, delegation, &names, &closed, &owned)?;
    let output = call_destination(builder, destination, result.clone(), span)?;
    if crate::iterator_methods::is_iterator_adapter(module, target)
        && target.canonical.as_ref() == Some(&delegation.canonical)
    {
        crate::iterator_methods::retain_adapter_result(builder, &output, &result);
    }
    // A published standard fallible-iterator default calls the standard primitives' factory on an owned copy of its
    // source, at the concrete carrier's checked type arguments.
    if let Some(factory) = fallible_factory(builder.constructors(), module, target, &result, &builder.intrinsics)? {
        let PlanType::ModelRef(owner, name) = place_type(&builder.locals, &reference) else {
            return Err("unsupported Body IR standard factory borrowed source".into());
        };
        let source = PlanType::Model(owner, name);
        if factory.arguments.get(2) != Some(&source) {
            return Err("unsupported Body IR standard factory source ABI".into());
        }
        parameters[0] = source;
        operands[0] = clone_nominal_operand(builder, reference, span)?;
        return instantiated_external_call(
            builder,
            &factory.path,
            factory.arguments,
            parameters,
            result,
            operands,
            output,
            span,
        );
    }
    let Some(path) = delegation.rust_path() else {
        return Err("unsupported Body IR stdlib method native identity".into());
    };
    if let PlanType::Future(outputs) = &result {
        let [output_type] = outputs.as_slice() else {
            return Err("the standard library method future requires exactly one output type".into());
        };
        if target.loaf_trait.is_some() {
            return Err("a standard library trait method cannot return this future type".into());
        }
        // A compiled source method is exported as a crate-root function whose first argument is the receiver loan.
        // Only a native inherent method keeps the owner on the callable path.
        let callee = if delegation.declaration_frame().is_some() {
            CalleeKind::Instantiated(path, type_arguments)
        } else {
            CalleeKind::FutureMethod(path, type_arguments)
        };
        return construct_boxed_future(builder, callee, parameters, output_type.clone(), operands, output, span);
    }
    // Like a source method's, an owned result (text, an enum, a model, a collection) gets an owner in the caller, so a
    // discarded or matched result is dropped as well.
    instantiated_external_call(
        builder,
        &path,
        type_arguments,
        parameters,
        result,
        operands,
        output,
        span,
    )
}

/// Prepare bound ordinary operands, using a retained partial's presets or the callee's own defaults.
fn library_method_operands(
    module: &BodyIrModule,
    builder: &mut Builder,
    delegation: &LoafCallable,
    target: &MethodTarget,
    arguments: &[ArgumentElement],
    (argument_types, ordinary_types): (&[PlanType], &[PlanType]),
    span: &SourceSpan,
) -> Result<Vec<Operand>, String> {
    // A member partial of a linked class binds its presets from the frame its owner retains for that name, as a unit of
    // the class's own package may call it (DD-0007); every other call binds the callee's own defaults.
    let partial = match delegation.declaration_frame() {
        Some(frame) => crate::method_calls::method_partial_arguments(
            module,
            builder,
            target,
            arguments,
            frame,
            argument_types,
            span,
        )?,
        None => None,
    };
    let boxed_operands = match partial {
        Some(values) => values,
        None => library_call_operands(
            module,
            builder,
            delegation,
            &target.binding,
            arguments,
            argument_types,
            span,
            1,
            false,
        )?,
    };
    shared_sdk_operands(builder, ordinary_types, boxed_operands, span)
}

/// The plan types of a stdlib method's parameters after its receiver: the declaring frame's checked parameter types,
/// or the native types of the delegation's substituted parameters, each a supported native union.
fn library_ordinary_parameter_types(
    builder: &Builder,
    delegation: &LoafCallable,
    names: &[String],
    closed: &[IncanType],
) -> Result<Vec<PlanType>, String> {
    let mut ordinary_types: Vec<PlanType> = Vec::new();
    for index in 1..delegation.parameters.len() {
        let parameter = substitute(&delegation.parameters[index], names, closed)?;
        require_native_union_signature(&parameter, &builder.intrinsics, native_delegation(delegation))?;
        match delegation.declaration_frame() {
            Some(frame) => ordinary_types.push(call_parameter_type(builder, frame.into(), &frame.params[index])?),
            None => ordinary_types.push(native_source_type(
                builder.constructors(),
                builder.nominals(),
                builder.enums(),
                &builder.unions,
                &parameter,
                &builder.intrinsics,
                "",
            )?),
        }
    }
    Ok(ordinary_types)
}

/// The types the arguments are evaluated at: a cloneable SDK callable is evaluated as the ordinary boxed closure, then
/// transferred into its shared carrier.
fn boxed_closure_argument_types(ordinary_types: &[PlanType]) -> Vec<PlanType> {
    ordinary_types
        .iter()
        .map(|ty| match ty {
            PlanType::SharedCallable(signature) => PlanType::Closure(signature.clone()),
            other => other.clone(),
        })
        .collect()
}

/// Close native Self from the concrete nominal frame or checked scalar receiver, then checked trait and method binders.
fn library_method_arguments(
    builder: &Builder,
    delegation: &LoafCallable,
    target: &MethodTarget,
    reference: &Place,
    names: &[String],
) -> Result<Vec<IncanType>, String> {
    let Some(selected) = &target.loaf_trait else {
        return library_receiver_arguments(builder, reference, names);
    };
    if delegation.rust_path().as_deref() != Some(selected.native_item.as_str())
        || names.first().map(String::as_str) != Some("Self")
    {
        return Err("the selected standard library trait method differs from its checked call target".into());
    }
    let mut closed = match place_type(&builder.locals, reference) {
        PlanType::ModelRef(..) | PlanType::ModelMutRef(..) => {
            library_receiver_arguments(builder, reference, &["Self".to_string()])?
        }
        _ => match &selected.receiver_type {
            Some(receiver) => checked_type_arguments(builder, std::slice::from_ref(receiver))?,
            None => return Err("the standard library scalar receiver has no checked Self type".into()),
        },
    };
    // A selected native signature has already closed its trait binders; only Self remains a source binder. Its
    // complete native argument vector is still substituted and validated at the external call boundary.
    if names.len() == 1 && !delegation.native_type_arguments.is_empty() {
        return Ok(closed);
    }
    closed.extend(checked_type_arguments(builder, &selected.type_arguments)?);
    closed.extend(checked_type_arguments(builder, &target.type_args)?);
    if closed.len() != names.len() {
        return Err("the standard library trait method type argument count is unsupported".into());
    }
    Ok(closed)
}

/// Use the frontend-retained concrete SDK factory result, with native metadata still checking the exact return carrier.
fn library_method_result(
    builder: &mut Builder,
    delegation: &LoafCallable,
    target: &MethodTarget,
    destination: &Option<SourcePlace>,
    names: &[String],
    closed: &[IncanType],
    span: &SourceSpan,
) -> Result<PlanType, String> {
    if target.loaf_trait.is_some()
        && let Some(place) = destination
    {
        let output = scalar_place(builder, place, span)?;
        return Ok(place_type(&builder.locals, &output));
    }
    let returned = substitute(&delegation.return_type, names, closed)?;
    require_native_union_signature(&returned, &builder.intrinsics, native_delegation(delegation))?;
    let result = native_source_type(
        builder.constructors(),
        builder.nominals(),
        builder.enums(),
        &builder.unions,
        &returned,
        &builder.intrinsics,
        "",
    )?;
    // A published method's declaration frame represents its result as a function's does: a direct returned view is a
    // reference to its source place.
    match delegation.declaration_frame() {
        Some(frame) => return_representation(frame, result),
        None => Ok(result),
    }
}

/// Close SDK owner binders from the retained receiver; a trait's Self binder takes that entire concrete owner.
fn library_receiver_arguments(builder: &Builder, receiver: &Place, names: &[String]) -> Result<Vec<IncanType>, String> {
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let owner = match place_type(&builder.locals, receiver) {
        PlanType::ModelRef(index, _) | PlanType::ModelMutRef(index, _) => index,
        _ => return Err("the standard library method receiver type arguments are unsupported".into()),
    };
    let declaration = &builder.nominals()[table_position(owner)];
    let arguments = instance_arguments(declaration)?;
    if names.len() == 1 && names[0] == "Self" {
        if arguments.is_empty() {
            return Ok(vec![IncanType::Named(declaration.name.clone())]);
        }
        return Ok(vec![generic(template_base(declaration), arguments)]);
    }
    if arguments.len() == names.len() {
        return Ok(arguments);
    }
    Err("the standard library method owner type arguments are unsupported".into())
}

/// Borrow the receiver place as the library method declares it. A compiled source method may receive a reborrow
/// of a reference-carrying field when its selected receiver is the field's referent.
fn library_receiver(
    builder: &mut Builder,
    delegation: &LoafCallable,
    argument: &ArgumentElement,
    span: &SourceSpan,
) -> Result<Place, String> {
    let declared = &delegation.parameters[0];
    let Some(value) = argument.as_one() else {
        return Err("unsupported Body IR stdlib method spread receiver".into());
    };
    let SourceOperand::Place(read) = value else {
        return Err("unsupported Body IR stdlib method nonplace receiver".into());
    };
    if is_element_place(builder, &read.place)? {
        return element_library_receiver(builder, declared, &read.place, span);
    }
    let mut receiver = model_place(
        builder.tables(),
        &builder.locals,
        &read.place,
        span,
        builder.local_offset,
    )?;
    receiver.local += builder.local_offset;
    let mut source = place_type(&builder.locals, &receiver);
    if let Some(referent) = compiled_receiver_referent(builder, delegation, &source)? {
        receiver = dereferenced_place(&receiver, referent.clone(), span)?;
        source = referent;
    }
    let ty = library_receiver_parameter_type(declared, source, &builder.name, span)?;
    let reference = temporary(builder, ty, span);
    let loan = if matches!(declared, IncanType::RefMut(_)) {
        RvalueKind::MutBorrow(receiver)
    } else {
        RvalueKind::Borrow(receiver)
    };
    builder.emit(plan_assign(reference.clone(), loan, span));
    Ok(reference)
}

/// Declare the compiled method's receiver loan from the checked source storage after any required reborrow.
pub(crate) fn library_receiver_parameter_type(
    declared: &IncanType,
    source: PlanType,
    body: &str,
    span: &SourceSpan,
) -> Result<PlanType, String> {
    match (declared, source) {
        (IncanType::Ref(_), source) => shared_receiver_type(source),
        (IncanType::RefMut(_), PlanType::Model(owner, name)) => Ok(PlanType::ModelMutRef(owner, name)),
        (IncanType::RefMut(_), source) => Err(format!(
            "the mutable standard library receiver requires a nominal layout; body={body}; receiver={source:?}; at={}:{}:{}",
            span.file, span.line, span.column
        )),
        _ => Err("unsupported Body IR by-value stdlib method receiver".into()),
    }
}

/// Use the producer's checked receiver ABI to identify a stored nominal reference that needs a reborrow.
/// Matching the exact owner preserves a native method's distinct receiver types, including a reference to a reference.
fn compiled_receiver_referent(
    builder: &Builder,
    delegation: &LoafCallable,
    source: &PlanType,
) -> Result<Option<PlanType>, String> {
    let (Some(frame), PlanType::ModelRef(owner, name) | PlanType::ModelMutRef(owner, name)) =
        (delegation.declaration_frame(), source)
    else {
        return Ok(None);
    };
    let parameter = frame
        .params
        .first()
        .ok_or("compiled method has no checked receiver slot")?;
    let expected = frame_parameter_type(
        builder.constructors(),
        builder.nominals(),
        builder.enums(),
        frame,
        parameter,
        &builder.intrinsics,
        &builder.file,
    )?;
    let reborrow = match expected {
        PlanType::ModelRef(expected, label) => expected == *owner && label == *name,
        PlanType::ModelMutRef(expected, label) => {
            expected == *owner && label == *name && matches!(source, PlanType::ModelMutRef(..))
        }
        _ => false,
    };
    Ok(reborrow.then(|| PlanType::Model(*owner, name.clone())))
}

/// Lower a standard-library slot through the behavior a derive or a held callable gives the receiver.
///
/// A checked implementation takes precedence over a derive. For other standard slots, a receiver declaration of
/// the slot name can still select ordinary dispatch. A
/// checked Serialize default that still names the protocol itself keeps the canonical JSON implementation; retaining
/// that default is not an override.
pub fn lower_standard_slot(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: &MethodTarget,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<bool, String> {
    let json = is_json_serialize_method(target);
    let mut json_default = false;
    if receiver_fills_slot(module, target, builder, &arguments[0], span)? {
        if !json {
            return Ok(false);
        }
        let selected = receiver_method_identity(module, target, builder, &arguments[0], span)?;
        if selected != target.canonical {
            return Ok(false);
        }
        // A retained default points at the protocol itself; only a distinct implementation overrides that slot.
        json_default = true;
    }
    let comparison = comparison_dunder(target);
    let clone = is_derived_clone(target);
    let standard_slot = json || clone || is_derived_display(target) || comparison.is_some();
    let checked_authored_slot =
        target.trait_arguments.is_some() && (clone || matches!(comparison, Some(BinOp::Eq | BinOp::Ne)));
    if standard_slot
        && !checked_authored_slot
        && !json_default
        && receiver_declares_method(module, builder, &arguments[0], &slot_name(target), span)?
    {
        return Ok(false);
    }
    if json {
        lower_model_json_builtin(builder, arguments, destination, span)?;
        return Ok(true);
    }
    if clone {
        lower_derived_clone(builder, arguments, destination, span)?;
        return Ok(true);
    }
    if let Some(operator) = comparison {
        if operator == BinOp::Ne
            && lower_authored_enum_inequality(module, builder, target, arguments, destination, span)?
        {
            return Ok(true);
        }
        lower_comparison_dunder(module, builder, operator, arguments, destination, span)?;
        return Ok(true);
    }
    if is_derived_display(target) {
        lower_display_str(builder, arguments, destination, span)?;
        return Ok(true);
    }
    lower_callable_bound_call(module, builder, target, arguments, destination, span)
}

/// Borrow an indexed receiver as the stdlib method declares it: exclusively in place, or shared through its copy.
fn element_library_receiver(
    builder: &mut Builder,
    declared: &IncanType,
    source: &SourcePlace,
    span: &SourceSpan,
) -> Result<Place, String> {
    match declared {
        IncanType::RefMut(_) => mutable_element_reference(builder, source, span),
        IncanType::Ref(_) => {
            let copied = materialized_receiver(builder, source, span)?;
            let PlanType::Model(owner, name) = place_type(&builder.locals, &copied) else {
                return Err("the standard library element receiver requires a nominal layout".into());
            };
            let reference = temporary(builder, PlanType::ModelRef(owner, name), span);
            builder.emit(plan_assign(reference.clone(), RvalueKind::Borrow(copied), span));
            Ok(reference)
        }
        _ => Err("the standard library method cannot consume this element receiver".into()),
    }
}
