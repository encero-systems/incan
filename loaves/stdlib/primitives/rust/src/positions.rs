//! The conversions between Incan's `int` and the `usize` lengths and positions of Rust collections and buffers.
//!
//! Incan counts and indexes with `int` (`i64`), while the collections, strings and byte buffers this facet implements
//! measure and index with `usize`. No buffer holds more than `isize::MAX` entries, which fits an `i64` on every
//! supported target, and a position past a target's `usize` names no entry; these two conversions own those bounds
//! once, so no length or index is cast with `as`.

/// Incan's `int` for an in-memory length, count or position.
///
/// The value is kept for every length a buffer can hold; a larger one, which no buffer reaches, saturates to
/// `i64::MAX` instead of wrapping to a negative `int`.
pub(crate) fn int_length(length: usize) -> i64 {
    i64::try_from(length).unwrap_or(i64::MAX)
}

/// The collection or buffer position that an Incan `int` names.
///
/// A negative `int`, or one past this target's `usize`, maps to `usize::MAX`, a position no collection holds: `get`
/// answers `None` and indexing reports it out of range, instead of wrapping or truncating onto an entry.
pub(crate) fn index_position(index: i64) -> usize {
    usize::try_from(index).unwrap_or(usize::MAX)
}

#[cfg(test)]
mod tests {
    use super::{index_position, int_length};

    /// Every position a collection holds keeps its value as an `int` and back as a position.
    #[test]
    fn positions_keep_their_value() {
        for (position, index) in [(0, 0), (1, 1), (4_096, 4_096), (4_294_967_295, 4_294_967_295)] {
            assert_eq!(int_length(position), index);
            assert_eq!(index_position(index), position);
        }
    }

    /// A negative `int` names no entry instead of wrapping onto the last positions of a collection.
    #[test]
    fn negative_ints_name_no_entry() {
        let items = [10, 20, 30];
        assert_eq!(index_position(-1), usize::MAX);
        assert_eq!(index_position(i64::MIN), usize::MAX);
        assert!(items.get(index_position(-1)).is_none());
    }

    /// A 64-bit length past `i64::MAX` saturates instead of wrapping to a negative `int`.
    #[cfg(target_pointer_width = "64")]
    #[test]
    fn lengths_past_the_int_range_saturate() {
        assert_eq!(int_length(usize::MAX), i64::MAX);
    }
}
