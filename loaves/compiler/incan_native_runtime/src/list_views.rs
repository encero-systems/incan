//! Checked list selections that lend existing storage instead of copying selected elements.

use incan_lang::{errors::IncanError, indexing::normalize_slice_bounds};
use incan_std_primitives::collections::normalize_list_index;
use incan_std_primitives::errors::raise;

use crate::integer_helpers::int_length;
use crate::strings::optional_index;

/// A contiguous or strided selection whose elements remain owned by the original slice. Its normalized positions
/// stay inside that storage; neither construction nor observation requires `T: Clone` or allocates element storage.
pub struct ListSlice<'a, T> {
    values: &'a [T],
    start: i64,
    step: i64,
    count: i64,
}

impl<'a, T> ListSlice<'a, T> {
    /// The number of selected elements, computed from normalized bounds without traversing them.
    pub fn len(&self) -> i64 {
        self.count
    }

    /// Whether this selection has no elements.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Lend the selected element at an Incan index, including negative positions and the usual list bounds error.
    #[track_caller]
    pub fn get(&self, index: i64) -> &'a T {
        let length = usize::try_from(self.count).unwrap_or(usize::MAX);
        self.at(int_length(normalize_list_index(length, index)))
    }

    /// Walk each selected element once, lending it for the original storage's lifetime.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = &'a T> + DoubleEndedIterator + '_ {
        let length = usize::try_from(self.count).unwrap_or(usize::MAX);
        (0..length).map(|position| self.at(int_length(position)))
    }

    /// Move the small selection into a lazy cursor, retaining its original element loans and normalized bounds.
    pub fn into_iter(self) -> impl ExactSizeIterator<Item = &'a T> + DoubleEndedIterator + 'a {
        let length = usize::try_from(self.count).unwrap_or(usize::MAX);
        (0..length).map(move |position| self.at(int_length(position)))
    }

    /// Read a position already normalized against the selection's count. The count excludes the endpoint, so this
    /// multiplication and addition name an original in-bounds index even for a negative or minimum signed stride.
    fn at(&self, position: i64) -> &'a T {
        let index = self.start + position * self.step;
        &self.values[usize::try_from(index).unwrap_or(usize::MAX)]
    }
}

/// Borrow the same selection as `slice_list_view`, preserving independently omitted endpoints and its zero-step
/// ValueError. Normalization is shared with the owning slice operation; no element is cloned or moved.
#[track_caller]
pub fn borrow_list_slice<T>(
    values: &[T],
    has_start: bool,
    start: i64,
    has_end: bool,
    end: i64,
    has_step: bool,
    step: i64,
) -> ListSlice<'_, T> {
    let step = optional_index(has_step, step).unwrap_or(1);
    if step == 0 {
        raise(IncanError::slice_step_zero());
    }
    let (start, end) = normalize_slice_bounds(
        int_length(values.len()),
        optional_index(has_start, start),
        optional_index(has_end, end),
        step,
    );
    let distance = if step > 0 { end - start } else { start - end };
    let count = if distance <= 0 {
        0
    } else {
        // The quotient is at most the input length, including when `step` is i64::MIN.
        let distance = u64::try_from(distance - 1).unwrap_or_default();
        i64::try_from(distance / step.unsigned_abs() + 1).unwrap_or(i64::MAX)
    };
    ListSlice {
        values,
        start,
        step,
        count,
    }
}

/// Complete an immediate length observation while the shared input remains lent. Only a scalar escapes the
/// operation, so a caller may invoke it under a static guard without lending that guard to its result.
pub fn length_list_slice<T>(
    values: &[T],
    has_start: bool,
    start: i64,
    has_end: bool,
    end: i64,
    has_step: bool,
    step: i64,
) -> i64 {
    borrow_list_slice(values, has_start, start, has_end, end, has_step, step).len()
}
