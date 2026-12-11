//! Declare operand effects at checked source calls and model construction.

use incan_mir_plan_native::{Callee, EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::SemanticSourceTargetKind;
use incan_semantics_core::body_ir::{AggregateKind, ArgumentBinding, Rvalue, Statement, StatementKind};
use internal_models_native::namespace_nominal_records::NativeCallFacts;

use crate::call_arguments::declare_call_parameter_type;
use crate::frame_collection_uses::selected_field_type;
use crate::frame_native_operands::{checked_operand, declare_retained_operand};
use crate::function_frames::FrameSelection;
use crate::layout_types::stored_field_type;
use crate::nominal_frames::whole_slot;

/// Record supplied model fields in the checked aggregate's declared field order.
pub(crate) fn checked_constructor_inputs(statement: &Statement) -> Option<NativeCallFacts> {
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
    if !constructor_kind(&identity.kind)
        || target.direct_declaration_id.is_none()
        || arguments.len() != elements.len()
        || target.canonical_field_layout.as_ref()?.len() != elements.len() + defaulted_slots.len()
        || elements.iter().any(|element| element.as_one().is_none())
    {
        return None;
    }
    let operands = if defaulted_slots.is_empty() {
        elements
            .iter()
            .enumerate()
            .filter_map(|(slot, input)| checked_operand(slot, input.as_one()?))
            .collect::<Vec<_>>()
    } else {
        arguments
            .iter()
            .zip(elements)
            .filter_map(|(bound, input)| checked_operand(bound.slot, input.as_one()?))
            .collect::<Vec<_>>()
    };
    if operands.is_empty() && defaulted_slots.is_empty() {
        return None;
    }
    Some(NativeCallFacts {
        target: identity.clone(),
        arguments: Vec::new(),
        receiver: None,
        result: Some(whole_slot(place)?),
        operands,
        defaults: defaulted_slots.clone(),
        start: statement.span.start,
    })
}

/// Whether the selector denotes source constructor fields rather than callable parameters.
pub(crate) fn constructor_kind(kind: &SemanticSourceTargetKind) -> bool {
    matches!(
        kind,
        SemanticSourceTargetKind::Model | SemanticSourceTargetKind::Class | SemanticSourceTargetKind::Newtype
    )
}

/// Resolve a source call only against its exact retained body, preserving the same slot ABI as an ordinary call.
pub(crate) fn declare_source_operands(
    frame: &FrameSelection<'_>,
    call: &NativeCallFacts,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<bool, String> {
    if let Some(receiver) = call.receiver {
        return crate::frame_method_arguments::declare_method_operands(
            frame, call, receiver, intrinsics, span, externals, effects,
        );
    }
    let Some(callee) = frame
        .program
        .body_indices
        .unique(&call.target)
        .and_then(|index| frame.module.bodies.get(index))
    else {
        return Ok(false);
    };
    if !callee.type_parameters.is_empty() {
        crate::frame_generic_arguments::declare_generic_source_operands(
            frame, callee, call, intrinsics, span, externals, effects,
        )?;
    } else if call.arguments.is_empty() {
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
            declare_retained_operand(frame, input, &ty, intrinsics, span, externals, effects)?;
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
        let expected = stored_field_type(
            &frame.program.constructors,
            &frame.program.nominals,
            &frame.program.enums,
            frame.unions,
            declaration,
            input.parameter,
            intrinsics,
        )?;
        let expected = match &expected {
            PlanType::Boxed(inner) if inner.len() == 1 => &inner[0],
            other => other,
        };
        declare_retained_operand(frame, input, expected, intrinsics, span, externals, effects)?;
    }
    Ok(Some(declaration))
}
