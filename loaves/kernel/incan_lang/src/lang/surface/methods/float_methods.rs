//! Float method surface vocabulary.
//!
//! These are the user-facing methods that the typechecker treats as available on `float`.

use crate::lang::registry::{LangItemInfo, RFC, RfcId, Since, Stability, same_spelling};

/// Stable identifier for a float method.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum FloatMethodId {
    // f64-like math
    Sqrt,
    Abs,
    Floor,
    Ceil,
    Round,
    Sin,
    Cos,
    Tan,
    Exp,
    Ln,
    Log2,
    Log10,

    // predicates
    IsNan,
    IsInfinite,
    IsFinite,

    // powers
    Powi,
    Powf,
}

pub type FloatMethodInfo = LangItemInfo<FloatMethodId>;

/// Registry of all float methods.
pub const FLOAT_METHODS: &[FloatMethodInfo] = &[
    info(FloatMethodId::Sqrt, "sqrt", &[], "Square root.", RFC::_009, Since(0, 1)),
    info(
        FloatMethodId::Abs,
        "abs",
        &[],
        "Absolute value.",
        RFC::_009,
        Since(0, 1),
    ),
    info(
        FloatMethodId::Floor,
        "floor",
        &[],
        "Round down to the nearest integer (as float).",
        RFC::_009,
        Since(0, 1),
    ),
    info(
        FloatMethodId::Ceil,
        "ceil",
        &[],
        "Round up to the nearest integer (as float).",
        RFC::_009,
        Since(0, 1),
    ),
    info(
        FloatMethodId::Round,
        "round",
        &[],
        "Round to the nearest integer (as float).",
        RFC::_009,
        Since(0, 1),
    ),
    info(FloatMethodId::Sin, "sin", &[], "Sine.", RFC::_009, Since(0, 1)),
    info(FloatMethodId::Cos, "cos", &[], "Cosine.", RFC::_009, Since(0, 1)),
    info(FloatMethodId::Tan, "tan", &[], "Tangent.", RFC::_009, Since(0, 1)),
    info(
        FloatMethodId::Exp,
        "exp",
        &[],
        "Exponentiation (e^x).",
        RFC::_009,
        Since(0, 1),
    ),
    info(
        FloatMethodId::Ln,
        "ln",
        &[],
        "Natural logarithm.",
        RFC::_009,
        Since(0, 1),
    ),
    info(
        FloatMethodId::Log2,
        "log2",
        &[],
        "Base-2 logarithm.",
        RFC::_009,
        Since(0, 1),
    ),
    info(
        FloatMethodId::Log10,
        "log10",
        &[],
        "Base-10 logarithm.",
        RFC::_009,
        Since(0, 1),
    ),
    info(
        FloatMethodId::IsNan,
        "is_nan",
        &[],
        "Return true if this value is NaN.",
        RFC::_009,
        Since(0, 1),
    ),
    info(
        FloatMethodId::IsInfinite,
        "is_infinite",
        &[],
        "Return true if this value is ±infinity.",
        RFC::_009,
        Since(0, 1),
    ),
    info(
        FloatMethodId::IsFinite,
        "is_finite",
        &[],
        "Return true if this value is finite.",
        RFC::_009,
        Since(0, 1),
    ),
    info(
        FloatMethodId::Powi,
        "powi",
        &[],
        "Raise to an integer power.",
        RFC::_009,
        Since(0, 1),
    ),
    info(
        FloatMethodId::Powf,
        "powf",
        &[],
        "Raise to a float power.",
        RFC::_009,
        Since(0, 1),
    ),
];

/// Resolve a float method spelling to its stable id.
pub fn from_str(name: &str) -> Option<FloatMethodId> {
    super::from_str_impl(FLOAT_METHODS, name)
}

/// Return the canonical spelling for a float method.
pub fn as_str(id: FloatMethodId) -> &'static str {
    info_for(id).canonical
}

/// Return the full metadata entry for a float method.
///
/// The match is exhaustive over the closed enum and each arm reads its entry at a constant position that the
/// compiler checks against the length of [`FLOAT_METHODS`], so the lookup cannot miss. The check after this function
/// proves at compile time that every entry is the one its own id reads.
pub const fn info_for(id: FloatMethodId) -> &'static FloatMethodInfo {
    match id {
        FloatMethodId::Sqrt => const { &FLOAT_METHODS[0] },
        FloatMethodId::Abs => const { &FLOAT_METHODS[1] },
        FloatMethodId::Floor => const { &FLOAT_METHODS[2] },
        FloatMethodId::Ceil => const { &FLOAT_METHODS[3] },
        FloatMethodId::Round => const { &FLOAT_METHODS[4] },
        FloatMethodId::Sin => const { &FLOAT_METHODS[5] },
        FloatMethodId::Cos => const { &FLOAT_METHODS[6] },
        FloatMethodId::Tan => const { &FLOAT_METHODS[7] },
        FloatMethodId::Exp => const { &FLOAT_METHODS[8] },
        FloatMethodId::Ln => const { &FLOAT_METHODS[9] },
        FloatMethodId::Log2 => const { &FLOAT_METHODS[10] },
        FloatMethodId::Log10 => const { &FLOAT_METHODS[11] },
        FloatMethodId::IsNan => const { &FLOAT_METHODS[12] },
        FloatMethodId::IsInfinite => const { &FLOAT_METHODS[13] },
        FloatMethodId::IsFinite => const { &FLOAT_METHODS[14] },
        FloatMethodId::Powi => const { &FLOAT_METHODS[15] },
        FloatMethodId::Powf => const { &FLOAT_METHODS[16] },
    }
}

/// Every entry of [`FLOAT_METHODS`] is the one [`info_for`] returns for its id, so no arm reads another method's entry.
const _: () = {
    let mut index = 0;
    while index < FLOAT_METHODS.len() {
        let entry = &FLOAT_METHODS[index];
        assert!(
            same_spelling(info_for(entry.id).canonical, entry.canonical),
            "a float method lookup arm reads another method's entry"
        );
        index += 1;
    }
};

/// Build one stable float method registry entry, with no examples.
const fn info(
    id: FloatMethodId,
    canonical: &'static str,
    aliases: &'static [&'static str],
    description: &'static str,
    introduced_in_rfc: RfcId,
    since: Since,
) -> FloatMethodInfo {
    LangItemInfo {
        id,
        canonical,
        aliases,
        description,
        introduced_in_rfc,
        since,
        stability: Stability::Stable,
        examples: &[],
    }
}
