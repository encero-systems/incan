//! The `i64` in which the compiler's record contracts count lengths, sizes and ranks.
//!
//! The Incan record models spell every length, byte limit and rank as an `int` (`i64`), while the Rust buffers and
//! tables that hold a record measure theirs in `usize`. No in-memory length passes `isize::MAX`, which fits an `i64` on
//! every supported target, so this one conversion owns that bound instead of an `as` cast at each comparison.

/// The record contracts' `i64` count of an in-memory length, size or position.
///
/// The value is kept for every length a buffer can hold; a larger one, which no buffer reaches, saturates to
/// `i64::MAX`, which still exceeds every byte limit, instead of wrapping to a negative length that would pass one.
pub fn record_length(length: usize) -> i64 {
    i64::try_from(length).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::record_length;

    /// Every length a buffer holds keeps its value as a record count.
    #[test]
    fn lengths_keep_their_value() {
        for (length, count) in [(0, 0), (1, 1), (67_108_864, 67_108_864), (4_294_967_295, 4_294_967_295)] {
            assert_eq!(record_length(length), count);
        }
    }

    /// A 64-bit length past `i64::MAX` saturates instead of wrapping to a negative count.
    #[cfg(target_pointer_width = "64")]
    #[test]
    fn lengths_past_the_record_range_saturate() {
        assert_eq!(record_length(usize::MAX), i64::MAX);
    }
}
