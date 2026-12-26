//! Immediate loop adapters retain references to their guarded sources rather than cloning stored elements.

use crate::integer_helpers::int_length;
use incan_std_primitives::collections::normalize_list_index;

/// A whole enumeration pair carries its scalar index and a loan of the original element.
pub struct EnumeratedListView<'a, T> {
    values: &'a [T],
}

impl<'a, T> EnumeratedListView<'a, T> {
    /// The source length, without traversing its elements.
    pub fn len(&self) -> i64 {
        int_length(self.values.len())
    }

    /// Lend the element at the normalized source position alongside its enumeration index.
    pub fn get(&self, index: i64) -> (i64, &'a T) {
        let position = normalize_list_index(self.values.len(), index);
        (int_length(position), &self.values[position])
    }

    /// Move this view into a lazy cursor while preserving its original element loans.
    pub fn into_iter(self) -> impl Iterator<Item = (i64, &'a T)> + 'a {
        self.values
            .iter()
            .enumerate()
            .map(|(index, item)| (int_length(index), item))
    }
}

/// A whole zip pair borrows both independently guarded sources and stops at the shorter one.
pub struct ZippedListView<'a, T, U> {
    left: &'a [T],
    right: &'a [U],
}

impl<'a, T, U> ZippedListView<'a, T, U> {
    /// The number of pairs, without traversing either source.
    pub fn len(&self) -> i64 {
        int_length(self.left.len().min(self.right.len()))
    }

    /// Lend both elements at the checked common position.
    pub fn get(&self, index: i64) -> (&'a T, &'a U) {
        let position = normalize_list_index(self.left.len().min(self.right.len()), index);
        (&self.left[position], &self.right[position])
    }

    /// Move this view into a lazy cursor that stops at the shorter borrowed source.
    pub fn into_iter(self) -> impl Iterator<Item = (&'a T, &'a U)> + 'a {
        self.left.iter().zip(self.right)
    }
}

/// Sorting retains one pointer per element in sorted order; the original payloads remain in guarded storage.
pub struct SortedListView<'a, T> {
    values: Vec<&'a T>,
}

impl<'a, T> SortedListView<'a, T> {
    /// Move the sorted pointer order into a lazy cursor without copying a payload.
    pub fn into_iter(self) -> std::vec::IntoIter<&'a T> {
        self.values.into_iter()
    }
    /// The sorted selection's length, without traversing its elements.
    pub fn len(&self) -> i64 {
        int_length(self.values.len())
    }

    /// Lend the selected payload, preserving its original source lifetime.
    pub fn get(&self, index: i64) -> &'a T {
        self.values[normalize_list_index(self.values.len(), index)]
    }
}

/// Build an enumeration view without allocating or cloning an element.
pub fn enumerate_list_view<T>(values: &[T]) -> EnumeratedListView<'_, T> {
    EnumeratedListView { values }
}

/// Build a zip view without allocating or cloning either source's elements.
pub fn zip_list_view<'a, T, U>(left: &'a [T], right: &'a [U]) -> ZippedListView<'a, T, U> {
    ZippedListView { left, right }
}

/// Sort only references, with the same stable `Ord` ordering as the owned list sort and no Clone bound.
pub fn sorted_list_view<T: Ord>(values: &[T]) -> SortedListView<'_, T> {
    let mut values: Vec<_> = values.iter().collect();
    values.sort();
    SortedListView { values }
}
