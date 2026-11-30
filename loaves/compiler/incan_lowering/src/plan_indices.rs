//! The conversions between Lowering's `usize` positions and lengths and the fixed-width integers a plan records.
//!
//! A plan spells every local, block, field slot, variant, declaration, static slot and source offset as an `i64`, while
//! Lowering holds the entries those indices name in Rust vectors and source texts, which a `usize` indexes. Every index
//! Lowering writes is a position it took from one of those vectors or texts, so it is never negative, and no vector or
//! text holds more than `isize::MAX` entries, so every position fits an `i64`. These two conversions own that bound
//! once, so no index is cast with `as`: a value outside the other type's range, which Lowering does not produce,
//! becomes an index no table holds instead of wrapping or truncating onto an entry that one does. A third conversion
//! owns the `u64` lengths that page sizes, product digests and file offsets record.

/// The plan's `i64` index of an in-memory position, length or byte offset.
///
/// A position is at most `isize::MAX`, which fits an `i64` on every supported target. A larger value, which no vector
/// or text can hold, saturates to `i64::MAX`, an index no plan table reaches, instead of wrapping to a negative index.
pub(crate) fn plan_index(position: usize) -> i64 {
    i64::try_from(position).unwrap_or(i64::MAX)
}

/// The position in Lowering's table that a plan index names.
///
/// A negative index, or one past the target's `usize` range, maps to `usize::MAX`, a position no table holds: indexing
/// with it reports an out-of-range index and `get` answers `None`, instead of wrapping or truncating onto an entry.
pub(crate) fn table_position(index: i64) -> usize {
    usize::try_from(index).unwrap_or(usize::MAX)
}

/// The `u64` length of an in-memory buffer, text or list, as a page size, a product digest or a file offset records it.
///
/// A `usize` is at most 64 bits wide on every target Rust supports, so no length saturates; `u64::MAX` stands in only
/// for a wider target, where no buffer reaches it.
pub(crate) fn recorded_length(length: usize) -> u64 {
    u64::try_from(length).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::{plan_index, recorded_length, table_position};

    /// Every position a table holds keeps its value as a plan index, back as a position and as a recorded length.
    #[test]
    fn positions_keep_their_value() {
        for (position, index) in [(0, 0), (1, 1), (4_096, 4_096), (4_294_967_295, 4_294_967_295)] {
            assert_eq!(plan_index(position), index);
            assert_eq!(table_position(index), position);
            assert_eq!(recorded_length(position), index.unsigned_abs());
        }
    }

    /// A negative plan index names no entry instead of wrapping onto the last positions of a table.
    #[test]
    fn negative_plan_indices_name_no_entry() {
        let table = [10, 20, 30];
        assert_eq!(table_position(-1), usize::MAX);
        assert_eq!(table_position(i64::MIN), usize::MAX);
        assert!(table.get(table_position(-1)).is_none());
    }

    /// A 64-bit position past `i64::MAX` saturates instead of wrapping to a negative plan index.
    #[cfg(target_pointer_width = "64")]
    #[test]
    fn positions_past_the_plan_range_saturate() {
        assert_eq!(plan_index(usize::MAX), i64::MAX);
    }
}
