//! Native signatures for checked binary arithmetic that requires a runtime operation.

use incan_mir_plan_native::{ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::body_ir::BinOp;

use crate::numerics::{sized_integer, sized_numeric};

/// One checked binary operation implemented by a native helper.
#[derive(Clone, Copy)]
pub(crate) enum ArithmeticCall {
    FloorDivide,
    Remainder,
    Power,
    And,
    Or,
}

impl ArithmeticCall {
    /// Select the runtime operation from the checked binary operator.
    pub(crate) fn for_operator(operator: BinOp) -> Option<Self> {
        Some(match operator {
            BinOp::FloorDiv => Self::FloorDivide,
            BinOp::Mod => Self::Remainder,
            BinOp::Pow => Self::Power,
            BinOp::And => Self::And,
            BinOp::Or => Self::Or,
            _ => return None,
        })
    }

    /// Admit a selected linkage identity only if it names a checked arithmetic family.
    pub(crate) fn for_path(path: &str) -> Option<Self> {
        match path {
            "incan_native_runtime::boolean_and" => Some(Self::And),
            "incan_native_runtime::boolean_or" => Some(Self::Or),
            "f32::powf" | "f64::powf" => Some(Self::Power),
            path => {
                let operation = path
                    .strip_prefix("incan_std_primitives::num::")
                    .or_else(|| path.strip_prefix("incan_native_runtime::"))?;
                if operation.starts_with("py_floor_div_") {
                    Some(Self::FloorDivide)
                } else if operation.starts_with("py_mod_") {
                    Some(Self::Remainder)
                } else if operation.starts_with("power_") {
                    Some(Self::Power)
                } else {
                    None
                }
            }
        }
    }

    /// Select the exact symbol without allocating the checked runtime path.
    pub(crate) fn path(self, carrier: &PlanType) -> Option<&'static str> {
        match (self, carrier) {
            (Self::And, PlanType::Bool) => Some("incan_native_runtime::boolean_and"),
            (Self::Or, PlanType::Bool) => Some("incan_native_runtime::boolean_or"),
            (Self::FloorDivide, PlanType::Int) => Some("incan_std_primitives::num::py_floor_div_i64"),
            (Self::FloorDivide, PlanType::Float) => Some("incan_std_primitives::num::py_floor_div_f64"),
            (Self::Remainder, PlanType::Int) => Some("incan_std_primitives::num::py_mod_i64"),
            (Self::Remainder, PlanType::Float) => Some("incan_std_primitives::num::py_mod_f64"),
            (Self::Power, PlanType::Int) => Some("incan_native_runtime::power_i64"),
            (Self::Power, PlanType::Float | PlanType::F64) => Some("f64::powf"),
            (Self::Power, PlanType::F32) => Some("f32::powf"),
            (Self::And | Self::Or, _) => None,
            (Self::FloorDivide | Self::Remainder | Self::Power, _) => {
                let operations = sized_paths(sized_numeric(carrier)?);
                match self {
                    Self::FloorDivide => Some(operations.0),
                    Self::Remainder => Some(operations.1),
                    Self::Power => Some(operations.2),
                    _ => None,
                }
            }
        }
    }

    /// Describe the exact checked carrier pair, retaining the integer exponent of a sized integer power.
    pub(crate) fn declare(self, carrier: PlanType, span: &SourceSpan) -> Option<ExternalFunction> {
        let path = self.path(&carrier)?;
        let right = if matches!(self, Self::Power) && sized_integer(&carrier) {
            PlanType::Int
        } else {
            carrier.clone()
        };
        Some(ExternalFunction {
            path: path.into(),
            type_arguments: Vec::new(),
            parameters: vec![carrier.clone(), right],
            return_type: carrier,
            span: span.clone(),
        })
    }
}

/// Select the sized scalar runtime names from the exact native carrier.
fn sized_paths(kind: incan_mir_plan_native::SizedNumeric) -> (&'static str, &'static str, &'static str) {
    use incan_mir_plan_native::SizedNumeric;
    macro_rules! paths {
        ($suffix:literal) => {
            (
                concat!("incan_native_runtime::py_floor_div_", $suffix),
                concat!("incan_native_runtime::py_mod_", $suffix),
                concat!("incan_native_runtime::power_", $suffix),
            )
        };
    }
    match kind {
        SizedNumeric::I8 => paths!("i8"),
        SizedNumeric::I16 => paths!("i16"),
        SizedNumeric::I32 => paths!("i32"),
        SizedNumeric::I128 => paths!("i128"),
        SizedNumeric::U8 => paths!("u8"),
        SizedNumeric::U16 => paths!("u16"),
        SizedNumeric::U32 => paths!("u32"),
        SizedNumeric::U64 => paths!("u64"),
        SizedNumeric::U128 => paths!("u128"),
        SizedNumeric::ISize => paths!("isize"),
        SizedNumeric::USize => paths!("usize"),
        SizedNumeric::F32 => paths!("f32"),
        SizedNumeric::F64 => paths!("f64"),
    }
}
