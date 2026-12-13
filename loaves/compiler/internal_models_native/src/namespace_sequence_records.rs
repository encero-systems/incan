//! Stable checked selections for native comparisons and sequence builtins.

use incan_semantics_core::body_ir::{BinOp, BuiltinFnId, HelperOp};

/// Binary operations that may select a collection or model's native comparison trait.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CheckedComparison {
    /// Equality.
    Equal,
    /// Inequality.
    Unequal,
    /// Strict ascending order.
    Less,
    /// Ascending order including equality.
    LessEqual,
    /// Strict descending order.
    Greater,
    /// Descending order including equality.
    GreaterEqual,
}

impl CheckedComparison {
    /// Classify checked equality and ordering without attaching collection effects to scalar arithmetic.
    pub fn from_operator(operator: BinOp) -> Option<Self> {
        match operator {
            BinOp::Eq => Some(Self::Equal),
            BinOp::Ne => Some(Self::Unequal),
            BinOp::Lt => Some(Self::Less),
            BinOp::Le => Some(Self::LessEqual),
            BinOp::Gt => Some(Self::Greater),
            BinOp::Ge => Some(Self::GreaterEqual),
            _ => None,
        }
    }

    /// The original checked operation used to select its native trait method.
    pub fn operator(self) -> BinOp {
        match self {
            Self::Equal => BinOp::Eq,
            Self::Unequal => BinOp::Ne,
            Self::Less => BinOp::Lt,
            Self::LessEqual => BinOp::Le,
            Self::Greater => BinOp::Gt,
            Self::GreaterEqual => BinOp::Ge,
        }
    }

    /// Keep a checked text helper's ordering independent of the runtime symbol that implements it.
    pub fn from_text_helper(helper: HelperOp) -> Option<Self> {
        match helper {
            HelperOp::StrEq => Some(Self::Equal),
            HelperOp::StrNe => Some(Self::Unequal),
            HelperOp::StrLt => Some(Self::Less),
            HelperOp::StrLe => Some(Self::LessEqual),
            HelperOp::StrGt => Some(Self::Greater),
            HelperOp::StrGe => Some(Self::GreaterEqual),
            _ => None,
        }
    }

    /// Name the same helper for a guarded string comparison selected by a binary operator.
    pub fn text_helper(self) -> HelperOp {
        match self {
            Self::Equal => HelperOp::StrEq,
            Self::Unequal => HelperOp::StrNe,
            Self::Less => HelperOp::StrLt,
            Self::LessEqual => HelperOp::StrLe,
            Self::Greater => HelperOp::StrGt,
            Self::GreaterEqual => HelperOp::StrGe,
        }
    }
}

/// Checked builtins whose native implementation borrows a typed vector.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CheckedSequenceBuiltin {
    /// Sort.
    Sorted,
    /// Sum.
    Sum,
    /// Minimum.
    Minimum,
    /// Maximum.
    Maximum,
}

impl CheckedSequenceBuiltin {
    /// The checked source builtin that uses this vector ABI.
    pub fn builtin(self) -> BuiltinFnId {
        match self {
            Self::Sorted => BuiltinFnId::Sorted,
            Self::Sum => BuiltinFnId::Sum,
            Self::Minimum => BuiltinFnId::Min,
            Self::Maximum => BuiltinFnId::Max,
        }
    }
}
