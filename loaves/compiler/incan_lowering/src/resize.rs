//! Checked builtin numeric resize calls reuse legacy casts and core policy functions.

use incan_lang::lang::types::numerics::NumericResizeMethodId;
use incan_mir_plan_native::{
    CalleeKind, Carrier, EnumDeclaration, ExternalFunction, Operand, Place, PlanType, RvalueKind, SourceSpan,
    assign as plan_assign,
};

use crate::frame::{Builder, place_type, terminate_call};
use crate::numerics::numeric_carrier;
use crate::options::carrier_layout;

/// Select resize policies emitted as inline casts after the receiver is materialized.
pub(crate) fn uses_numeric_cast(policy: NumericResizeMethodId) -> bool {
    matches!(
        policy,
        NumericResizeMethodId::Lossless | NumericResizeMethodId::Wrapping
    )
}

/// Use the checked output carrier, including the retained Some payload for checked resizing.
pub fn emit_resize(
    builder: &mut Builder,
    policy: NumericResizeMethodId,
    source: PlanType,
    operand: Operand,
    output: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let result = place_type(&builder.locals, &output);
    let carrier = if policy == NumericResizeMethodId::Try {
        Some(carrier_layout(builder, &result)?.1)
    } else {
        None
    };
    let target = resize_destination(policy, &result, carrier.as_ref())?;
    if uses_numeric_cast(policy) {
        builder.emit(plan_assign(
            output,
            RvalueKind::NumericCast(operand, source, target),
            span,
        ));
        return Ok(());
    }
    let declaration = resize_declaration(policy, source, target, result, span)?;
    let callee = CalleeKind::Instantiated(declaration.path.clone(), declaration.type_arguments.clone());
    builder.externals.push(declaration);
    terminate_call(builder, callee, vec![operand], output, span);
    Ok(())
}

/// Check the native destination, including the sole present payload for a checked resize.
pub(crate) fn resize_destination(
    policy: NumericResizeMethodId,
    result: &PlanType,
    carrier: Option<&EnumDeclaration>,
) -> Result<PlanType, String> {
    let target = if policy == NumericResizeMethodId::Try {
        let carrier = carrier
            .filter(|carrier| carrier.carrier == Carrier::Option && carrier.variants.len() == 2)
            .ok_or("invalid Body IR checked resize carrier")?;
        let [payload] = carrier.variants[1].fields.as_slice() else {
            return Err("invalid Body IR checked resize payload".into());
        };
        payload
    } else {
        result
    };
    if !numeric_carrier(target) {
        return Err("unsupported Body IR resize destination outside numeric carriers".into());
    }
    Ok(target.clone())
}

/// Declare the exact native helper for a resize with a checking or clamping policy.
pub(crate) fn resize_declaration(
    policy: NumericResizeMethodId,
    source: PlanType,
    target: PlanType,
    result: PlanType,
    span: &SourceSpan,
) -> Result<ExternalFunction, String> {
    let policy_name = match policy {
        NumericResizeMethodId::Try | NumericResizeMethodId::Saturating => {
            incan_lang::lang::types::numerics::resize_method_as_str(policy)
        }
        _ => return Err("unsupported Body IR numeric resize policy".into()),
    };
    Ok(ExternalFunction {
        path: format!("incan_std_primitives::num::{policy_name}"),
        type_arguments: vec![source.clone(), target],
        parameters: vec![source],
        return_type: result,
        span: span.clone(),
    })
}
