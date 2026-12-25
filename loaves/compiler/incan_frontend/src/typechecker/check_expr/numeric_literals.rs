//! Suffixed, contextual and exact numeric literal checking.

use super::{
    BinaryOp, CompileError, Expr, FloatLiteral, IntLiteral, IntegerBounds, Literal, NumericFamily, NumericTypeId,
    ResolvedType, Span, Spanned, TypeChecker, UnaryOp, decimal_literal_digit_counts, decimal_precision_scale,
    integer_bounds, is_frozen_bytes, numerics, signed_int_literal_value, unsigned_int_literal_magnitude,
};
use crate::numeric_conversions::{nearest_f32, nearest_f64};

impl TypeChecker {
    /// Typecheck an explicitly suffixed integer token, preserving its named type and validating its signed value.
    pub(in crate::typechecker) fn check_suffixed_int_literal(
        &mut self,
        value: &IntLiteral,
        negative: bool,
        span: Span,
    ) -> ResolvedType {
        let Some(target) = value.suffix else {
            return ResolvedType::Int;
        };
        let target_ty = ResolvedType::from_numeric_id(target);
        let fits = match integer_bounds(target) {
            Some(IntegerBounds::Signed { minimum, .. }) if negative => value.magnitude <= minimum.unsigned_abs(),
            Some(IntegerBounds::Signed { maximum, .. }) => {
                u128::try_from(maximum).is_ok_and(|maximum| value.magnitude <= maximum)
            }
            Some(IntegerBounds::Unsigned { .. }) if negative => false,
            Some(IntegerBounds::Unsigned { maximum }) => value.magnitude <= maximum,
            None if numerics::info_for(target).family == NumericFamily::BinaryFloat => match target {
                NumericTypeId::F32 => nearest_f32(value.magnitude).is_finite(),
                NumericTypeId::F64 => nearest_f64(value.magnitude).is_finite(),
                _ => false,
            },
            None => false,
        };
        if !fits {
            let spelling = if negative {
                format!("-{}", value.repr)
            } else {
                value.repr.clone()
            };
            self.errors.push(CompileError::type_error(
                format!(
                    "Numeric literal {spelling} does not fit in {}",
                    self.diagnostic_type(&target_ty)
                ),
                span,
            ));
        }
        target_ty
    }

    /// Typecheck an explicitly suffixed float token in the suffix's binary-float type.
    ///
    /// An `f32` literal must be finite in `f32`. An `f64` literal is a `float`, which holds IEEE infinity, so it takes
    /// every value an unsuffixed float literal takes.
    pub(in crate::typechecker) fn check_suffixed_float_literal(
        &mut self,
        value: &FloatLiteral,
        span: Span,
    ) -> ResolvedType {
        let Some(target) = value.suffix else {
            return ResolvedType::Float;
        };
        let target_ty = ResolvedType::from_numeric_id(target);
        let fits = match target {
            NumericTypeId::F32 => value.value.is_finite() && value.value.abs() <= f64::from(f32::MAX),
            NumericTypeId::F64 => true,
            _ => false,
        };
        if !fits {
            self.errors.push(CompileError::type_error(
                format!(
                    "Float literal {} does not fit in {}",
                    value.repr,
                    self.diagnostic_type(&target_ty)
                ),
                span,
            ));
        }
        target_ty
    }

    /// Typecheck an integer literal in a known numeric target context.
    pub(super) fn check_int_literal_with_expected(
        &mut self,
        expr: &Spanned<Expr>,
        expected_ty: &ResolvedType,
    ) -> ResolvedType {
        let Some(target) = super::numeric_type_id_for_compat(expected_ty) else {
            return self.check_expr(expr);
        };
        if matches!(target, incan_lang::lang::types::numerics::NumericTypeId::U128) {
            if unsigned_int_literal_magnitude(expr).is_some() {
                return expected_ty.clone();
            }
            self.errors.push(CompileError::type_error(
                format!(
                    "Integer literal does not fit in {}; valid range is 0..={}",
                    self.diagnostic_type(expected_ty),
                    u128::MAX
                ),
                expr.span,
            ));
            return expected_ty.clone();
        }
        if matches!(
            target,
            incan_lang::lang::types::numerics::NumericTypeId::F32
                | incan_lang::lang::types::numerics::NumericTypeId::F64
        ) {
            let finite = match signed_int_literal_value(expr) {
                Some(value) => match target {
                    incan_lang::lang::types::numerics::NumericTypeId::F32 => {
                        nearest_f32(value.unsigned_abs()).is_finite()
                    }
                    incan_lang::lang::types::numerics::NumericTypeId::F64 => {
                        nearest_f64(value.unsigned_abs()).is_finite()
                    }
                    _ => false,
                },
                None => unsigned_int_literal_magnitude(expr).is_some_and(|value| match target {
                    incan_lang::lang::types::numerics::NumericTypeId::F32 => nearest_f32(value).is_finite(),
                    incan_lang::lang::types::numerics::NumericTypeId::F64 => nearest_f64(value).is_finite(),
                    _ => false,
                }),
            };
            if !finite {
                self.errors.push(CompileError::type_error(
                    format!("Integer literal does not fit in {}", self.diagnostic_type(expected_ty)),
                    expr.span,
                ));
            }
            return expected_ty.clone();
        }
        let Some(value) = signed_int_literal_value(expr) else {
            return self.check_expr(expr);
        };
        match integer_bounds(target) {
            Some(IntegerBounds::Signed { minimum, maximum }) if value < minimum || value > maximum => {
                self.errors.push(CompileError::type_error(
                    format!(
                        "Integer literal {value} does not fit in {}; valid range is {minimum}..={maximum}",
                        self.diagnostic_type(expected_ty),
                    ),
                    expr.span,
                ));
            }
            Some(IntegerBounds::Unsigned { maximum }) if !u128::try_from(value).is_ok_and(|value| value <= maximum) => {
                self.errors.push(CompileError::type_error(
                    format!(
                        "Integer literal {value} does not fit in {}; valid range is 0..={maximum}",
                        self.diagnostic_type(expected_ty)
                    ),
                    expr.span,
                ));
            }
            _ => {}
        }
        expected_ty.clone()
    }

    /// Return the numeric type an integer literal takes at an `Option` or union destination: the one numeric type the
    /// destination holds, as `float` for `Option[float]`, `Option[Option[float]]` or `float | str` (#1859).
    ///
    /// A destination that is itself numeric is checked against directly, so it gives nothing here. Neither does one
    /// holding `int`, where the literal is an `int` already, nor one holding two other numeric types (`f32 | f64`),
    /// which does not say which of them the literal is.
    pub(super) fn integer_literal_numeric_destination(&self, expected: &ResolvedType) -> Option<ResolvedType> {
        if super::numeric_type_id_for_compat(expected).is_some() {
            return None;
        }
        match self.held_destination_types(expected, &is_numeric).as_slice() {
            [only] if !matches!(only, ResolvedType::Int) => Some(only.clone()),
            _ => None,
        }
    }

    /// Return `f32` when it is the one numeric type an `Option` or union destination holds for an unsuffixed float
    /// literal, as for `Option[f32]` or `f32 | str`; the literal is then checked as finite in `f32`.
    ///
    /// A destination that is itself numeric is checked against directly, so it gives nothing here. Neither does one
    /// holding `float`, where the literal is a `float` already, nor one holding an integer type or two numeric types.
    pub(super) fn float_literal_numeric_destination(&self, expected: &ResolvedType) -> Option<ResolvedType> {
        if super::numeric_type_id_for_compat(expected).is_some() {
            return None;
        }
        match self.held_destination_types(expected, &is_numeric).as_slice() {
            [only @ ResolvedType::Numeric(NumericTypeId::F32)] => Some(only.clone()),
            _ => None,
        }
    }

    /// Return the decimal type a decimal literal takes at an `Option` or union destination: the one decimal type the
    /// destination holds, as `decimal[5, 2]` for `int | decimal[5, 2]`. The literal is then checked against that
    /// type's precision and scale.
    ///
    /// An anonymous union holds at most one decimal format (two are refused where the union is written), so a
    /// destination never offers a choice between two decimal types.
    pub(super) fn decimal_literal_destination(&self, expected: &ResolvedType) -> Option<ResolvedType> {
        if super::is_decimal_type(expected) {
            return None;
        }
        match self
            .held_destination_types(expected, &super::is_decimal_type)
            .as_slice()
        {
            [only] => Some(only.clone()),
            _ => None,
        }
    }

    /// Return `FrozenStr` when it is the only string storage a union or `Option` destination offers a string literal.
    pub(super) fn string_literal_frozen_destination(&self, expected: &ResolvedType) -> Option<ResolvedType> {
        let held = self.held_destination_types(expected, &|ty| {
            matches!(ty, ResolvedType::Str | ResolvedType::FrozenStr)
        });
        matches!(held.as_slice(), [ResolvedType::FrozenStr]).then_some(ResolvedType::FrozenStr)
    }

    /// Return `FrozenBytes` when it is the only byte storage a union or `Option` destination offers a bytes literal,
    /// as `FrozenStr` is for a string literal.
    pub(super) fn bytes_literal_frozen_destination(&self, expected: &ResolvedType) -> Option<ResolvedType> {
        let held =
            self.held_destination_types(expected, &|ty| matches!(ty, ResolvedType::Bytes) || is_frozen_bytes(ty));
        match held.as_slice() {
            [only] if is_frozen_bytes(only) => Some(only.clone()),
            _ => None,
        }
    }

    /// The distinct types `kind` accepts that `expected`, after alias expansion, is or holds inside `Option` layers
    /// and union members, in the order they are written.
    fn held_destination_types(
        &self,
        expected: &ResolvedType,
        kind: &dyn Fn(&ResolvedType) -> bool,
    ) -> Vec<ResolvedType> {
        let mut held = Vec::new();
        collect_held_types(&self.expand_type_aliases(expected.clone()), kind, &mut held);
        held
    }

    /// Typecheck a binary-float literal in a known `f32` target context, where the literal must be finite in `f32`.
    pub(super) fn check_float_literal_with_expected(
        &mut self,
        expr: &Spanned<Expr>,
        expected_ty: &ResolvedType,
    ) -> ResolvedType {
        let Expr::Literal(Literal::Float(value)) = &expr.node else {
            return self.check_expr(expr);
        };
        let fits = match expected_ty {
            ResolvedType::Numeric(incan_lang::lang::types::numerics::NumericTypeId::F32) => {
                value.value.is_finite() && value.value.abs() <= f64::from(f32::MAX)
            }
            _ => true,
        };
        if !fits {
            self.errors.push(CompileError::type_error(
                format!(
                    "Float literal {} does not fit in {}",
                    value.repr,
                    self.diagnostic_type(expected_ty)
                ),
                expr.span,
            ));
        }
        expected_ty.clone()
    }

    /// Reject an out-of-domain float literal nested beneath an `f32` arithmetic destination.
    ///
    /// Binary operands are otherwise checked independently, so the enclosing destination does not reach a literal
    /// such as `1e9999` in `1e9999 + 0.0`. This validation deliberately records no inferred type and does not make
    /// `float` (`f64`) finite-only; it only preserves the `f32` destination's literal-domain check and literal span.
    pub(in crate::typechecker::check_expr) fn validate_exact_float_literals_in_arithmetic(
        &mut self,
        expr: &Spanned<Expr>,
        expected_ty: &ResolvedType,
    ) {
        match &expr.node {
            Expr::Literal(Literal::Float(value)) => {
                let fits = match expected_ty {
                    ResolvedType::Numeric(incan_lang::lang::types::numerics::NumericTypeId::F32) => {
                        value.value.is_finite() && value.value.abs() <= f64::from(f32::MAX)
                    }
                    _ => return,
                };
                if !fits {
                    self.errors.push(CompileError::type_error(
                        format!(
                            "Float literal {} does not fit in {}",
                            value.repr,
                            self.diagnostic_type(expected_ty)
                        ),
                        expr.span,
                    ));
                }
            }
            Expr::Unary(UnaryOp::Neg, inner) | Expr::Paren(inner) => {
                self.validate_exact_float_literals_in_arithmetic(inner, expected_ty);
            }
            Expr::Binary(
                left,
                BinaryOp::Add
                | BinaryOp::Sub
                | BinaryOp::Mul
                | BinaryOp::Div
                | BinaryOp::FloorDiv
                | BinaryOp::Mod
                | BinaryOp::Pow,
                right,
            ) => {
                self.validate_exact_float_literals_in_arithmetic(left, expected_ty);
                self.validate_exact_float_literals_in_arithmetic(right, expected_ty);
            }
            _ => {}
        }
    }

    /// Validate a decimal literal against a known decimal precision and scale.
    pub(super) fn validate_decimal_literal_with_expected(&mut self, expr: &Spanned<Expr>, expected_ty: &ResolvedType) {
        let Expr::Literal(Literal::Decimal(value)) = &expr.node else {
            return;
        };
        let Some((precision, scale)) = decimal_precision_scale(expected_ty) else {
            return;
        };
        let Some((integer_digits, fractional_digits, total_digits)) = decimal_literal_digit_counts(value.body.as_str())
        else {
            self.errors.push(CompileError::type_error(
                format!("Decimal literal {} is not a plain decimal literal", value.repr),
                expr.span,
            ));
            return;
        };
        let max_integer_digits = precision - scale;
        if integer_digits > max_integer_digits {
            self.errors.push(CompileError::type_error(
                format!(
                    "Decimal literal {} has {integer_digits} integer digit(s), but {} allows at most {max_integer_digits}",
                    value.repr, self.diagnostic_type(expected_ty)
                ),
                expr.span,
            ));
        }
        if fractional_digits > scale {
            self.errors.push(CompileError::type_error(
                format!(
                    "Decimal literal {} has {fractional_digits} fractional digit(s), but {} allows at most {scale}",
                    value.repr,
                    self.diagnostic_type(expected_ty)
                ),
                expr.span,
            ));
        }
        if total_digits > precision {
            self.errors.push(CompileError::type_error(
                format!(
                    "Decimal literal {} has {total_digits} total digit(s), but {} allows at most {precision}",
                    value.repr,
                    self.diagnostic_type(expected_ty)
                ),
                expr.span,
            ));
        }
    }
}

/// Whether `ty` is a numeric type an unsuffixed numeric literal can take.
fn is_numeric(ty: &ResolvedType) -> bool {
    super::numeric_type_id_for_compat(ty).is_some()
}

/// Collect, without duplicates, the types `kind` accepts that `ty` is or holds inside `Option` layers and union
/// members.
fn collect_held_types(ty: &ResolvedType, kind: &dyn Fn(&ResolvedType) -> bool, held: &mut Vec<ResolvedType>) {
    if kind(ty) {
        if !held.contains(ty) {
            held.push(ty.clone());
        }
    } else if let Some(inner) = ty.option_inner_type() {
        collect_held_types(inner, kind, held);
    } else if let Some(members) = ty.union_members() {
        for member in members {
            collect_held_types(member, kind, held);
        }
    }
}

#[cfg(test)]
#[path = "literal_destination_tests.rs"]
mod literal_destination_tests;
