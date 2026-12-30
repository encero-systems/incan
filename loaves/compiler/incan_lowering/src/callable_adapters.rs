//! Native forwarding items for function values with authored input contracts.

use incan_mir_plan_native::{CalleeKind, Function, Local, Parameter, PlanType, RvalueKind, SourceSpan, assign, place};
use incan_semantics_core::body_ir::{CallableParam, Operand, OwnershipFact};
use incan_semantics_core::{IncanInputAccess, IncanType};

use crate::call_arguments::owned_collection;
use crate::callable_values::{CallableView, call_closure};
use crate::carrier_operands::boundary_plan_operand;
use crate::checked_values::scalar_place;
use crate::closure_lifting::{move_closure, synthesize};
use crate::closures::{callable_copy_type, callable_signature, closure_arguments, closure_constructor};
use crate::element_places::is_element_place;
use crate::explicit_arguments::{explicit_place_argument, reference_contract};
use crate::frame::{Builder, place_type, read_place, temporary, terminate_call, value_type};
use crate::function_items::FunctionItem;
use crate::hashed_collections::cloned_collection;
use crate::list_values::cloned_list;
use crate::plan_indices::{plan_index, table_position};
use crate::slice_inputs::read_only_list_slot;
use crate::statements::{finish_return, is_nominal_type, is_owned_callable};
use crate::string_input::{SyntheticFrame, synthetic_builder};

/// The callable known to a forwarding frame: a named item, with a Loaf item's declared call, or one captured operand.
enum ForwardedCallable {
    Item(String, Option<incan_mir_plan_native::ExternalFunction>),
    Held(PlanType),
}

/// Forward a checked named item only when its native input frame differs from the destination.
/// A matching frame keeps the original function item, including its identity and every invocation. Besides authored
/// input contracts and defaults, a frame that takes a collection owned where the callable type lends it is forwarded,
/// and the forwarder copies that collection once.
pub(crate) fn adapt_item(
    builder: &mut Builder,
    destination: &incan_mir_plan_native::Place,
    item: FunctionItem,
    source: &[CallableParam],
    span: &SourceSpan,
) -> Result<FunctionItem, String> {
    let Some(IncanType::Function { params, .. }) = builder
        .checked_local_types
        .get(table_position(destination.local - builder.local_offset - 1))
        .map(IncanType::callable_view_signature)
    else {
        return Ok(item);
    };
    let defaults = builder.item_defaults.get(&item.0);
    let accesses = params
        .iter()
        .map(|parameter| parameter.input_access)
        .collect::<Vec<_>>();
    let explicit = defaults.is_some() || accesses.iter().any(|access| explicit_access(*access));
    let actual = callable_signature(&item.1)?;
    let inputs = actual.len().saturating_sub(1);
    if !explicit && !actual[..inputs].iter().any(owned_collection) {
        return Ok(item);
    }
    let wanted = callable_signature(&place_type(&builder.locals, destination))?;
    if wanted == actual || !explicit && !InputTransfer::copies_any(&wanted, &actual, &accesses) {
        return Ok(item);
    }
    let defaults = defaults.cloned();
    let name = item_adapter_name(&builder.name, &builder.helper_site_suffix());
    let source = source.iter().map(|parameter| parameter.input_access);
    let forwarded = forward_callable(
        builder,
        &name,
        ForwardedCallable::Item(
            item.0.clone(),
            crate::function_items::item_declaration(builder, &item.0, &actual, span),
        ),
        &wanted,
        &actual,
        &accesses,
        source,
        span,
    )?;
    builder.synthesized.push(forwarded);
    if let Some(defaults) = defaults {
        crate::function_items::save_item_defaults(builder, &name, defaults)?;
    }
    Ok((name.clone(), PlanType::FunctionItem(name, wanted), item.2))
}

/// Whether an input contract is authored or published rather than left to the caller's ordinary inference.
pub(crate) fn explicit_access(access: IncanInputAccess) -> bool {
    matches!(
        access,
        IncanInputAccess::Owned | IncanInputAccess::Shared | IncanInputAccess::InferredShared
    )
}

/// Name a checked function item's input forwarder by the position selecting its contextual type.
pub(crate) fn item_adapter_name(owner: &str, suffix: &str) -> String {
    format!("__incan_callable_inputs_{owner}{suffix}")
}

/// Declare one forwarded argument with the same stable native name as emission.
pub(crate) fn adapter_argument(index: usize, ty: &PlanType, span: &SourceSpan) -> Parameter {
    Parameter {
        name: format!("argument_{index}"),
        ty: ty.clone(),
        span: span.clone(),
    }
}

/// Capture the original callable once and build a forwarding frame only when the checked destination changes
/// its native argument slots. A function pointer is copied, while an existing environment is lent.
/// A local partial's presets never ask for a frame: its callers do not supply them.
pub(crate) fn adapt_held(
    builder: &mut Builder,
    destination: &incan_mir_plan_native::Place,
    value: &Operand,
    span: &SourceSpan,
) -> Result<bool, String> {
    let Some(IncanType::Function { params, .. }) = builder
        .checked_local_types
        .get(table_position(destination.local - builder.local_offset - 1))
        .map(IncanType::callable_view_signature)
    else {
        return Ok(false);
    };
    // A local partial's presets are bound inside it, so only the inputs its callers supply can need an adapter.
    if !params
        .iter()
        .any(|parameter| !parameter.is_partial_preset && explicit_access(parameter.input_access))
    {
        return Ok(false);
    }
    let Operand::Place(read) = value else { return Ok(false) };
    if read.place.global().is_some() || is_element_place(builder, &read.place)? {
        return Ok(false);
    }
    let accesses = params
        .iter()
        .map(|parameter| parameter.input_access)
        .collect::<Vec<_>>();
    let source = scalar_place(builder, &read.place, span)?;
    let source_type = place_type(&builder.locals, &source);
    let wanted = callable_signature(&place_type(&builder.locals, destination))?;
    let actual = callable_signature(&source_type)?;
    if wanted == actual {
        return Ok(false);
    }
    closure_arguments(&wanted)?;
    let (capture, captured, lending) = if callable_copy_type(&source_type) {
        let pointer_type = PlanType::FunctionPointer(actual.clone());
        let operand = read_place(source, false, span);
        if matches!(source_type, PlanType::FunctionItem(..)) {
            let pointer = temporary(builder, pointer_type.clone(), span);
            builder.emit(assign(pointer.clone(), RvalueKind::ReifyFunction(operand), span));
            (pointer_type, read_place(pointer, false, span), false)
        } else {
            (pointer_type, operand, false)
        }
    } else {
        let view = CallableView::declare(source_type, &actual)?;
        let carrier = view.carrier().clone();
        (carrier, view.emit(builder, source, span), true)
    };
    let name = format!(
        "__incan_held_callable_inputs_{}{}",
        builder.name,
        builder.helper_site_suffix()
    );
    let forwarded = forward_callable(
        builder,
        &name,
        ForwardedCallable::Held(capture.clone()),
        &wanted,
        &actual,
        &accesses,
        std::iter::repeat_n(IncanInputAccess::Inferred, accesses.len()),
        span,
    )?;
    synthesize(builder, forwarded);
    let constructor = format!("{name}_new");
    let mut environment = closure_constructor(
        &constructor,
        &name,
        &[capture],
        &wanted,
        false,
        span,
        false,
        false,
        lending,
    );
    if lending {
        crate::callable_values::use_lending_storage(&mut environment, &wanted);
    }
    let boxed = temporary(builder, environment.return_type.clone(), span);
    synthesize(builder, environment);
    terminate_call(
        builder,
        CalleeKind::Planned(constructor),
        vec![captured],
        boxed.clone(),
        span,
    );
    builder.owned.push(boxed.local);
    move_closure(
        builder,
        destination.clone(),
        read_place(boxed, true, span),
        wanted,
        false,
        span,
        lending,
    )?;
    Ok(true)
}

/// Invoke through ordinary loan and materialization operations, dropping values kept by the frame on return or unwind.
#[allow(clippy::too_many_arguments)] // A transfer relates the contextual and original frames and access slots.
fn forward_callable(
    builder: &mut Builder,
    name: &str,
    target: ForwardedCallable,
    wanted: &[PlanType],
    actual: &[PlanType],
    accesses: &[IncanInputAccess],
    source: impl ExactSizeIterator<Item = IncanInputAccess>,
    span: &SourceSpan,
) -> Result<Function, String> {
    let Some((result, inputs)) = wanted.split_last() else {
        return Err("missing callable result".into());
    };
    let Some((actual_result, actual_inputs)) = actual.split_last() else {
        return Err("missing function result".into());
    };
    if result != actual_result
        || inputs.len() != actual_inputs.len()
        || inputs.len() != accesses.len()
        || inputs.len() != source.len()
    {
        return Err("The function's parameters and result do not match the callable type".into());
    }
    let capture = match &target {
        ForwardedCallable::Held(capture) => Some(capture),
        ForwardedCallable::Item(..) => None,
    };
    let offset = i64::from(capture.is_some());
    let mut locals = Vec::with_capacity(wanted.len() + usize::from(capture.is_some()));
    locals.push(Local {
        ty: result.clone(),
        span: span.clone(),
    });
    let mut owned = Vec::new();
    let mut parameters = Vec::with_capacity(inputs.len() + usize::from(capture.is_some()));
    if let Some(capture) = capture {
        locals.push(Local {
            ty: capture.clone(),
            span: span.clone(),
        });
        parameters.push(Parameter {
            name: "callable".into(),
            ty: capture.clone(),
            span: span.clone(),
        });
    }
    for (index, ty) in inputs.iter().enumerate() {
        locals.push(Local {
            ty: ty.clone(),
            span: span.clone(),
        });
        parameters.push(adapter_argument(index, ty, span));
        if *ty == PlanType::String || is_nominal_type(ty) || owned_collection(ty) || is_owned_callable(ty) {
            owned.push(plan_index(index) + offset + 1);
        }
    }
    let frame = SyntheticFrame {
        locals,
        parameter_count: plan_index(parameters.len()),
        file: builder.file.clone(),
        module_identity: builder.module_identity.clone(),
        unions: Vec::new(),
        intrinsics: Vec::new(),
        name: name.to_owned(),
        owned,
    };
    let mut forwarder = synthetic_builder(builder.program.clone(), frame);
    forwarder.new_block(span);
    let mut arguments = Vec::with_capacity(inputs.len());
    for (index, (((provided, required), access), source_access)) in
        inputs.iter().zip(actual_inputs).zip(accesses).zip(source).enumerate()
    {
        arguments.push(forward_input(
            &mut forwarder,
            plan_index(index) + offset + 1,
            provided,
            required,
            *access,
            source_access,
            span,
        )?);
    }
    let output = temporary(&mut forwarder, result.clone(), span);
    match target {
        ForwardedCallable::Item(item, declaration) => {
            let callee = crate::function_items::item_callee(&mut forwarder, &item, declaration, span)?;
            terminate_call(&mut forwarder, callee, arguments, output.clone(), span);
        }
        ForwardedCallable::Held(PlanType::FunctionPointer(_)) => {
            let callee = CalleeKind::Value(read_place(place(1, span), false, span));
            terminate_call(&mut forwarder, callee, arguments, output.clone(), span);
        }
        ForwardedCallable::Held(_) => {
            call_closure(&mut forwarder, place(1, span), actual, arguments, output.clone(), span)?;
        }
    }
    if *result != PlanType::Never {
        finish_return(&mut forwarder, read_place(output, true, span), span)?;
    }
    builder.externals.append(&mut forwarder.externals);
    Ok(Function::new(
        name.to_owned(),
        parameters,
        result.clone(),
        forwarder.locals,
        forwarder.blocks,
        span.clone(),
    ))
}

/// Reuse the direct-call argument rules for an owned-to-shared loan or a borrowed-to-owned materialization.
fn forward_input(
    builder: &mut Builder,
    local: i64,
    provided: &PlanType,
    required: &PlanType,
    access: IncanInputAccess,
    source_access: IncanInputAccess,
    span: &SourceSpan,
) -> Result<incan_mir_plan_native::Operand, String> {
    let source = place(local, span);
    match InputTransfer::select(provided, required, access, source_access)? {
        InputTransfer::Direct => Ok(read_place(source, builder.owned.contains(&local), span)),
        InputTransfer::ViewList => {
            crate::slice_inputs::shared_list_view(builder, source, span).map(|(operand, _)| operand)
        }
        InputTransfer::Borrow => explicit_place_argument(
            builder,
            source,
            OwnershipFact::Borrow,
            required,
            IncanInputAccess::Shared,
            span,
        ),
        InputTransfer::Materialize => materialize_input(builder, source, provided, required, span),
    }
}

/// Copy the value that a callable type lends once, for a function or closure that takes it owned.
pub(crate) fn materialize_input(
    builder: &mut Builder,
    source: incan_mir_plan_native::Place,
    provided: &PlanType,
    required: &PlanType,
    span: &SourceSpan,
) -> Result<incan_mir_plan_native::Operand, String> {
    let operand = match provided {
        PlanType::ListRef(..) => read_place(cloned_list(builder, source, span)?, true, span),
        PlanType::SetRef(_) | PlanType::DictRef(..) => cloned_collection(builder, source, span)?,
        _ => boundary_plan_operand(builder, read_place(source, false, span), required, span)?,
    };
    if value_type(builder, &operand)? != *required {
        return Err(format!(
            "invalid native callable input materialization for {required:?}"
        ));
    }
    Ok(operand)
}

/// The argument transfer selected by the checked pair of callable input contracts.
pub(crate) enum InputTransfer {
    /// Pass the existing carrier with its checked ownership.
    Direct,
    /// View a retained vector through a shared slice.
    ViewList,
    /// Lend the owned caller input to the original callable.
    Borrow,
    /// Materialize a value from the contextual input's shared reference: an explicitly shared input, or an inferred
    /// collection loan that the function takes owned.
    Materialize,
}

impl InputTransfer {
    /// Resolve the native transfer before declaration or executable emission.
    pub(crate) fn select(
        provided: &PlanType,
        required: &PlanType,
        access: IncanInputAccess,
        source_access: IncanInputAccess,
    ) -> Result<Self, String> {
        if provided == required {
            return Ok(Self::Direct);
        }
        if let PlanType::List(leaf, depth) | PlanType::ListRef(leaf, depth) = provided
            && read_only_list_slot(PlanType::ListRef(leaf.clone(), *depth)) == *required
        {
            return Ok(Self::ViewList);
        }
        if matches!(access, IncanInputAccess::Inferred | IncanInputAccess::Owned)
            && reference_contract(required).is_ok_and(|(referent, writable)| referent == *provided && !writable)
        {
            return Ok(Self::Borrow);
        }
        if access.is_shared()
            && source_access.is_inferred()
            && reference_contract(provided).is_ok_and(|(referent, writable)| referent == *required && !writable)
        {
            return Ok(Self::Materialize);
        }
        if source_access.is_inferred() && Self::copies(provided, required, access) {
            return Ok(Self::Materialize);
        }
        Err(format!(
            "The function cannot accept the callable type's input access: {access:?} {provided:?}, requires {source_access:?} {required:?}"
        ))
    }

    /// Whether the function takes owned the collection that the callable type lends at an inferred input. A direct
    /// call hands such a collection over; a callable value lends it, so its forwarder copies it once.
    fn copies(provided: &PlanType, required: &PlanType, access: IncanInputAccess) -> bool {
        access == IncanInputAccess::Inferred
            && matches!(
                provided,
                PlanType::ListRef(..) | PlanType::SetRef(_) | PlanType::DictRef(..)
            )
            && reference_contract(provided).is_ok_and(|(referent, _)| referent == *required)
    }

    /// Whether any input of a function with the `required` signature copies a collection that the callable type with
    /// the `provided` signature and input `accesses` lends.
    pub(crate) fn copies_any(provided: &[PlanType], required: &[PlanType], accesses: &[IncanInputAccess]) -> bool {
        provided
            .iter()
            .zip(required)
            .zip(accesses)
            .any(|((provided, required), access)| Self::copies(provided, required, *access))
    }
}
