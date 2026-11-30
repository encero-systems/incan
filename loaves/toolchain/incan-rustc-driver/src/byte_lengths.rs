//! The `u64` form of the in-memory lengths the driver compares with file sizes, byte limits and page totals.
//!
//! Files and pages measure their sizes in `u64`, while the buffers that hold them measure theirs in `usize`. A `usize`
//! is at most 64 bits wide on every target Rust supports, so the conversion keeps every length; this one helper owns
//! that bound instead of an `as` cast at each comparison.

/// The `u64` byte count of an in-memory buffer, text or table of `length` entries.
///
/// No length saturates on a supported target; `u64::MAX` stands in only for a wider one, where it still exceeds every
/// byte limit instead of wrapping below it.
pub(crate) fn recorded_length(length: usize) -> u64 {
    u64::try_from(length).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::recorded_length;

    /// Every length keeps its value as a `u64`.
    #[test]
    fn lengths_keep_their_value() {
        for (length, recorded) in [(0, 0), (1, 1), (65_536, 65_536), (4_294_967_295, 4_294_967_295)] {
            assert_eq!(recorded_length(length), recorded);
        }
    }
}
