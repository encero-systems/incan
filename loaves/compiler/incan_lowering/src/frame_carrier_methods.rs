//! Declare the native payload copies performed by checked Option and Result reads.

use incan_lang::lang::surface::option_methods::OptionMethodId;
use incan_lang::lang::surface::result_methods::ResultMethodId;
use incan_mir_plan_native::{
    Callee as NativeCallee, Carrier, EnumDeclaration, ExternalFunction, PlanType, SourceSpan, tuple_element_type,
};
use incan_semantics_core::body_ir::{Callee, Operand, Statement, StatementKind};
use internal_models_native::namespace_nominal_records::{CarrierReadFacts, CollectionCallFacts, CollectionCallKind};

use crate::frame_collection_uses::{
    checked_collection_fields, checked_text_input, declare_text_input, selected_field_type,
};
use crate::frame_native_operands::{checked_operand, declare_retained_operand};
use crate::frame_runtime::FrameRuntimeCall;
use crate::function_frames::FrameSelection;
use crate::options::{carrier_payload_clone_declaration, retained_carrier_layout};

/// Retain the checked carrier and whether this use has a fallback or a failure path.
pub(crate) fn checked_carrier_read(statement: &Statement) -> Option<CollectionCallFacts> {
    let StatementKind::Call {
        callee: Callee::Method(target),
        args,
        ..
    } = &statement.kind
    else {
        return None;
    };
    let (option, default) = match (target.builtin_option(), target.builtin_result()) {
        (Some(OptionMethodId::Unwrap), None) => (true, false),
        (Some(OptionMethodId::UnwrapOr), None) => (true, true),
        (None, Some(ResultMethodId::Unwrap)) => (false, false),
        (None, Some(ResultMethodId::UnwrapOr)) => (false, true),
        _ => return None,
    };
    let carrier = if option { Carrier::Option } else { Carrier::Result };
    if target.intrinsic_carrier != crate::layout_types::carrier_name(&carrier) || args.len() != 1 + usize::from(default)
    {
        return None;
    }
    let Operand::Place(read) = args.first()?.as_one()? else {
        return None;
    };
    let fallback = if default { Some(args.get(1)?.as_one()?) } else { None };
    Some(CollectionCallFacts {
        local: read.place.local_id()?.index(),
        kind: CollectionCallKind::CarrierRead(CarrierReadFacts {
            fields: checked_collection_fields(&read.place)?,
            option,
            fallback: fallback.map(checked_text_input),
            fallback_operand: fallback.and_then(|operand| checked_operand(0, operand)),
        }),
        start: statement.span.start,
        text_literal: None,
    })
}

/// Declare the exact present payload clone, and the failure or eager fallback that precedes it. The selected failure
/// call is returned so its checked operation can close the same declaration.
pub(crate) fn declare_carrier_read(
    frame: &FrameSelection<'_>,
    local: usize,
    read: &CarrierReadFacts,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<NativeCallee>,
) -> Result<Option<ExternalFunction>, String> {
    let storage = selected_field_type(frame, local, &read.fields, intrinsics)?;
    let storage = match storage {
        PlanType::EnumRef(owner, name) => PlanType::Enum(owner, name),
        other => other,
    };
    let Some((_, carrier)) = retained_carrier_layout(frame.program.enums.len(), intrinsics, &storage) else {
        return Ok(None);
    };
    let kind = if read.option { Carrier::Option } else { Carrier::Result };
    if carrier.carrier != kind {
        return Err("checked payload does not belong to its carrier operation".into());
    }
    let present = usize::from(read.option);
    let payload = carrier
        .variants
        .get(present)
        .and_then(|variant| variant.fields.first())
        .ok_or("checked carrier has no present payload")?;
    let mut failure = None;
    if let Some(operand) = &read.fallback_operand {
        declare_retained_operand(frame, operand, payload, intrinsics, span, externals, effects)?;
    } else if let Some(input) = read.fallback {
        externals.extend(declare_text_input(frame, input, payload, intrinsics, span)?);
    } else if read.option {
        failure = Some(unwrap_failure_declaration("unwrap_none", Vec::new(), span));
    } else {
        let error = carrier
            .variants
            .get(1)
            .and_then(|variant| variant.fields.first())
            .ok_or("checked result has no error payload")?;
        declare_payload_copy(error, span, externals)?;
        failure = Some(unwrap_failure_declaration("unwrap_err", vec![error.clone()], span));
    }
    externals.extend(failure.clone());
    declare_payload_copy(payload, span, externals)?;
    Ok(failure)
}

/// Declare Rust's payload Clone or the ordered native operations for tuple fields.
pub(crate) fn declare_payload_copy(
    ty: &PlanType,
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<(), String> {
    if let PlanType::Tuple(fields) = ty {
        for field in fields {
            let field = tuple_element_type(field);
            if field == PlanType::String {
                externals.push(FrameRuntimeCall::CloneText.declare(span));
            } else {
                declare_payload_copy(&field, span, externals)?;
            }
        }
    } else {
        externals.extend(carrier_payload_clone_declaration(ty, span)?);
    }
    Ok(())
}

/// Declare the native unwrap failure with the same argument types as the checked error path.
pub(crate) fn unwrap_failure_declaration(
    name: &str,
    type_arguments: Vec<PlanType>,
    span: &SourceSpan,
) -> ExternalFunction {
    ExternalFunction {
        path: format!("incan_native_runtime::{name}"),
        parameters: type_arguments.clone(),
        type_arguments,
        return_type: PlanType::Unit,
        span: span.clone(),
    }
}
