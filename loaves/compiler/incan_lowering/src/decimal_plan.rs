//! Decimal values retain the frontend's exact coefficient and written scale.

use incan_mir_plan_native::{Constant, ExternalFunction, Operand, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{BinOp, TypedNumericConstant};

use crate::frame::{Builder, emit_declared_external, external_call, literal, read_place, temporary};
use crate::frame_runtime::FrameRuntimeCall;

/// Materialize the existing legacy carrier from the checker-owned exact payload.
pub fn decimal_literal(
    builder: &mut Builder,
    value: &TypedNumericConstant,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let TypedNumericConstant::Decimal {
        coefficient,
        literal_scale,
        ..
    } = value
    else {
        return Err("unsupported Body IR nondecimal literal at decimal boundary".into());
    };
    let output = temporary(builder, PlanType::Decimal, span);
    emit_declared_external(
        builder,
        FrameRuntimeCall::DecimalFromParts.declare(span),
        vec![
            literal(Constant::Numeric(coefficient.to_string(), PlanType::I128), span),
            literal(Constant::Numeric(literal_scale.to_string(), PlanType::U8), span),
        ],
        output.clone(),
        span,
    );
    Ok(read_place(output, false, span))
}

/// Whether one reached statement directly materializes a checked decimal constant.
pub(crate) fn uses_decimal_literal(statement: &incan_semantics_core::body_ir::Statement) -> bool {
    use incan_semantics_core::body_ir::{Constant, Operand, StorageAccess};

    let mut selected = false;
    statement.kind.visit_storage_accesses(|access| {
        selected |= matches!(
            access,
            StorageAccess::Operand(
                Operand::Constant(Constant::TypedNumeric(TypedNumericConstant::Decimal { .. })),
                _
            )
        );
    });
    selected
}

/// Select the canonical Decimal128 comparison ABI from the checked source operator.
pub(crate) fn decimal_comparison_declaration(operator: BinOp, span: &SourceSpan) -> Result<ExternalFunction, String> {
    let name = match operator {
        BinOp::Eq => "equal_decimal",
        BinOp::Ne => "unequal_decimal",
        BinOp::Lt => "less_decimal",
        BinOp::Le => "less_equal_decimal",
        BinOp::Gt => "greater_decimal",
        BinOp::Ge => "greater_equal_decimal",
        _ => return Err("decimal values support comparison here; decimal arithmetic is unsupported".into()),
    };
    Ok(ExternalFunction {
        path: format!("incan_native_runtime::{name}"),
        parameters: vec![PlanType::Decimal, PlanType::Decimal],
        return_type: PlanType::Bool,
        type_arguments: Vec::new(),
        span: span.clone(),
    })
}

/// Emit the same Decimal128 comparison the selected frame declares.
pub fn decimal_comparison(
    builder: &mut Builder,
    operator: BinOp,
    left: Operand,
    right: Operand,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let declaration = decimal_comparison_declaration(operator, span)?;
    let output = temporary(builder, PlanType::Bool, span);
    external_call(
        builder,
        &declaration.path,
        declaration.parameters,
        declaration.return_type,
        vec![left, right],
        output.clone(),
        span,
    );
    Ok(read_place(output, false, span))
}
