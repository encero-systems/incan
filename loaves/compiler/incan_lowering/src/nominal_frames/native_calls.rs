//! Project ordinary call identities, selected native arguments, and their checked operands.

use incan_semantics_core::body_ir::{
    ArgumentBinding, ArgumentElement, Body, CallableTarget, Callee, MethodTarget, Operand, OwnershipFact, Place,
};
use incan_semantics_core::{CanonicalSymbolId, IncanType, SemanticSourceTargetKind, SymbolOrigin};
use internal_models_native::namespace_nominal_records::{NativeCallFacts, is_stored_reconstruction};

use super::whole_slot;

/// Select the checked native dependency independently of its executable operands.
pub(crate) fn native_call(
    body: &Body,
    callee: &Callee,
    args: &[ArgumentElement],
    destination: Option<&Place>,
    start: usize,
) -> Option<NativeCallFacts> {
    if let Callee::ProviderOperation(plan) = callee {
        let target = crate::provider_calls::operation_target(plan, args.len());
        return native_call(
            body,
            &Callee::Function(CallableTarget::Named(target)),
            args,
            destination,
            start,
        );
    }
    if let Some(call) = crate::frame_float_methods::checked_call(body, callee, args, start) {
        return Some(call);
    }
    if let Some(probe) = crate::frozen_key_probes::checked_frozen_probe(body, callee, args, start) {
        return Some(probe);
    }
    if matches!(
        callee,
        Callee::Helper(incan_semantics_core::body_ir::HelperOp::RaiseValueError)
    ) {
        let [message] = args else { return None };
        if destination.is_some() {
            return None;
        }
        let message = message.as_one()?;
        return Some(NativeCallFacts {
            target: incan_semantics_core::body_ir::rust_item_identity(
                &crate::builtin_calls::value_error_path().join("::"),
            )?,
            arguments: Vec::new(),
            receiver: None,
            trait_arguments: None,
            future_site: None,
            result: None,
            operands: crate::frame_native_operands::checked_operand(0, message)
                .into_iter()
                .collect(),
            defaults: Vec::new(),
            native_constructor: false,
            start,
        });
    }
    if let Callee::Function(CallableTarget::Local(call)) = callee {
        return crate::frame_source_operands::checked_callable_input(body, call, args, destination, start);
    }
    if let Callee::Function(CallableTarget::Named(call)) = callee
        && crate::model_values::is_json_deserialize_method(call)
    {
        return crate::frame_model_deserialize::checked_call(call, args, destination, start);
    }
    if let Callee::Function(CallableTarget::Named(call)) = callee
        && let Some(selected) = checked_stored_reconstruction(body, call, args, destination, start)
            .or_else(|| checked_string_conversion(call, args, destination, start))
            .or_else(|| checked_static_receiver(call, args, destination, start))
    {
        return Some(selected);
    }
    let (target, arguments, receiver) = selected_native_call(callee, args)?;
    let operands = checked_bound_operands(body, callee, target, args, receiver)?;
    let trait_arguments = match callee {
        Callee::Method(call) => call.trait_arguments.clone(),
        _ => None,
    };
    let defaults = selected_ordinary_defaults(callee, target);
    if matches!(target.origin, SymbolOrigin::Module(_))
        && !matches!(callee, Callee::Function(CallableTarget::Named(call))
            if positioned_source_arguments(call, args))
        && operands.is_empty()
        && arguments.is_empty()
        && defaults.is_empty()
        && trait_arguments.is_none()
        && !future_call_result(body, destination)
    {
        return None;
    }
    let associated = match callee {
        Callee::Function(CallableTarget::Named(call)) => associated_owner_arguments(call),
        _ => &[],
    };
    Some(NativeCallFacts {
        target: target.clone(),
        arguments: associated.iter().chain(arguments).cloned().collect(),
        receiver,
        trait_arguments,
        future_site: None,
        result: destination.and_then(whole_slot),
        operands,
        defaults,
        native_constructor: false,
        start,
    })
}

/// Select exact declaration-bound operands and prepend the method receiver in its independent ABI slot.
fn checked_bound_operands(
    body: &Body,
    callee: &Callee,
    target: &CanonicalSymbolId,
    args: &[ArgumentElement],
    receiver: Option<usize>,
) -> Option<Vec<internal_models_native::namespace_nominal_records::NativeOperandFacts>> {
    let positioned = matches!(callee, Callee::Method(call) if positioned_receiver_method(call, args));
    let mut operands = match callee {
        Callee::Function(CallableTarget::Named(call)) if matches!(target.origin, SymbolOrigin::RustCrate(_)) => {
            if fixed_written_arguments(call, args) {
                crate::frame_native_operands::checked_positional_native_operands(body, &call.binding, args)
            } else {
                crate::frame_native_operands::checked_native_operands(body, &call.binding, args)
            }
        }
        Callee::Function(CallableTarget::Named(call)) if direct_source_operands(call) => {
            let needs_literal_selection = crate::call_arguments::has_defaulted_slots(&call.binding)
                || !call.type_args.is_empty()
                || !associated_owner_arguments(call).is_empty()
                || call.direct_call_id.is_none();
            if positioned_source_arguments(call, args) || positioned_generic_arguments(call, args) {
                return Some(crate::frame_native_operands::checked_positional_source_operands(
                    body,
                    &call.binding,
                    args,
                    needs_literal_selection,
                ));
            }
            crate::frame_native_operands::checked_native_operands(body, &call.binding, args)
                .into_iter()
                .filter(|input| {
                    needs_literal_selection || crate::frame_native_operands::source_operand_needs_facts(input)
                })
                .collect()
        }
        Callee::Method(call) if crate::derived_methods::comparison_dunder(call).is_some() && args.len() == 2 => {
            // The standard comparison consumes its one positional operand even in an older checked Loaf.
            crate::frame_native_operands::checked_operand(1, args[1].as_one()?)
                .into_iter()
                .collect()
        }
        Callee::Method(call) if positioned => {
            crate::frame_native_operands::checked_positional_source_operands(body, &call.binding, &args[1..], true)
                .into_iter()
                .map(|mut operand| {
                    operand.parameter += 1;
                    operand
                })
                .collect()
        }
        Callee::Method(call) if checked_source_method_operands(call, args) => {
            crate::frame_native_operands::checked_native_operands(body, &call.binding, &args[1..])
                .into_iter()
                .map(|mut operand| {
                    operand.parameter += 1;
                    operand
                })
                .collect()
        }
        _ => Vec::new(),
    };
    if let Callee::Method(_) = callee {
        use internal_models_native::namespace_nominal_records::{
            CheckedOperandAccess, CheckedTextInput, NativeOperandFacts,
        };

        if let Some(slot) = receiver.filter(|_| positioned) {
            operands.insert(
                0,
                NativeOperandFacts {
                    parameter: 0,
                    value: CheckedTextInput::Local { slot, clone: false },
                    fields: Vec::new(),
                    access: CheckedOperandAccess::Direct,
                    indexed_field: Vec::new(),
                    payload_steps: Vec::new(),
                },
            );
        } else if let Some(input) = checked_receiver_operand(args) {
            operands.insert(0, input);
        }
    }
    Some(operands)
}

/// Authenticate the fixed written sequence used by one checked metadata call.
pub(crate) fn fixed_written_arguments(
    call: &incan_semantics_core::body_ir::NamedCallableTarget,
    args: &[ArgumentElement],
) -> bool {
    args.iter().all(|argument| argument.as_one().is_some())
        && (matches!(call.binding, ArgumentBinding::UnresolvedPositional)
            || !crate::call_arguments::has_defaulted_slots(&call.binding)
                && call
                    .binding
                    .slot_arguments()
                    .is_some_and(|slots| slots.len() == args.len()))
}

/// Identify the checked free-function binding with one position per supplied or omitted argument.
pub(crate) fn positioned_source_arguments(
    call: &incan_semantics_core::body_ir::NamedCallableTarget,
    args: &[ArgumentElement],
) -> bool {
    call.type_args.is_empty() && positioned_free_arguments(call, args)
}

/// Identify the direct generic inputs whose concrete arguments already fix callable storage.
pub(crate) fn positioned_generic_arguments(
    call: &incan_semantics_core::body_ir::NamedCallableTarget,
    args: &[ArgumentElement],
) -> bool {
    internal_models_native::namespace_nominal_records::fixed_scalar_arguments(&call.type_args)
        && !crate::call_arguments::has_defaulted_slots(&call.binding)
        && positioned_free_arguments(call, args)
}

/// Require a whole receiver and complete checked written slots before closing an ordinary source invocation.
pub(crate) fn positioned_receiver_method(call: &MethodTarget, args: &[ArgumentElement]) -> bool {
    use incan_semantics_core::body_ir::PlaceElem;

    let Some((receiver, ordinary)) = args.split_first() else {
        return false;
    };
    let Some(Operand::Place(read)) = receiver.as_one() else {
        return false;
    };
    call.canonical.as_ref().is_some_and(|identity| {
        identity.kind == SemanticSourceTargetKind::Method
            && matches!(identity.origin, SymbolOrigin::Module(_) | SymbolOrigin::Package { .. })
    }) && call.type_args.is_empty()
        && call.trait_arguments.is_none()
        && call.loaf_trait.is_none()
        && call.native_trait_delegation.is_none()
        && call.intrinsic_carrier.is_none()
        && call.operation.is_none()
        && !crate::call_arguments::has_defaulted_slots(&call.binding)
        && call
            .binding
            .slot_arguments()
            .is_none_or(|slots| slots.len() == ordinary.len())
        && ordinary.iter().all(|argument| argument.as_one().is_some())
        && matches!(read.fact, OwnershipFact::Borrow | OwnershipFact::MutBorrow)
        && read.place.local_id().is_some()
        && matches!(read.place.projection.as_slice(), [] | [PlaceElem::Deref])
}

/// Require a single checked argument for each supplied slot of an ordinary free function.
pub(crate) fn positioned_free_arguments(
    call: &incan_semantics_core::body_ir::NamedCallableTarget,
    args: &[ArgumentElement],
) -> bool {
    call.canonical.as_ref().is_some_and(|identity| {
        identity.kind == SemanticSourceTargetKind::Function
            && matches!(identity.origin, SymbolOrigin::Module(_) | SymbolOrigin::Package { .. })
    }) && call.builtin.is_none()
        && call.receiver_type.is_none()
        && call.trait_arguments.is_none()
        && call
            .binding
            .slot_arguments()
            .is_some_and(|slots| slots.len() == args.len())
        && args.iter().all(|argument| argument.as_one().is_some())
}

/// Retain source omissions in declaration parameter order, including a method's separate receiver slot.
fn selected_ordinary_defaults(callee: &Callee, target: &CanonicalSymbolId) -> Vec<usize> {
    let (binding, offset) = match callee {
        Callee::Function(CallableTarget::Named(call)) if direct_source_operands(call) => (&call.binding, 0),
        Callee::Method(call)
            if target.kind == SemanticSourceTargetKind::Method
                && matches!(target.origin, SymbolOrigin::Module(_) | SymbolOrigin::Package { .. }) =>
        {
            (&call.binding, 1)
        }
        _ => return Vec::new(),
    };
    match binding {
        ArgumentBinding::Resolved { defaulted_slots, .. }
        | ArgumentBinding::ResolvedDeclarationOrder { defaulted_slots, .. } => {
            defaulted_slots.iter().map(|slot| slot + offset).collect()
        }
        _ => Vec::new(),
    }
}

/// Preserve the associated owner's exact type, typed Source selection, and written codec argument.
fn checked_stored_reconstruction(
    body: &Body,
    call: &incan_semantics_core::body_ir::NamedCallableTarget,
    args: &[ArgumentElement],
    destination: Option<&Place>,
    start: usize,
) -> Option<NativeCallFacts> {
    let identity = call
        .canonical
        .as_ref()
        .filter(|identity| is_stored_reconstruction(identity))?;
    let owner = call.receiver_type.as_ref()?;
    Some(NativeCallFacts {
        target: identity.clone(),
        arguments: std::iter::once(owner).chain(&call.type_args).cloned().collect(),
        receiver: None,
        trait_arguments: call.trait_arguments.clone(),
        future_site: None,
        result: destination.and_then(whole_slot),
        operands: crate::frame_native_operands::checked_native_operands(body, &call.binding, args),
        defaults: Vec::new(),
        native_constructor: false,
        start,
    })
}

/// Retain a string conversion method called on its checked receiver type, which names the conversion's native owner.
fn checked_string_conversion(
    call: &incan_semantics_core::body_ir::NamedCallableTarget,
    args: &[ArgumentElement],
    destination: Option<&Place>,
    start: usize,
) -> Option<NativeCallFacts> {
    let target = call.canonical.as_ref()?;
    if !internal_models_native::namespace_nominal_records::is_string_conversion_method(target)
        || call.direct_call_id.is_some()
        || !call.type_args.is_empty()
    {
        return None;
    }
    let receiver = call.receiver_type.as_ref()?;
    let [input] = args else { return None };
    Some(NativeCallFacts {
        target: target.clone(),
        arguments: vec![receiver.clone()],
        receiver: None,
        trait_arguments: None,
        future_site: None,
        result: destination.and_then(whole_slot),
        operands: input
            .as_one()
            .and_then(|input| crate::frame_native_operands::checked_operand(0, input))
            .into_iter()
            .collect(),
        defaults: Vec::new(),
        native_constructor: false,
        start,
    })
}

/// Retain the type parameter that selects a receiverless trait slot's implementation, with the slot's trait arguments.
///
/// The closed parameter chooses the implementation, so the fact names it in place of the owner; an associated call
/// whose owner is written keeps its ordinary owner arguments.
fn checked_static_receiver(
    call: &incan_semantics_core::body_ir::NamedCallableTarget,
    args: &[ArgumentElement],
    destination: Option<&Place>,
    start: usize,
) -> Option<NativeCallFacts> {
    let identity = call.canonical.as_ref().filter(|identity| {
        identity.kind == SemanticSourceTargetKind::Method
            && matches!(identity.origin, SymbolOrigin::Module(_) | SymbolOrigin::Package { .. })
    })?;
    let receiver @ IncanType::TypeVar(_) = call.receiver_type.as_ref()? else {
        return None;
    };
    if !args.is_empty() || !call.type_args.is_empty() || call.builtin.is_some() {
        return None;
    }
    Some(NativeCallFacts {
        target: identity.clone(),
        arguments: vec![receiver.clone()],
        receiver: None,
        trait_arguments: Some(call.trait_arguments.clone().unwrap_or_default()),
        future_site: None,
        result: destination.and_then(whole_slot),
        operands: Vec::new(),
        defaults: Vec::new(),
        native_constructor: false,
        start,
    })
}

/// Require the checked awaitable carrier at a call's ordinary destination.
fn future_call_result(body: &Body, destination: Option<&Place>) -> bool {
    destination
        .and_then(whole_slot)
        .and_then(|slot| body.locals.get(slot))
        .is_some_and(|local| future_result_type(&local.ty))
}

/// Check whether this result represents deferred native execution, using the language's trait registry.
pub(crate) fn future_result_type(ty: &IncanType) -> bool {
    let awaitable = incan_lang::lang::traits::as_str(incan_lang::lang::traits::TraitId::Awaitable);
    matches!(ty, IncanType::Generic { base, args } if base == awaitable && args.len() == 1)
}

/// Lend a directly selected native declaration and its call-site bindings without copying them during projection.
pub(super) fn selected_native_call<'a>(
    callee: &'a Callee,
    args: &[ArgumentElement],
) -> Option<(&'a CanonicalSymbolId, &'a [IncanType], Option<usize>)> {
    let (target, arguments, receiver) = match callee {
        Callee::Function(CallableTarget::Named(call)) => {
            let target = call.canonical.as_ref()?;
            let metadata = matches!(target.origin, SymbolOrigin::RustCrate(_));
            let compiled = matches!(target.origin, SymbolOrigin::Package { .. })
                && call.type_args.is_empty()
                && (call.receiver_type.is_none() || call.trait_arguments.is_none());
            if !(direct_source_operands(call) || call.direct_call_id.is_none() && (metadata || compiled)) {
                return None;
            }
            (target, call.type_args.as_slice(), None)
        }
        Callee::Method(call) => (
            call.canonical.as_ref()?,
            call.type_args.as_slice(),
            Some(source_method_receiver(call, args)?),
        ),
        _ => return None,
    };
    Some((target, arguments, receiver))
}

/// Bind an ordinary associated owner's lexical arguments before the method's own binders.
fn associated_owner_arguments(call: &incan_semantics_core::body_ir::NamedCallableTarget) -> &[IncanType] {
    if call
        .canonical
        .as_ref()
        .is_some_and(|target| target.kind == SemanticSourceTargetKind::Method)
        && call.trait_arguments.is_none()
        && let Some(IncanType::Generic { args, .. }) = &call.receiver_type
    {
        return args;
    }
    &[]
}

/// Lend an ordinary source call's written slot selections, including calls with omitted inputs.
fn direct_source_operands(call: &incan_semantics_core::body_ir::NamedCallableTarget) -> bool {
    call.canonical.as_ref().is_some_and(|identity| {
        if !matches!(identity.origin, SymbolOrigin::Module(_) | SymbolOrigin::Package { .. }) {
            return false;
        }
        match identity.kind {
            SemanticSourceTargetKind::Function => call.receiver_type.is_none(),
            SemanticSourceTargetKind::Method => call.trait_arguments.is_none(),
            _ => false,
        }
    }) && call.builtin.is_none()
        && call.binding.slot_arguments().is_some()
}

/// Lend the receiver slot of an ordinary source or compiled method, including a reborrow of its stored referent.
fn source_method_receiver(call: &MethodTarget, args: &[ArgumentElement]) -> Option<usize> {
    let identity = call.canonical.as_ref()?;
    if !matches!(identity.origin, SymbolOrigin::Module(_) | SymbolOrigin::Package { .. })
        || !matches!(
            call.operation,
            None | Some(incan_semantics_core::body_ir::ReflectionOperation::Builtin(_))
        )
        || call.intrinsic_carrier.is_some()
    {
        return None;
    }
    let Operand::Place(read) = args.first()?.as_one()? else {
        return None;
    };
    whole_slot(&read.place).or_else(|| {
        if !matches!(
            read.place.projection.as_slice(),
            [incan_semantics_core::body_ir::PlaceElem::Deref]
        ) {
            checked_receiver_operand(args)?;
        }
        read.place.local_id().map(|local| local.index())
    })
}

/// Retain canonical fields or narrowed payloads of a checked scalar method receiver.
fn checked_receiver_operand(
    args: &[ArgumentElement],
) -> Option<internal_models_native::namespace_nominal_records::NativeOperandFacts> {
    use internal_models_native::namespace_nominal_records::CheckedOperandAccess;
    let operand = args.first()?.as_one()?;
    if let Some(indexed) = crate::frame_indexed_fields::checked_indexed_method_receiver(operand) {
        return Some(indexed);
    }
    let input = crate::frame_native_operands::checked_operand(0, operand)?;
    match input.access {
        CheckedOperandAccess::Direct if !input.fields.is_empty() => Some(input),
        CheckedOperandAccess::Payload | CheckedOperandAccess::Index { .. } => Some(input),
        _ => None,
    }
}

/// Retain written ordinary arguments only when the exact checked method and its slot binding are available.
fn checked_source_method_operands(call: &MethodTarget, args: &[ArgumentElement]) -> bool {
    call.canonical.as_ref().is_some_and(|identity| {
        identity.kind == SemanticSourceTargetKind::Method && identity.declaration_name == call.name
    }) && call
        .binding
        .slot_arguments()
        .is_some_and(|slots| args.len() == slots.len() + 1)
}
