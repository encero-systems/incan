//! Evaluate known numeric operands for baked aggregate initializers.

use super::{BinaryOp, ConstEvalResult, ConstValue, NumericTy};
use incan_lang::{python_floor_div_i64, python_mod_i64};
use std::cmp::Ordering;

/// Evaluate in the checked result domain. Invalid operations remain subject to the existing const validation.
pub(super) fn arithmetic(
    operator: &BinaryOp,
    result: NumericTy,
    left: &ConstEvalResult,
    right: &ConstEvalResult,
) -> Option<ConstValue> {
    let left = left.baked_scalar()?;
    let right = right.baked_scalar()?;
    match (result, left, right) {
        (NumericTy::Int, ConstValue::Int(left), ConstValue::Int(right)) => {
            integer_arithmetic(operator, *left, *right).map(ConstValue::Int)
        }
        (NumericTy::Float, left, right) => {
            float_arithmetic(operator, as_float(left)?, as_float(right)?).map(ConstValue::Float)
        }
        _ => None,
    }
}

/// Apply the signed integer limits and the language's floor division and remainder rules.
fn integer_arithmetic(operator: &BinaryOp, left: i64, right: i64) -> Option<i64> {
    match operator {
        BinaryOp::Add => left.checked_add(right),
        BinaryOp::Sub => left.checked_sub(right),
        BinaryOp::Mul => left.checked_mul(right),
        BinaryOp::FloorDiv if left.checked_div(right).is_some() => Some(python_floor_div_i64(left, right)),
        BinaryOp::Mod if right != 0 => Some(python_mod_i64(left, right)),
        BinaryOp::Pow => left.checked_pow(u32::try_from(right).ok()?),
        _ => None,
    }
}

/// Fold ordinary float arithmetic, including a divisor-signed remainder.
fn float_arithmetic(operator: &BinaryOp, left: f64, right: f64) -> Option<f64> {
    Some(match operator {
        BinaryOp::Add => left + right,
        BinaryOp::Sub => left - right,
        BinaryOp::Mul => left * right,
        BinaryOp::Div if right != 0.0 => left / right,
        BinaryOp::FloorDiv if right != 0.0 => (left / right).floor(),
        BinaryOp::Mod if right != 0.0 => {
            let remainder = left % right;
            if (remainder > 0.0 && right < 0.0) || (remainder < 0.0 && right > 0.0) {
                remainder + right
            } else {
                remainder
            }
        }
        BinaryOp::Pow => left.powf(right),
        _ => return None,
    })
}

/// Preserve exact integer comparison and apply float promotion only to mixed numeric operands.
pub(super) fn comparison(operator: &BinaryOp, left: &ConstEvalResult, right: &ConstEvalResult) -> Option<ConstValue> {
    let left = left.baked_scalar()?;
    let right = right.baked_scalar()?;
    let order = match (left, right) {
        (ConstValue::Int(left), ConstValue::Int(right)) => Some(left.cmp(right)),
        (ConstValue::Bool(left), ConstValue::Bool(right)) => Some(left.cmp(right)),
        (ConstValue::FrozenStr(left), ConstValue::FrozenStr(right)) => Some(left.cmp(right)),
        (left, right) => as_float(left)?.partial_cmp(&as_float(right)?),
    };
    Some(ConstValue::Bool(match operator {
        BinaryOp::Eq => order == Some(Ordering::Equal),
        BinaryOp::NotEq => order != Some(Ordering::Equal),
        BinaryOp::Lt => order == Some(Ordering::Less),
        BinaryOp::LtEq => matches!(order, Some(Ordering::Less | Ordering::Equal)),
        BinaryOp::Gt => order == Some(Ordering::Greater),
        BinaryOp::GtEq => matches!(order, Some(Ordering::Greater | Ordering::Equal)),
        _ => return None,
    }))
}

/// Promote an int to float at the boundary selected by the numeric result rules.
fn as_float(value: &ConstValue) -> Option<f64> {
    match value {
        ConstValue::Int(value) => Some(*value as f64),
        ConstValue::Float(value) => Some(*value),
        _ => None,
    }
}
