//! List operations over the `Vec` representation, with Python indexing and the legacy runtime errors.

use std::cmp::Ordering;

use incan_std_primitives::collections::__private::list_pop;
use incan_std_primitives::collections::{
    list_concat, list_extend, list_get, list_get_mut, list_remove, list_repeat, list_slice, normalize_list_index,
};

use crate::integer_helpers::int_length;
use crate::strings::optional_index;

/// Compare elements without cloning either list.
pub fn equal_list<T: PartialEq>(left: &Vec<T>, right: &Vec<T>) -> bool {
    left == right
}

/// Borrowed list inequality.
pub fn unequal_list<T: PartialEq>(left: &Vec<T>, right: &Vec<T>) -> bool {
    left != right
}

/// Allocate empty list storage.
pub fn empty_list<T>() -> Vec<T> {
    Vec::new()
}

/// Drop every element while retaining the list's storage.
pub fn clear_list<T>(values: &mut Vec<T>) {
    values.clear();
}

/// Append to the caller's list storage.
pub fn append_list<T>(values: &mut Vec<T>, value: T) {
    values.push(value);
}

/// The list's length.
pub fn length_list<T>(values: &Vec<T>) -> i64 {
    int_length(values.len())
}

/// Read a copy of an element with signed indices and report a bounds failure at the authored read.
#[track_caller]
pub fn get_list<T: Clone>(values: &Vec<T>, index: i64) -> T {
    list_get(values, index).clone()
}

/// Borrow an element in place through the negative-index and bounds checks.
pub fn borrow_list_mut<T>(values: &mut Vec<T>, index: i64) -> &mut T {
    list_get_mut(values, index)
}

/// Reborrow what an exclusive reference stored as a list element borrows (`&mut *values[index]`), through the
/// negative-index and bounds checks.
pub fn reborrow_list_mut<'a, T>(values: &'a mut Vec<&mut T>, index: i64) -> &'a mut T {
    &mut **list_get_mut(values, index)
}

/// Replace an element through a mutable list borrow.
pub fn set_list<T>(values: &mut Vec<T>, index: i64, value: T) {
    *list_get_mut(values, index) = value;
}

/// Duplicate a list for a value-preserving read.
pub fn clone_list<T: Clone>(values: &Vec<T>) -> Vec<T> {
    values.clone()
}

/// Append a copy of the other list's elements.
pub fn extend_list<T: Clone>(values: &mut Vec<T>, other: &Vec<T>) {
    list_extend(values, other);
}

/// Move every element of an owned list onto the end of another, in order, copying none.
pub fn move_into_list<T>(values: &mut Vec<T>, mut other: Vec<T>) {
    values.append(&mut other);
}

/// Remove the last element, or raise the empty-list error.
pub fn pop_list<T>(values: &mut Vec<T>) -> T {
    list_pop(values)
}

/// Remove one element with Python index normalization.
pub fn remove_list<T>(values: &mut Vec<T>, index: i64) {
    list_remove(values, index);
}

/// Swap two elements through the canonical index normalization and bounds errors.
pub fn swap_list<T>(values: &mut Vec<T>, left: i64, right: i64) {
    let size = values.len();
    let left_index = normalize_list_index(size, left);
    let right_index = normalize_list_index(size, right);
    values.swap(left_index, right_index);
}

/// Concatenate borrowed lists.
pub fn concat_list<T: Clone>(left: &Vec<T>, right: &Vec<T>) -> Vec<T> {
    list_concat(left, right)
}

/// Join two byte slices into one new buffer, allocated once at the joined length; `left` comes first.
///
/// Owned and frozen bytes are both lent as slices, so one join serves every combination of the two.
pub fn concat_bytes(left: &[u8], right: &[u8]) -> Vec<u8> {
    list_concat(left, right)
}

/// Whether `needle` occurs in `haystack` as one contiguous run of bytes; the empty needle occurs in every haystack.
///
/// Both are read in place and nothing is allocated: each candidate start is found by its first byte, and only there
/// is the rest of the needle compared.
pub fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    let Some((first, rest)) = needle.split_first() else {
        return true;
    };
    let Some(last_start) = haystack.len().checked_sub(needle.len()) else {
        return false;
    };
    haystack[..=last_start]
        .iter()
        .enumerate()
        .any(|(start, byte)| byte == first && haystack[start + 1..start + needle.len()] == *rest)
}

/// Whether `needle` does not occur in `haystack`: the negation of [`contains_bytes`], for `not in`.
pub fn not_contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !contains_bytes(haystack, needle)
}

/// `count` clones of an owned value, refusing a negative count as the legacy helper does.
pub fn repeat_list<T: Clone>(value: T, count: i64) -> Vec<T> {
    list_repeat(value, count)
}

/// A stably sorted fresh snapshot.
pub fn sorted_list<T: Clone + Ord>(values: &Vec<T>) -> Vec<T> {
    let mut owned = values.clone();
    owned.sort();
    owned
}

/// A stably sorted float snapshot, treating an unordered pair as equal.
pub fn sorted_float(values: &Vec<f64>) -> Vec<f64> {
    let mut owned = values.clone();
    owned.sort_by(|left, right| left.partial_cmp(right).unwrap_or(Ordering::Equal));
    owned
}

/// Copy a slice with the legacy bounds, steps and errors, retaining omitted endpoints.
pub fn slice_list<T: Clone>(
    values: &Vec<T>,
    has_start: bool,
    start: i64,
    has_end: bool,
    end: i64,
    has_step: bool,
    step: i64,
) -> Vec<T> {
    slice_list_view(values, has_start, start, has_end, end, has_step, step)
}

/// Copy only the selected elements of a shared list view into a fresh list, with the bounds, steps and errors of
/// [`slice_list`]. Read-only list parameters can pass their caller's elements directly to this helper.
pub fn slice_list_view<T: Clone>(
    values: &[T],
    has_start: bool,
    start: i64,
    has_end: bool,
    end: i64,
    has_step: bool,
    step: i64,
) -> Vec<T> {
    list_slice(
        values,
        optional_index(has_start, start),
        optional_index(has_end, end),
        optional_index(has_step, step),
    )
}
