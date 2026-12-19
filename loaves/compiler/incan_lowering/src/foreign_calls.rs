//! Preserve verified foreign declarations and checked arguments through the native call boundary.

use incan_mir_plan_native::{CalleeKind, ForeignFunction, Operand, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{ArgumentElement, CheckedForeignCall, Place as SourcePlace};
use incan_semantics_core::stable_identity::StableDeclarationId;
use incan_semantics_core::{IncanType, encode_emitted_symbol};

use crate::builtin_calls::coerce_numeric_operand;
use crate::callable_calls::lower_callable_result;
use crate::checked_values::{scalar_operand, scalar_place};
use crate::frame::{Builder, temporary};
use crate::layout_types::native_source_type;

/// Call one verified C declaration without reconstructing a native contract.
///
/// 1. Retain the exact native carriers and source-selected symbol.
/// 2. Read checked arguments and select the result place.
/// 3. Use the ordinary call-result ownership boundary.
pub fn lower_foreign_call(
    builder: &mut Builder,
    target: &CheckedForeignCall,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    // 1. Physical names and carriers come only from the accepting frontend.
    let declared = if builder.operation_cursor.is_some() {
        issued_foreign(builder, target)?
    } else {
        checked_foreign_declaration(target, |ty| builder_native_type(builder, ty))?
    };
    // 2. Source evaluation order was retained in Body IR; no foreign argument is reclassified here.
    let operands = foreign_arguments(builder, arguments, &declared.parameters, span)?;
    let output = declared.return_type.clone();
    let mut result = temporary(builder, output.clone(), span);
    if let Some(place) = destination {
        result = scalar_place(builder, place, span)?;
    }
    // 3. Return replacement and cleanup use the same rule as other native calls.
    lower_callable_result(builder, CalleeKind::Foreign(declared), operands, result, output, span)
}

/// Require the original declaration's target before evaluating any checked foreign argument.
fn issued_foreign(builder: &Builder, target: &CheckedForeignCall) -> Result<ForeignFunction, String> {
    use incan_mir_plan_native::operation_recipe::{CallOperation, OperationEffect, OperationRoute};
    use internal_models_native::namespace_operation_sites::OperationInput;

    let claim = builder.require_operation(OperationInput::Primary)?;
    let OperationRoute::Call(CallOperation::Declared(effect)) = claim.recipe().route else {
        return Err("checked foreign call has an incompatible native recipe".into());
    };
    let Some(OperationEffect::Target { callee, .. }) = claim.effects().get(effect) else {
        return Err("checked foreign recipe has no declared target".into());
    };
    match &callee.kind {
        CalleeKind::Foreign(declared)
            if declared.symbol == target.symbol
                && declared.library == target.library
                && declared.clove == target.clove
                && declared.configuration == target.configuration
                && declared.framework == target.framework =>
        {
            Ok(declared.clone())
        }
        _ => Err("checked foreign recipe disagrees with its verified linkage".into()),
    }
}

/// Project the verified symbol and its ABI using checked types and declaration tables alone.
pub(crate) fn checked_foreign_declaration(
    target: &CheckedForeignCall,
    mut native_type: impl FnMut(&IncanType) -> Result<PlanType, String>,
) -> Result<ForeignFunction, String> {
    let mut parameters = Vec::with_capacity(target.parameters.len());
    for parameter in &target.parameters {
        parameters.push(native_type(parameter)?);
    }
    let return_type = native_type(&target.return_type)?;
    let binding = StableDeclarationId::from_canonical(&target.binding, None, None)
        .ok_or("foreign declaration lacks its checked module owner")?;
    Ok(ForeignFunction {
        name: format!("{}__c_{}", encode_emitted_symbol(&binding), target.member),
        symbol: target.symbol.clone(),
        library: target.library.clone(),
        clove: target.clove.clone(),
        configuration: target.configuration.clone(),
        framework: target.framework,
        parameters,
        return_type,
    })
}

/// The native carrier of one checked foreign parameter or result type.
fn builder_native_type(builder: &Builder, ty: &IncanType) -> Result<PlanType, String> {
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

/// Read checked arguments and materialize the descriptor's already accepted exact numeric carriers.
fn foreign_arguments(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    parameters: &[PlanType],
    span: &SourceSpan,
) -> Result<Vec<Operand>, String> {
    let mut operands = Vec::with_capacity(parameters.len());
    for argument in arguments {
        let ArgumentElement::One(value) = argument else {
            return Err("invalid Body IR spread at a checked foreign call".into());
        };
        let Some(parameter) = parameters.get(operands.len()) else {
            return Err("invalid Body IR foreign call arity".into());
        };
        let operand = scalar_operand(builder, value, span)?;
        operands.push(coerce_numeric_operand(builder, operand, parameter, span)?);
    }
    if operands.len() != parameters.len() {
        return Err("invalid Body IR foreign call arity".into());
    }
    Ok(operands)
}
