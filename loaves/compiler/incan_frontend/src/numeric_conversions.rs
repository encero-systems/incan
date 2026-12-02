//! The frontend's conversions between recorded integers, in-memory positions and the floats an integer literal
//! denotes.
//!
//! Manifests and checked namespaces record ordinals as `u32`, and the frontend hashes lengths as `u64`, while Rust
//! indexes the tables those values name with a `usize`. A `usize` is at least 32 and at most 64 bits wide on every
//! target the toolchain builds for, so both conversions keep every value; these helpers own that bound once, so no
//! position or length is cast with `as`. An integer literal in a float context denotes the float nearest its value,
//! which the two `nearest_*` conversions compute with Rust's correctly rounded decimal parser.

/// The table position that a recorded `u32` ordinal names.
///
/// On a target narrower than 32 bits an ordinal past `usize` maps to `usize::MAX`, a position no table holds, so `get`
/// answers `None` instead of truncating onto another entry.
pub(crate) fn table_position(ordinal: u32) -> usize {
    usize::try_from(ordinal).unwrap_or(usize::MAX)
}

/// The `u64` that a hashed or recorded length spells.
///
/// A `usize` is at most 64 bits wide on every target Rust supports, so no length saturates; `u64::MAX` stands in only
/// for a wider target, where no buffer reaches it.
pub(crate) fn recorded_length(length: usize) -> u64 {
    u64::try_from(length).unwrap_or(u64::MAX)
}

/// The `f64` nearest an integer literal's `magnitude`, ties to even, the same rounding an integer-to-float conversion
/// applies. Every `u128` magnitude is finite as an `f64`.
pub(crate) fn nearest_f64(magnitude: u128) -> f64 {
    // A string of decimal digits always parses, and Rust's parser rounds it to the nearest float, ties to even.
    magnitude.to_string().parse().unwrap_or(f64::INFINITY)
}

/// The `f32` nearest an integer literal's `magnitude`, ties to even, the same rounding an integer-to-float conversion
/// applies. A magnitude from `2^128 - 2^103` on, half an `f32` step past `f32::MAX`, rounds to infinity.
pub(crate) fn nearest_f32(magnitude: u128) -> f32 {
    // A string of decimal digits always parses; a value past the `f32` range parses as infinity.
    magnitude.to_string().parse().unwrap_or(f32::INFINITY)
}

#[cfg(test)]
mod tests {
    use super::{nearest_f32, nearest_f64, recorded_length, table_position};

    /// Every ordinal and length keeps its value as a table position and as a recorded length.
    #[test]
    fn positions_and_lengths_keep_their_value() {
        for (ordinal, position) in [(0, 0), (1, 1), (4_096, 4_096), (u32::MAX, 4_294_967_295)] {
            assert_eq!(table_position(ordinal), position);
            assert_eq!(recorded_length(position), u64::from(ordinal));
        }
    }

    /// Magnitudes a float holds exactly keep their value, and the rest round to nearest with ties to even.
    #[test]
    fn integer_magnitudes_round_to_the_nearest_float() {
        assert_eq!(nearest_f64(12_345), 12_345.0);
        assert_eq!(nearest_f64(9_007_199_254_740_993), 9_007_199_254_740_992.0);
        assert_eq!(nearest_f64(9_007_199_254_740_995), 9_007_199_254_740_996.0);
        assert_eq!(nearest_f64(u128::MAX), 2.0_f64.powi(128));
        assert_eq!(nearest_f32(16_777_217), 16_777_216.0);
        assert_eq!(nearest_f32(16_777_219), 16_777_220.0);
    }

    /// An `f32` reaches infinity exactly at the magnitude halfway between `f32::MAX` and `2^128`.
    #[test]
    fn f32_magnitudes_past_the_halfway_point_are_infinite() {
        let halfway = u128::MAX - (1 << 103) + 1;
        assert_eq!(nearest_f32(halfway - 1), f32::MAX);
        assert_eq!(nearest_f32(halfway), f32::INFINITY);
        assert_eq!(nearest_f32(u128::MAX), f32::INFINITY);
        assert!(nearest_f64(u128::MAX).is_finite());
    }
}
