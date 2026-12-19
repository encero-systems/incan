//! Declare operand effects at checked source calls and model construction.

use std::borrow::Cow;

use incan_mir_plan_native::{Callee, EnumDeclaration, ExternalFunction, PlanType, SourceSpan, tuple_element_type};
use incan_semantics_core::body_ir::{
    AggregateKind, ArgumentBinding, ArgumentElement, Body, LocalCallableTarget, LocalDecl, LocalOrigin, Place, Rvalue,
    Statement, StatementKind,
};
use incan_semantics_core::{CanonicalSymbolId, IncanType, SemanticSourceTargetKind};
use internal_models_native::namespace_nominal_records::{
    CheckedOperandAccess, CheckedTextInput, CollectionCallFacts, CollectionCallKind, FrameDemandFacts, NativeCallFacts,
    NativeOperandFacts,
};
use internal_models_native::namespace_operation_sites::OperationAddress;

use crate::call_arguments::declare_call_parameter_type;
use crate::callable_item_declarations::StoredItemUses;
use crate::frame_collection_uses::selected_field_type;
use crate::frame_method_arguments::CheckedCallableRequest;
use crate::frame_native_operands::{
    checked_callable_operand, checked_operand, declare_parameter_operand, declare_retained_operand,
};
use crate::function_frames::FrameSelection;
use crate::layout_types::{native_source_type, stored_field_type};
use crate::nominal_frames::whole_slot;

/// Record supplied model fields in the checked aggregate's declared field order.
pub(crate) fn checked_constructor_inputs(body: &Body, statement: &Statement) -> Option<NativeCallFacts> {
    let StatementKind::Assign {
        place,
        rvalue: Rvalue::Aggregate(AggregateKind::Constructor(target), elements),
    } = &statement.kind
    else {
        return None;
    };
    let ArgumentBinding::Resolved {
        arguments,
        defaulted_slots,
    } = &target.binding
    else {
        return None;
    };
    let identity = target.canonical.as_ref()?;
    let native_constructor = matches!(identity.origin, incan_semantics_core::SymbolOrigin::RustCrate(_))
        && incan_semantics_core::body_ir::native_nominal_item(identity).is_some();
    if (!constructor_kind(&identity.kind) && !native_constructor)
        || target.direct_declaration_id.is_none()
        || arguments.len() != elements.len()
        || native_constructor && !defaulted_slots.is_empty()
        || target.canonical_field_layout.as_ref()?.len() != elements.len() + defaulted_slots.len()
        || elements.iter().any(|element| element.as_one().is_none())
    {
        return None;
    }
    let operands = if defaulted_slots.is_empty() {
        elements
            .iter()
            .enumerate()
            .filter_map(|(slot, input)| checked_callable_operand(body, slot, input.as_one()?))
            .collect::<Vec<_>>()
    } else {
        arguments
            .iter()
            .zip(elements)
            .filter_map(|(bound, input)| checked_callable_operand(body, bound.slot, input.as_one()?))
            .collect::<Vec<_>>()
    };
    if operands.is_empty() && defaulted_slots.is_empty() {
        return None;
    }
    Some(NativeCallFacts {
        target: identity.clone(),
        arguments: Vec::new(),
        receiver: None,
        trait_arguments: None,
        future_site: None,
        result: Some(whole_slot(place)?),
        operands,
        defaults: defaulted_slots.clone(),
        native_constructor,
        start: statement.span.start,
    })
}

/// Record a source enum constructor's written payload operands in its checked native order.
pub(crate) fn checked_variant_inputs(statement: &Statement) -> Option<NativeCallFacts> {
    let StatementKind::Assign {
        place,
        rvalue: Rvalue::Aggregate(AggregateKind::EnumVariant(variant), elements),
    } = &statement.kind
    else {
        return None;
    };
    if variant.enum_canonical.is_none() || crate::enums::validate_binding(&variant.binding, elements.len()).is_err() {
        return None;
    }
    let operands = elements
        .iter()
        .enumerate()
        .filter_map(|(slot, element)| checked_operand(slot, element.as_one()?))
        .collect::<Vec<_>>();
    if operands.is_empty() {
        return None;
    }
    Some(NativeCallFacts {
        target: variant.variant_canonical.clone(),
        arguments: Vec::new(),
        receiver: None,
        trait_arguments: None,
        future_site: None,
        result: Some(whole_slot(place)?),
        operands,
        defaults: Vec::new(),
        native_constructor: false,
        start: statement.span.start,
    })
}

/// Declare each effect that constructs a checked variant's typed payload.
pub(crate) fn declare_variant_operands(
    frame: &FrameSelection<'_>,
    call: &NativeCallFacts,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<(), String> {
    let slot = call.result.ok_or("checked variant lost its result slot")?;
    let expected = selected_field_type(frame, slot, &[], intrinsics)?;
    let enums = &frame.module.enum_declarations;
    let (owner, variant) = crate::enums::selected_variant(enums, &call.target, &expected)?;
    let fields = &enums[owner].variants[variant].fields;
    for input in &call.operands {
        let field = fields
            .get(input.parameter)
            .ok_or("checked variant lost its selected payload slot")?;
        let expected = native_source_type(
            &frame.program.constructors,
            &frame.module.nominal_declarations,
            enums,
            frame.unions,
            field,
            intrinsics,
            frame.file,
        )?;
        declare_retained_operand(frame, input, &expected, intrinsics, span, externals, effects)?;
    }
    Ok(())
}

/// Retain the checked storage of tuple elements that require carrier preparation.
pub(crate) fn visit_tuple_inputs(body: &Body, statement: &Statement, mut retain: impl FnMut(CollectionCallFacts)) {
    let StatementKind::Assign {
        place,
        rvalue: Rvalue::Aggregate(AggregateKind::Tuple, elements),
    } = &statement.kind
    else {
        return;
    };
    let Some(local) = whole_slot(place) else { return };
    let Some(incan_semantics_core::IncanType::Tuple(fields)) = body.locals.get(local).map(|local| &local.ty) else {
        return;
    };
    for (slot, (element, ty)) in elements.iter().zip(fields).enumerate() {
        if !matches!(
            ty,
            incan_semantics_core::IncanType::Primitive(
                incan_semantics_core::IncanPrimitiveType::Unit
                    | incan_semantics_core::IncanPrimitiveType::Bool
                    | incan_semantics_core::IncanPrimitiveType::Int
                    | incan_semantics_core::IncanPrimitiveType::Float
                    | incan_semantics_core::IncanPrimitiveType::Numeric(_)
            )
        ) && let Some(input) = element
            .as_one()
            .and_then(|input| checked_callable_operand(body, slot, input))
        {
            retain(CollectionCallFacts {
                local,
                kind: CollectionCallKind::TupleOperand(input),
                start: statement.span.start,
                text_literal: None,
            });
        }
    }
}

/// Prepare a tuple element using the same concrete carrier selected by aggregate lowering.
pub(crate) fn declare_tuple_operand(
    frame: &FrameSelection<'_>,
    destination: usize,
    input: &NativeOperandFacts,
    intrinsics: &[EnumDeclaration],
    (owner, span): (&str, &SourceSpan),
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
    (callable_storage, helpers): (
        &mut StoredItemUses,
        &mut Vec<crate::closure_evaluator::LiftedDeclaration>,
    ),
) -> Result<(), String> {
    let PlanType::Tuple(fields) = selected_field_type(frame, destination, &[], intrinsics)? else {
        return Ok(());
    };
    let field = fields
        .get(input.parameter)
        .ok_or("checked tuple lost its selected operand slot")?;
    let expected = tuple_element_type(field);
    callable_storage.retain(input, &expected, span);
    if matches!(
        expected,
        PlanType::Closure(_) | PlanType::ExclusiveClosure(_) | PlanType::Enum(..)
    ) {
        use crate::helper_sites::HelperSite;
        let site = format!(
            "{}{}",
            HelperSite::Store(destination).suffix(),
            HelperSite::Input(input.parameter).suffix()
        );
        crate::frame_native_operands::declare_pointer_operand(
            frame,
            input,
            &expected,
            intrinsics,
            (owner, &site, span),
            (callable_storage, helpers),
        )?;
    }
    if crate::tuples::carrier_element(field) || expected == PlanType::String {
        declare_retained_operand(frame, input, &expected, intrinsics, span, externals, effects)?;
    }
    Ok(())
}

/// Record a checked return whose typed boundary materializes an owned result.
pub(crate) fn checked_projected_return(
    body: &Body,
    statement: &Statement,
    named_source: Option<usize>,
) -> Option<CollectionCallFacts> {
    let StatementKind::Return { value: Some(operand) } = &statement.kind else {
        return None;
    };
    if body.returned_view.is_some() {
        return None;
    }
    if let Some(slot) = named_source {
        let mut input = checked_callable_operand(body, 0, operand)?;
        let CheckedTextInput::Local { slot: source, .. } = &mut input.value else {
            return None;
        };
        *source = slot;
        return Some(CollectionCallFacts {
            local: slot,
            kind: CollectionCallKind::ProjectedReturn(input),
            start: statement.span.start,
            text_literal: None,
        });
    }
    let returns_callable = body
        .callable_representation
        .as_ref()
        .is_some_and(|facts| facts.closure_holding_return)
        || crate::nominal_frames::closure_frames::contains_callable_carrier(&body.return_type);
    let input = if returns_callable {
        checked_callable_operand(body, 0, operand)?
    } else {
        checked_operand(0, operand)?
    };
    let local = match input.value {
        CheckedTextInput::Local { slot, .. }
            if returns_callable
                || !input.fields.is_empty()
                || !input.payload_steps.is_empty()
                || returns_owned_collection(body) =>
        {
            slot
        }
        _ if matches!(
            input.access,
            internal_models_native::namespace_nominal_records::CheckedOperandAccess::BytesLiteral { .. }
        ) =>
        {
            0
        }
        _ => return None,
    };
    Some(CollectionCallFacts {
        local,
        kind: CollectionCallKind::ProjectedReturn(input),
        start: statement.span.start,
        text_literal: None,
    })
}

/// Keep an owned collection return's input so a borrowed parameter or local alias can supply a native copy.
fn returns_owned_collection(body: &Body) -> bool {
    use incan_lang::lang::types::collections::CollectionTypeId;

    body.return_type == IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Bytes)
        || [CollectionTypeId::List, CollectionTypeId::Dict, CollectionTypeId::Set]
            .into_iter()
            .any(|collection| body.return_type.collection_arguments(collection).is_some())
}

/// Close the retained return operand against the frame's owned ABI before its executable is opened.
pub(crate) fn declare_projected_return(
    frame: &FrameSelection<'_>,
    input: &NativeOperandFacts,
    intrinsics: &[EnumDeclaration],
    (owner, local, span): (&str, usize, &SourceSpan),
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
    (callable_storage, helpers): (
        &mut StoredItemUses,
        &mut Vec<crate::closure_evaluator::LiftedDeclaration>,
    ),
) -> Result<(), String> {
    let ty = crate::type_parameters::substitute(
        &frame.body.return_type,
        &frame.body.type_parameters,
        frame.type_arguments,
    )?;
    let result = native_source_type(
        &frame.program.constructors,
        &frame.module.nominal_declarations,
        &frame.module.enum_declarations,
        frame.unions,
        &ty,
        intrinsics,
        frame.file,
    )?;
    if matches!(
        result,
        PlanType::FunctionPointer(_) | PlanType::Closure(_) | PlanType::ExclusiveClosure(_)
    ) && input.payload_steps.is_empty()
    {
        let result = crate::closures::return_representation(frame.body, result)?;
        callable_storage.retain(input, &result, span);
        if input.fields.is_empty() {
            crate::frame_native_operands::declare_pointer_operand(
                frame,
                input,
                &result,
                intrinsics,
                (
                    owner,
                    &crate::helper_sites::HelperSite::ReturnValue(local).suffix(),
                    span,
                ),
                (callable_storage, helpers),
            )?;
        }
    } else if matches!(result, PlanType::Model(..) | PlanType::Enum(..) | PlanType::String)
        || crate::call_arguments::owned_collection(&result)
    {
        if input.fields.is_empty() {
            crate::frame_native_operands::declare_pointer_operand(
                frame,
                input,
                &result,
                intrinsics,
                (
                    owner,
                    &crate::helper_sites::HelperSite::ReturnValue(local).suffix(),
                    span,
                ),
                (callable_storage, helpers),
            )?;
        }
        declare_retained_operand(frame, input, &result, intrinsics, span, externals, effects)?;
    }
    Ok(())
}

/// Record a call on an exact checked function-valued binding and its written operand slots.
pub(crate) fn checked_callable_input(
    body: &Body,
    call: &LocalCallableTarget,
    elements: &[ArgumentElement],
    destination: Option<&Place>,
    start: usize,
) -> Option<NativeCallFacts> {
    let receiver = whole_slot(&call.operand.place)?;
    let local = body.locals.get(receiver)?;
    if !matches!(local.ty.callable_view_signature(), IncanType::Function { .. })
        || crate::call_arguments::has_defaulted_slots(&call.binding)
    {
        return None;
    }
    let identity = callable_input_identity(body, local)?;
    if !matches!(
        identity.kind,
        SemanticSourceTargetKind::Local | SemanticSourceTargetKind::Parameter
    ) {
        return None;
    }
    let operands = if has_declared_callable_slot(body, receiver) {
        checked_dynamic_arguments(body, &call.binding, elements)?
    } else {
        let operands = crate::frame_native_operands::checked_native_operands(body, &call.binding, elements);
        if operands.is_empty() {
            return None;
        }
        operands
    };
    Some(NativeCallFacts {
        target: identity.into_owned(),
        arguments: Vec::new(),
        receiver: Some(receiver),
        trait_arguments: None,
        future_site: None,
        result: destination.and_then(whole_slot),
        operands,
        defaults: Vec::new(),
        native_constructor: false,
        start,
    })
}

/// Keep every written argument's bound slot. A direct scalar needs no additional checked payload.
fn checked_dynamic_arguments(
    body: &Body,
    binding: &incan_semantics_core::body_ir::ArgumentBinding,
    elements: &[ArgumentElement],
) -> Option<Vec<NativeOperandFacts>> {
    let arguments = binding.slot_arguments()?;
    if elements.len() != arguments.len() || elements.iter().any(|element| element.as_one().is_none()) {
        return None;
    }
    Some(crate::frame_native_operands::checked_positional_native_operands(
        body, binding, elements,
    ))
}

/// Identify a checked callable by its authored binding, or by its enclosing declaration and verified receiver slot.
/// Published bodies deliberately omit authored local identities. Their admitted locals and slot types remain exact.
fn callable_input_identity<'a>(body: &'a Body, local: &'a LocalDecl) -> Option<Cow<'a, CanonicalSymbolId>> {
    if let Some(identity) = local.identity.as_deref() {
        return Some(Cow::Borrowed(identity));
    }
    let IncanType::Function { params, .. } = local.ty.callable_view_signature() else {
        return None;
    };
    let owner = body.canonical.as_ref()?;
    let published_binding = matches!(owner.origin, incan_semantics_core::SymbolOrigin::Package { .. })
        && matches!(
            local.origin,
            LocalOrigin::Parameter | LocalOrigin::UserBinding | LocalOrigin::Captured
        )
        && has_declared_callable_slot(body, local.id.index());
    let generated_binding = local.origin == LocalOrigin::Temporary
        && (crate::closures::checked_callable_object(&local.ty)
            || params
                .iter()
                .any(|input| matches!(input.ty.callable_view_signature(), IncanType::Function { .. })));
    if !published_binding && !generated_binding {
        return None;
    }
    Some(Cow::Owned(owner.generated_member(
        owner.declaration_name.clone(),
        SemanticSourceTargetKind::Local,
    )))
}

/// Select the stable value binding that can close before the checked body opens.
pub(crate) fn is_declared_value_call(body: &Body, call: &NativeCallFacts) -> bool {
    call.uses_callable_parameter() && call.receiver.is_some_and(|slot| has_declared_callable_slot(body, slot))
}

/// Preserve callable parameters whose ABI will be closed by the selected frame, including an imported template.
fn has_declared_callable_slot(body: &Body, slot: usize) -> bool {
    crate::closures::declared_pointer_slot(body, slot)
        || body.params.iter().any(|parameter| {
            parameter.local.index() == slot
                && matches!(parameter.ty.callable_view_signature(), IncanType::Function { .. })
        })
        || body
            .locals
            .get(slot)
            .is_some_and(|local| crate::closures::checked_callable_object(&local.ty))
}

/// Settle materialization for the written arguments under the held function's checked input signature.
pub(crate) fn declare_callable_input(
    frame: &FrameSelection<'_>,
    call: &NativeCallFacts,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
    stored_items: &mut crate::callable_item_declarations::StoredItemUses,
) -> Result<Option<(incan_mir_plan_native::operation_recipe::DynamicReceiver, Vec<PlanType>)>, String> {
    use incan_mir_plan_native::operation_recipe::DynamicReceiver;
    let slot = call.receiver.ok_or("checked callable input lost its binding")?;
    let local = frame
        .body
        .locals
        .get(slot)
        .ok_or("checked callable input lost its local")?;
    if callable_input_identity(frame.body, local).as_deref() != Some(&call.target) {
        return Err("invalid checked callable input identity".into());
    }
    stored_items.retain_called_item(slot, call.result);
    let carrier = selected_field_type(frame, slot, &[], intrinsics)?;
    let value = crate::scalar_reads::implicit_scalar_referent(&carrier)?.unwrap_or(&carrier);
    let signature = crate::closures::callable_signature(value)?;
    let (_, inputs) = signature
        .split_last()
        .ok_or("invalid checked callable input signature")?;
    for operand in &call.operands {
        if let Some(expected) = inputs.get(operand.parameter) {
            stored_items.retain(operand, expected, span);
        }
    }
    crate::frame_native_operands::declare_native_operands(
        frame,
        &call.operands,
        inputs,
        intrinsics,
        span,
        externals,
        effects,
    )?;
    if !is_declared_value_call(frame.body, call) {
        return Ok(None);
    }
    let receiver = match value {
        PlanType::FunctionPointer(_) => DynamicReceiver::Value,
        PlanType::Closure(_) => DynamicReceiver::OwnedClosure,
        PlanType::BorrowingClosure(_) => DynamicReceiver::BorrowingClosure,
        PlanType::ExclusiveClosure(_) => DynamicReceiver::ExclusiveClosure,
        _ => return Ok(None),
    };
    Ok(Some((receiver, signature)))
}

/// Whether the selector denotes source constructor fields rather than callable parameters.
pub(crate) fn constructor_kind(kind: &SemanticSourceTargetKind) -> bool {
    matches!(
        kind,
        SemanticSourceTargetKind::Model | SemanticSourceTargetKind::Class | SemanticSourceTargetKind::Newtype
    )
}

/// Prepare the checked arguments and retain the selected generic function or receiverless method instance.
#[allow(clippy::too_many_arguments)] // The selected call names the existing linkage, ownership, and instance inventories.
pub(crate) fn declare_source_operands(
    frame: &FrameSelection<'_>,
    call: &NativeCallFacts,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
    callable_storage: &mut crate::callable_item_declarations::StoredItemUses,
    instances: &mut Vec<CheckedCallableRequest>,
    (facts, forwarded, default_bindings): (
        Option<&FrameDemandFacts>,
        &[crate::generic_callable_defaults::GenericCallableDefault],
        Option<Vec<IncanType>>,
    ),
    operation: Option<(&mut crate::operation_recipes::OperationClosure, OperationAddress)>,
) -> Result<bool, String> {
    let Some(position) = frame.program.body_indices.unique(&call.target) else {
        return Ok(false);
    };
    let Some(callee) = frame.module.bodies.get(position) else {
        return Ok(false);
    };
    let associated = call.target.kind == SemanticSourceTargetKind::Method;
    if associated && (call.trait_arguments.is_some() || callee.declaring_receiver_type().is_some()) {
        return Ok(false);
    }
    if !callee.type_parameters.is_empty() {
        let bound =
            default_bindings.map_or_else(|| crate::frame_call_types::close_arguments(frame, &call.arguments), Ok)?;
        crate::frame_generic_arguments::declare_bound_operands(
            frame,
            callee,
            call.ordinary_operands(),
            &bound,
            intrinsics,
            span,
            externals,
            effects,
            |input, expected, access| {
                callable_storage.retain_bound_parameter(call.start, input, expected, access, span)
            },
        )?;
        if (call.target.kind == SemanticSourceTargetKind::Function || associated)
            && callee.type_parameters.len() == bound.len()
            && crate::nominal_frames::closed_arguments(&bound)
        {
            let owned_callable_slots = crate::generic_callables::declared_owned_callable_slots(
                frame,
                callee,
                &bound,
                call.ordinary_operands(),
                intrinsics,
                None,
            )?;
            let callable_defaults =
                crate::generic_callable_defaults::declared_defaults(frame, call, callee, facts, forwarded)?;
            instances.push(CheckedCallableRequest {
                position,
                arguments: bound,
                owned_callable_slots,
                callable_defaults,
            });
        }
    } else if call.arguments.is_empty() {
        let positioned = if let Some(operation) = operation
            && call.uses_positioned_source_abi()
            && !callee.is_async
            && !frame.program.constructors.open_callees.contains_key(&call.target)
            && !frame.program.recorded.is_generator(callee)?
            && call.operands.len() + call.defaults.len() == callee.params.len()
        {
            Some(operation)
        } else {
            None
        };
        let mut parameters = if positioned.is_some() {
            Vec::with_capacity(call.operands.len())
        } else {
            Vec::new()
        };
        for input in &call.operands {
            let parameter = callee
                .params
                .get(input.parameter)
                .ok_or("checked source operand lost its declared slot")?;
            let ty = declare_call_parameter_type(
                frame.program,
                callee.into(),
                parameter,
                frame.unions,
                intrinsics,
                frame.file,
            )?;
            callable_storage.retain_parameter(input, &ty, parameter.input_access, span);
            if matches!(ty, PlanType::Enum(..) | PlanType::EnumRef(..)) {
                callable_storage.retain_observed_item(input);
            }
            declare_parameter_operand(
                frame,
                input,
                (&ty, parameter.input_access),
                intrinsics,
                span,
                externals,
                effects,
            )?;
            if positioned.is_some() {
                parameters.push((ty, parameter.input_access));
            }
        }
        if let Some((operations, address)) = positioned {
            let omitted = call
                .defaults
                .iter()
                .map(|&slot| {
                    let parameter = callee
                        .params
                        .get(slot)
                        .ok_or("checked source default lost its declared slot")?;
                    let ty = declare_call_parameter_type(
                        frame.program,
                        callee.into(),
                        parameter,
                        frame.unions,
                        intrinsics,
                        frame.file,
                    )?;
                    Ok::<_, String>((ty, parameter.input_access))
                })
                .collect::<Result<Vec<_>, _>>()?;
            let result = native_source_type(
                &frame.program.constructors,
                &frame.program.nominals,
                &frame.program.enums,
                frame.unions,
                &callee.return_type,
                intrinsics,
                frame.file,
            )?;
            let result = crate::closures::return_representation(callee, result)?;
            operations.source_call(
                address,
                call,
                crate::classes::function_name(frame.module, callee),
                (parameters, omitted),
                result,
                span,
            )?;
        }
    }
    Ok(true)
}

/// Declare written constructor operands and lend their exact model declaration for omitted fields.
pub(crate) fn declare_constructor_operands<'a>(
    frame: &FrameSelection<'a>,
    call: &NativeCallFacts,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
    callable_storage: &mut crate::callable_item_declarations::StoredItemUses,
) -> Result<Option<&'a incan_semantics_core::body_ir::NominalDeclaration>, String> {
    let Some(result) = call.result else {
        return Err("checked constructor lost its result slot".into());
    };
    let PlanType::Model(owner, _) = selected_field_type(frame, result, &[], intrinsics)? else {
        return Ok(None);
    };
    let declaration = frame
        .program
        .nominals
        .get(crate::plan_indices::table_position(owner))
        .ok_or("checked constructor result lost its retained owner")?;
    if declaration.canonical != call.target {
        return Ok(None);
    }
    for input in &call.operands {
        if input.parameter >= declaration.field_types.len() {
            return Err("checked constructor operand references a field outside its retained owner".into());
        }
        let expected = stored_field_type(
            &frame.program.constructors,
            &frame.program.nominals,
            &frame.program.enums,
            frame.unions,
            declaration,
            input.parameter,
            intrinsics,
        )?;
        let expected = if let Some(inner) = crate::model_construction::boxed_field_referent(&expected) {
            externals.push(crate::model_construction::box_value_declaration(inner.clone(), span));
            inner
        } else {
            &expected
        };
        if matches!(
            expected,
            PlanType::Enum(..) | PlanType::Closure(_) | PlanType::ExclusiveClosure(_)
        ) && input.access == CheckedOperandAccess::Direct
            && input.fields.is_empty()
            && let CheckedTextInput::Local { slot, .. } = input.value
            && frame.body.locals.get(slot).is_some_and(|local| {
                matches!(local.ty.callable_view_signature(), IncanType::Function { .. })
                    || crate::nominal_frames::closure_frames::contains_callable_carrier(&local.ty)
            })
        {
            callable_storage.retain_callable_carrier(call.start, input.parameter, expected);
        }
        callable_storage.retain(input, expected, span);
        declare_retained_operand(frame, input, expected, intrinsics, span, externals, effects)?;
    }
    Ok(Some(declaration))
}
