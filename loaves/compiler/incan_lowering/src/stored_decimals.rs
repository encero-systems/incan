//! Exact decimal protocol carriers use the checked declaration's precision and scale.

use incan_mir_plan_native::{
    BinaryOp, Constant, ExternalFunction, Operand, Place, PlanType, RvalueKind, SourceSpan, TerminatorKind, assign,
};
use incan_semantics_core::RuntimeCarrier;

use crate::frame::{Builder, emit_declared_external, literal, read_place, temporary};
use crate::options::replace_owned_destination;
use crate::plan_indices::plan_index;
use crate::stored_members::primitive_reflection_identity;
use crate::stored_walking::metadata_field;

/// Native decimal operations with the exact scalar signatures used by stored arithmetic.
#[derive(Clone, Copy)]
enum DecimalNative {
    Coefficient,
    Scale,
    Power,
    Divide,
    Remainder,
    Construct,
}

impl DecimalNative {
    /// Select a native signature shared by the read-only roster and the demanded decimal frame.
    fn declaration(self, span: &SourceSpan) -> ExternalFunction {
        let path = RuntimeCarrier::Decimal.path();
        let (path, parameters, return_type) = match self {
            Self::Coefficient => (format!("{path}::coefficient"), vec![PlanType::Decimal], PlanType::I128),
            Self::Scale => (format!("{path}::scale"), vec![PlanType::Decimal], PlanType::U8),
            Self::Power => (
                "incan_native_runtime::power_i128".into(),
                vec![PlanType::I128, PlanType::Int],
                PlanType::I128,
            ),
            Self::Divide => (
                "incan_native_runtime::py_floor_div_i128".into(),
                vec![PlanType::I128, PlanType::I128],
                PlanType::I128,
            ),
            Self::Remainder => (
                "incan_native_runtime::py_mod_i128".into(),
                vec![PlanType::I128, PlanType::I128],
                PlanType::I128,
            ),
            Self::Construct => (
                "incan_native_runtime::decimal_from_parts".into(),
                vec![PlanType::I128, PlanType::U8],
                PlanType::Decimal,
            ),
        };
        ExternalFunction {
            path,
            parameters,
            return_type,
            span: span.clone(),
            type_arguments: Vec::new(),
        }
    }

    /// Emit the checked scalar operation without changing the operand or result representation.
    fn emit(self, builder: &mut Builder, operands: Vec<Operand>, span: &SourceSpan) -> Place {
        let declaration = self.declaration(span);
        let destination = temporary(builder, declaration.return_type.clone(), span);
        emit_declared_external(builder, declaration, operands, destination.clone(), span);
        destination
    }
}

/// Admit precisely the native arithmetic used in the selected direction of the decimal protocol.
pub(super) fn stored_decimal_declarations(
    restore: bool,
    span: &SourceSpan,
) -> impl Iterator<Item = ExternalFunction> + '_ {
    let calls: &[DecimalNative] = if restore {
        &[
            DecimalNative::Power,
            DecimalNative::Divide,
            DecimalNative::Remainder,
            DecimalNative::Construct,
        ]
    } else {
        &[DecimalNative::Coefficient, DecimalNative::Scale, DecimalNative::Power]
    };
    calls.iter().map(|call| call.declaration(span))
}

/// Reify the checked decimal's declared scale, including decimal zeros that its native value may have elided.
pub(super) fn walk_value(
    builder: &mut Builder,
    value: &Place,
    precision: u8,
    scale: u8,
    span: &SourceSpan,
) -> Result<Place, String> {
    let (owner, declaration) = builder
        .nominals()
        .iter()
        .enumerate()
        .find(|(_, declaration)| {
            declaration.canonical.declaration_name == "DecimalValue"
                && primitive_reflection_identity(&declaration.canonical)
        })
        .ok_or("stored decimal lacks the checked DecimalValue carrier")?;
    let owner = plan_index(owner);
    let native = PlanType::Model(owner, declaration.name.clone());
    let value = read_place(value.clone(), false, span);
    let coefficient = DecimalNative::Coefficient.emit(builder, vec![value.clone()], span);
    let written_scale = DecimalNative::Scale.emit(builder, vec![value], span);
    let written_scale = int_scale(builder, written_scale, span);
    let difference = binary(
        builder,
        BinaryOp::Subtract,
        PlanType::Int,
        literal(Constant::Int(i64::from(scale)), span),
        read_place(written_scale, false, span),
        span,
    );
    // A checked decimal's written scale never exceeds its declared scale and its exact coefficient fits i128.
    let factor = power_of_ten(builder, difference, span);
    let coefficient = multiply(builder, &coefficient, factor, span);
    let result = temporary(builder, native, span);
    replace_owned_destination(
        builder,
        result.clone(),
        RvalueKind::Model(
            owner,
            vec![
                read_place(coefficient, false, span),
                number(precision, PlanType::U8, span),
                number(scale, PlanType::U8, span),
            ],
        ),
        span,
    );
    Ok(result)
}

/// Rescale a validated DecimalValue by exact integer arithmetic, with the caller's typed range failure as its exit.
pub(super) fn restore_value(
    builder: &mut Builder,
    value: &Place,
    precision: u8,
    scale: u8,
    failure: i64,
    span: &SourceSpan,
) -> Result<Place, String> {
    let coefficient = metadata_field(builder, value, "coefficient", span)?;
    let source_scale = metadata_field(builder, value, "scale", span)?;
    let source_scale = int_scale(builder, source_scale, span);
    let maximum_scale = literal(Constant::Int(38), span);
    let scale_valid = binary(
        builder,
        BinaryOp::LessEqual,
        PlanType::Bool,
        read_place(source_scale.clone(), false, span),
        maximum_scale,
        span,
    );
    guard(builder, scale_valid, failure, span);
    let target_scale = literal(Constant::Int(i64::from(scale)), span);
    let excess = binary(
        builder,
        BinaryOp::Greater,
        PlanType::Bool,
        read_place(source_scale.clone(), false, span),
        target_scale.clone(),
        span,
    );
    let extend = builder.new_block(span);
    let truncate = builder.new_block(span);
    let finish = builder.new_block(span);
    let rescaled = temporary(builder, PlanType::I128, span);
    let limit = 10i128
        .checked_pow(u32::from(precision))
        .and_then(|limit| limit.checked_sub(1))
        .ok_or("invalid checked decimal precision")?;
    builder.finish(
        TerminatorKind::SwitchBool(read_place(excess, false, span), extend, truncate),
        span,
    );

    builder.select(extend);
    let places = binary(
        builder,
        BinaryOp::Subtract,
        PlanType::Int,
        target_scale.clone(),
        read_place(source_scale.clone(), false, span),
        span,
    );
    let factor = power_of_ten(builder, places, span);
    let max_input = DecimalNative::Divide.emit(
        builder,
        vec![
            number(limit, PlanType::I128, span),
            read_place(factor.clone(), false, span),
        ],
        span,
    );
    guard_magnitude(builder, &coefficient, read_place(max_input, false, span), failure, span);
    let expanded = multiply(builder, &coefficient, factor, span);
    builder.emit(assign(
        rescaled.clone(),
        RvalueKind::Use(read_place(expanded, false, span)),
        span,
    ));
    builder.finish(TerminatorKind::Goto(finish), span);

    builder.select(truncate);
    let places = binary(
        builder,
        BinaryOp::Subtract,
        PlanType::Int,
        read_place(source_scale, false, span),
        target_scale,
        span,
    );
    let factor = power_of_ten(builder, places, span);
    let remainder = DecimalNative::Remainder.emit(
        builder,
        vec![
            read_place(coefficient.clone(), false, span),
            read_place(factor.clone(), false, span),
        ],
        span,
    );
    let exact = binary(
        builder,
        BinaryOp::Equal,
        PlanType::Bool,
        read_place(remainder, false, span),
        number(0, PlanType::I128, span),
        span,
    );
    guard(builder, exact, failure, span);
    let quotient = DecimalNative::Divide.emit(
        builder,
        vec![read_place(coefficient, false, span), read_place(factor, false, span)],
        span,
    );
    guard_magnitude(builder, &quotient, number(limit, PlanType::I128, span), failure, span);
    builder.emit(assign(
        rescaled.clone(),
        RvalueKind::Use(read_place(quotient, false, span)),
        span,
    ));
    builder.finish(TerminatorKind::Goto(finish), span);

    builder.select(finish);
    Ok(DecimalNative::Construct.emit(
        builder,
        vec![read_place(rescaled, false, span), number(scale, PlanType::U8, span)],
        span,
    ))
}

/// Use signed endpoints so a minimum i128 never crosses an overflowing absolute-value operation.
fn guard_magnitude(builder: &mut Builder, coefficient: &Place, limit: Operand, failure: i64, span: &SourceSpan) {
    let low = binary(
        builder,
        BinaryOp::LessEqual,
        PlanType::Bool,
        read_place(coefficient.clone(), false, span),
        limit.clone(),
        span,
    );
    guard(builder, low, failure, span);
    let negative_limit = temporary(builder, PlanType::I128, span);
    builder.emit(assign(
        negative_limit.clone(),
        RvalueKind::Unary(incan_mir_plan_native::UnaryOp::Negate, limit),
        span,
    ));
    let high = binary(
        builder,
        BinaryOp::GreaterEqual,
        PlanType::Bool,
        read_place(coefficient.clone(), false, span),
        read_place(negative_limit, false, span),
        span,
    );
    guard(builder, high, failure, span);
}

/// All refused decimal conversions leave by the same typed range-error edge.
fn guard(builder: &mut Builder, condition: Place, failure: i64, span: &SourceSpan) {
    let valid = builder.new_block(span);
    builder.finish(
        TerminatorKind::SwitchBool(read_place(condition, false, span), failure, valid),
        span,
    );
    builder.select(valid);
}

/// The supported 0 through 38 digit scale difference keeps this exact power in signed i128.
fn power_of_ten(builder: &mut Builder, exponent: Place, span: &SourceSpan) -> Place {
    DecimalNative::Power.emit(
        builder,
        vec![number(10, PlanType::I128, span), read_place(exponent, false, span)],
        span,
    )
}

/// The checked scale and precision prove the product fits, before using the underlying integer operation.
fn multiply(builder: &mut Builder, coefficient: &Place, factor: Place, span: &SourceSpan) -> Place {
    binary(
        builder,
        BinaryOp::Multiply,
        PlanType::I128,
        read_place(coefficient.clone(), false, span),
        read_place(factor, false, span),
        span,
    )
}

/// Widen the u8 scale to the checked loop arithmetic carrier.
fn int_scale(builder: &mut Builder, from: Place, span: &SourceSpan) -> Place {
    let target = temporary(builder, PlanType::Int, span);
    builder.emit(assign(
        target.clone(),
        RvalueKind::NumericCast(read_place(from, false, span), PlanType::U8, PlanType::Int),
        span,
    ));
    target
}

/// Record exact scalar arithmetic or comparison with its known destination.
fn binary(builder: &mut Builder, op: BinaryOp, result: PlanType, a: Operand, b: Operand, span: &SourceSpan) -> Place {
    let target = temporary(builder, result, span);
    builder.emit(assign(target.clone(), RvalueKind::Binary(op, a, b), span));
    target
}

/// Materialize a scalar constant using the same exact-width record as authored numeric literals.
fn number(value: impl ToString, ty: PlanType, span: &SourceSpan) -> Operand {
    literal(Constant::Numeric(value.to_string(), ty), span)
}
