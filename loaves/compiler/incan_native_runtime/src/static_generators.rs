//! Lazy static sources retain the same whole-loop lease; checked read-only items remain lent in place.
//!
//! The erased Generator ABI cannot express source lifetimes (#2426). These internal carriers are admitted only
//! after the compiler proves the complete reader stays local and cannot write its source or suspend.
//! Owned-item walks instead use a lifetime-generic strategy, so their public Rust callers need no compiler proof.

// The only exception to the crate-wide deny: the documented, checked source-loan ABI below.
#![allow(unsafe_code)]

use crate::static_loans::StaticReadGuard;
use incan_std_primitives::iter::{Generator, OwnedSourceWalk, retain_source_owned};
use std::collections::{HashMap, HashSet};

/// Lend list elements without a Clone bound or a collection snapshot.
///
/// # Safety
///
/// No yielded reference, including a reference inside a tuple or an adapter, may be used after the returned cursor
/// is dropped or exhausted. The retained guard protects the source only until then. Generated callers discharge
/// this duty with the loop ownership proof: an item that outlives its cursor is refused or copied before lowering.
///
/// ```compile_fail,E0133
/// use incan_native_runtime::{static_list_items, static_loop_guard};
/// use std::sync::{LazyLock, RwLock};
/// static VALUES: LazyLock<RwLock<Vec<String>>> = LazyLock::new(|| RwLock::new(vec!["x".into()]));
/// let escaped = {
///     let mut cursor = static_list_items(static_loop_guard(&VALUES, "VALUES"));
///     cursor.poll()
/// };
/// let _ = escaped.map(String::len);
/// ```
pub unsafe fn static_list_items<T: 'static>(guard: StaticReadGuard<Vec<T>>) -> Generator<&'static T> {
    // SAFETY: the caller enforces the yielded-item loan; this closure retains no source reference outside the iterator.
    unsafe { incan_std_primitives::iter::retain_source(guard, |source| source.iter()) }
}

/// Copy a scalar list item, leaving the collection where it is.
pub fn static_list_copied<T: Copy + 'static>(guard: StaticReadGuard<Vec<T>>) -> Generator<T> {
    retain_source_owned::<_, ListCopied>(guard)
}

/// Lend dictionary keys in the dictionary's own iteration order without copying keys or values.
///
/// # Safety
///
/// No yielded reference, including a reference inside a tuple or an adapter, may be used after the returned cursor
/// is dropped or exhausted. The retained guard protects the source only until then. Generated callers discharge
/// this duty with the loop ownership proof: an item that outlives its cursor is refused or copied before lowering.
pub unsafe fn static_dict_items<K: 'static, V: 'static>(
    guard: StaticReadGuard<HashMap<K, V>>,
) -> Generator<&'static K> {
    // SAFETY: the caller enforces the yielded-item loan; this closure retains no source reference outside the iterator.
    unsafe { incan_std_primitives::iter::retain_source(guard, |source| source.keys()) }
}

/// Copy scalar dictionary keys under their retained source lease.
pub fn static_dict_copied<K: Copy + 'static, V: 'static>(guard: StaticReadGuard<HashMap<K, V>>) -> Generator<K> {
    retain_source_owned::<_, DictCopied>(guard)
}

/// Lend set elements under the same retained source lease.
///
/// # Safety
///
/// No yielded reference, including a reference inside a tuple or an adapter, may be used after the returned cursor
/// is dropped or exhausted. The retained guard protects the source only until then. Generated callers discharge
/// this duty with the loop ownership proof: an item that outlives its cursor is refused or copied before lowering.
pub unsafe fn static_set_items<T: 'static>(guard: StaticReadGuard<HashSet<T>>) -> Generator<&'static T> {
    // SAFETY: the caller enforces the yielded-item loan; this closure retains no source reference outside the iterator.
    unsafe { incan_std_primitives::iter::retain_source(guard, |source| source.iter()) }
}

/// Copy scalar set elements under their retained source lease.
pub fn static_set_copied<T: Copy + 'static>(guard: StaticReadGuard<HashSet<T>>) -> Generator<T> {
    retain_source_owned::<_, SetCopied>(guard)
}

/// Decode text characters lazily. A character is a newly produced string, rather than a stored String item.
pub fn static_text_items(guard: StaticReadGuard<String>) -> Generator<String> {
    retain_source_owned::<_, TextCharacters>(guard)
}

/// Keep normalized slice selection under the same retained static guard, lending each selected payload in place.
///
/// # Safety
///
/// No yielded reference, including a reference inside a tuple or an adapter, may be used after the returned cursor
/// is dropped or exhausted. The retained guard protects the source only until then. Generated callers discharge
/// this duty with the loop ownership proof: an item that outlives its cursor is refused or copied before lowering.
pub unsafe fn static_slice_items<T: 'static>(
    guard: StaticReadGuard<Vec<T>>,
    has_start: bool,
    start: i64,
    has_end: bool,
    end: i64,
    has_step: bool,
    step: i64,
) -> Generator<&'static T> {
    // SAFETY: the caller enforces the yielded-item loan; this closure retains no source reference outside the iterator.
    unsafe {
        incan_std_primitives::iter::retain_source((guard, has_start, start, has_end, end, has_step, step), |source| {
            crate::borrow_list_slice(&source.0, source.1, source.2, source.3, source.4, source.5, source.6).into_iter()
        })
    }
}

/// Copy a scalar selected by the same normalized static slice view.
pub fn static_slice_copied<T: Copy + 'static>(
    guard: StaticReadGuard<Vec<T>>,
    has_start: bool,
    start: i64,
    has_end: bool,
    end: i64,
    has_step: bool,
    step: i64,
) -> Generator<T> {
    retain_source_owned::<_, SliceCopied>((guard, has_start, start, has_end, end, has_step, step))
}

/// Lend dictionary values without materializing a values list.
///
/// # Safety
///
/// No yielded reference, including a reference inside a tuple or an adapter, may be used after the returned cursor
/// is dropped or exhausted. The retained guard protects the source only until then. Generated callers discharge
/// this duty with the loop ownership proof: an item that outlives its cursor is refused or copied before lowering.
pub unsafe fn static_values_items<K: 'static, V: 'static>(
    guard: StaticReadGuard<HashMap<K, V>>,
) -> Generator<&'static V> {
    // SAFETY: the caller enforces the yielded-item loan; this closure retains no source reference outside the iterator.
    unsafe { incan_std_primitives::iter::retain_source(guard, |source| source.values()) }
}

/// Copy scalar dictionary values without materializing a values list.
pub fn static_values_copied<K: 'static, V: Copy + 'static>(guard: StaticReadGuard<HashMap<K, V>>) -> Generator<V> {
    retain_source_owned::<_, ValuesCopied>(guard)
}

/// Enumerate original list items through the existing guarded loop view.
///
/// # Safety
///
/// No yielded reference, including a reference inside a tuple or an adapter, may be used after the returned cursor
/// is dropped or exhausted. The retained guard protects the source only until then. Generated callers discharge
/// this duty with the loop ownership proof: an item that outlives its cursor is refused or copied before lowering.
pub unsafe fn static_enumerate_items<T: 'static>(guard: StaticReadGuard<Vec<T>>) -> Generator<(i64, &'static T)> {
    // SAFETY: the caller enforces the yielded-item loan; this closure retains no source reference outside the iterator.
    unsafe { incan_std_primitives::iter::retain_source(guard, |source| crate::enumerate_list_view(source).into_iter()) }
}

/// Zip original list items while retaining both existing static leases.
///
/// # Safety
///
/// No yielded reference, including a reference inside a tuple or an adapter, may be used after the returned cursor
/// is dropped or exhausted. The retained guard protects the source only until then. Generated callers discharge
/// this duty with the loop ownership proof: an item that outlives its cursor is refused or copied before lowering.
pub unsafe fn static_zip_items<T: 'static, U: 'static>(
    left: StaticReadGuard<Vec<T>>,
    right: StaticReadGuard<Vec<U>>,
) -> Generator<(&'static T, &'static U)> {
    // SAFETY: the caller enforces the yielded-item loan; this closure retains no source reference outside the iterator.
    unsafe {
        incan_std_primitives::iter::retain_source((left, right), |source| {
            crate::zip_list_view(&source.0, &source.1).into_iter()
        })
    }
}

/// Sort only original-item pointers through the existing guarded loop view.
///
/// # Safety
///
/// No yielded reference, including a reference inside a tuple or an adapter, may be used after the returned cursor
/// is dropped or exhausted. The retained guard protects the source only until then. Generated callers discharge
/// this duty with the loop ownership proof: an item that outlives its cursor is refused or copied before lowering.
pub unsafe fn static_sorted_items<T: Ord + 'static>(guard: StaticReadGuard<Vec<T>>) -> Generator<&'static T> {
    // SAFETY: the caller enforces the yielded-item loan; this closure retains no source reference outside the iterator.
    unsafe { incan_std_primitives::iter::retain_source(guard, |source| crate::sorted_list_view(source).into_iter()) }
}

/// Copy a scalar selected by the same sorted pointer view.
pub fn static_sorted_copied<T: Ord + Copy + 'static>(guard: StaticReadGuard<Vec<T>>) -> Generator<T> {
    retain_source_owned::<_, SortedCopied>(guard)
}

/// Copy list elements while borrowing their retained guard only for the iterator's own lifetime.
struct ListCopied;
impl<T: Copy + 'static> OwnedSourceWalk<StaticReadGuard<Vec<T>>> for ListCopied {
    type Item = T;
    /// Walk the original list, copying only the selected item.
    fn walk(source: &StaticReadGuard<Vec<T>>) -> impl Iterator<Item = T> + '_ {
        source.iter().copied()
    }
}

/// Copy dictionary keys without retaining a source borrow in the item type.
struct DictCopied;
impl<K: Copy + 'static, V: 'static> OwnedSourceWalk<StaticReadGuard<HashMap<K, V>>> for DictCopied {
    type Item = K;
    /// Walk the dictionary's own key order.
    fn walk(source: &StaticReadGuard<HashMap<K, V>>) -> impl Iterator<Item = K> + '_ {
        source.keys().copied()
    }
}

/// Copy set elements without a collection snapshot.
struct SetCopied;
impl<T: Copy + 'static> OwnedSourceWalk<StaticReadGuard<HashSet<T>>> for SetCopied {
    type Item = T;
    /// Walk the set's own order.
    fn walk(source: &StaticReadGuard<HashSet<T>>) -> impl Iterator<Item = T> + '_ {
        source.iter().copied()
    }
}

/// Decode independent strings while the source text stays guarded.
struct TextCharacters;
impl OwnedSourceWalk<StaticReadGuard<String>> for TextCharacters {
    type Item = String;
    /// Allocate the same one-character string as the ordinary text walk.
    fn walk(source: &StaticReadGuard<String>) -> impl Iterator<Item = String> + '_ {
        source.chars().map(String::from)
    }
}

/// The existing slice bounds travel with the source guard, not with a captured static reference.
type SliceSource<T> = (StaticReadGuard<Vec<T>>, bool, i64, bool, i64, bool, i64);

/// Copy a normalized slice's selected elements.
struct SliceCopied;
impl<T: Copy + 'static> OwnedSourceWalk<SliceSource<T>> for SliceCopied {
    type Item = T;
    /// Normalize once, then lazily copy each selected element.
    fn walk(source: &SliceSource<T>) -> impl Iterator<Item = T> + '_ {
        crate::borrow_list_slice(&source.0, source.1, source.2, source.3, source.4, source.5, source.6)
            .into_iter()
            .copied()
    }
}

/// Copy dictionary values without materializing a values list.
struct ValuesCopied;
impl<K: 'static, V: Copy + 'static> OwnedSourceWalk<StaticReadGuard<HashMap<K, V>>> for ValuesCopied {
    type Item = V;
    /// Walk values in the original dictionary's order.
    fn walk(source: &StaticReadGuard<HashMap<K, V>>) -> impl Iterator<Item = V> + '_ {
        source.values().copied()
    }
}

/// Sort the existing pointer selection and copy each selected scalar.
struct SortedCopied;
impl<T: Ord + Copy + 'static> OwnedSourceWalk<StaticReadGuard<Vec<T>>> for SortedCopied {
    type Item = T;
    /// Retain the same sorted pointer vector as the borrowed walk.
    fn walk(source: &StaticReadGuard<Vec<T>>) -> impl Iterator<Item = T> + '_ {
        crate::sorted_list_view(source).into_iter().copied()
    }
}

#[cfg(test)]
mod tests {
    use super::{static_list_copied, static_list_items, static_text_items};
    use crate::{static_cell_read, static_loop_guard};
    use std::sync::{LazyLock, RwLock};

    /// Non-Clone payloads are lent by address; early drop, exhaustion and unwind release the same static lease.
    #[test]
    fn static_generators_lend_and_release() -> Result<(), Box<dyn std::error::Error>> {
        // ---- Borrowed items stay within the unsafe caller's source loan ----
        struct NoCopy(i64);
        static VALUES: LazyLock<RwLock<Vec<NoCopy>>> = LazyLock::new(|| RwLock::new(vec![NoCopy(7)]));
        static TEXT: LazyLock<RwLock<String>> = LazyLock::new(|| RwLock::new("ab".into()));
        // SAFETY: the lent item is used only while this cursor is live and before exhaustion.
        let mut values = unsafe { static_list_items(static_loop_guard(&VALUES, "VALUES")) };
        let value = values.poll().ok_or("static generator ended before its first item")?;
        assert_eq!(value.0, 7);
        assert!(std::ptr::eq(value, &static_cell_read(&VALUES, "VALUES")[0]));
        assert!(VALUES.try_write().is_err());
        drop(values);
        assert!(VALUES.try_write().is_ok());
        // SAFETY: the lent item is used only while this cursor is live and before exhaustion.
        let mut values = unsafe { static_list_items(static_loop_guard(&VALUES, "VALUES")) };
        assert!(values.poll().is_some());
        assert!(values.poll().is_none());
        assert!(VALUES.try_write().is_ok(), "exhaustion releases a still-named cursor");
        assert!(
            values.poll().is_none(),
            "an exhausted cursor never reads released storage"
        );
        let result = std::panic::catch_unwind(|| {
            // SAFETY: no item escapes this unwinding scope.
            let _values = unsafe { static_list_items(static_loop_guard(&VALUES, "VALUES")) };
            std::panic::resume_unwind(Box::new("expected unwind"));
        });
        assert!(result.is_err());
        assert!(VALUES.try_write().is_ok());
        // ---- Owned items remain usable after the lease ends ----
        let mut text = static_text_items(static_loop_guard(&TEXT, "TEXT"));
        let first = text.poll().ok_or("text cursor ended early")?;
        assert!(TEXT.try_write().is_err());
        drop(text);
        assert!(TEXT.try_write().is_ok());
        assert_eq!(first, "a", "owned items remain valid after early drop");
        let mut text = static_text_items(static_loop_guard(&TEXT, "TEXT"));
        let first = text.poll().ok_or("text cursor ended early")?;
        assert_eq!(text.poll().as_deref(), Some("b"));
        assert!(text.poll().is_none());
        assert!(TEXT.try_write().is_ok());
        assert_eq!(first, "a", "owned items remain valid after exhaustion");
        assert!(text.poll().is_none());
        static SCALARS: LazyLock<RwLock<Vec<i64>>> = LazyLock::new(|| RwLock::new(vec![3, 5]));
        let mut copied = static_list_copied(static_loop_guard(&SCALARS, "SCALARS"));
        assert_eq!(copied.poll(), Some(3));
        drop(copied);
        assert!(SCALARS.try_write().is_ok());
        let copied = static_list_copied(static_loop_guard(&SCALARS, "SCALARS")).collect();
        assert_eq!(copied, [3, 5]);
        assert!(SCALARS.try_write().is_ok());
        // ---- Every owned strategy uses the same source and independent item contract ----
        let sliced =
            super::static_slice_copied(static_loop_guard(&SCALARS, "SCALARS"), true, 1, false, 0, false, 0).collect();
        assert_eq!(sliced, [5]);
        assert_eq!(
            super::static_sorted_copied(static_loop_guard(&SCALARS, "SCALARS")).collect(),
            [3, 5]
        );
        static DICT: LazyLock<RwLock<std::collections::HashMap<i64, i64>>> =
            LazyLock::new(|| RwLock::new(std::collections::HashMap::from([(7, 9)])));
        assert_eq!(
            super::static_dict_copied(static_loop_guard(&DICT, "DICT")).collect(),
            [7]
        );
        assert_eq!(
            super::static_values_copied(static_loop_guard(&DICT, "DICT")).collect(),
            [9]
        );
        assert!(DICT.try_write().is_ok());
        static SET: LazyLock<RwLock<std::collections::HashSet<i64>>> =
            LazyLock::new(|| RwLock::new(std::collections::HashSet::from([11])));
        assert_eq!(super::static_set_copied(static_loop_guard(&SET, "SET")).collect(), [11]);
        assert!(SET.try_write().is_ok());
        let text = static_text_items(static_loop_guard(&TEXT, "TEXT")).collect();
        assert_eq!(text, ["a", "b"]);
        assert!(TEXT.try_write().is_ok());
        Ok(())
    }
}
