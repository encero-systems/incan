//! Lazy static sources retain the same whole-loop lease; checked read-only items remain lent in place.
//!
//! The erased Generator ABI cannot express source lifetimes (#2426). These internal carriers are admitted only
//! after the compiler proves the complete reader stays local and cannot write its source or suspend.

use crate::static_loans::StaticReadGuard;
use incan_std_primitives::iter::Generator;
use std::collections::{HashMap, HashSet};

/// Lend list elements without a Clone bound or a collection snapshot.
pub fn static_list_items<T: 'static>(guard: StaticReadGuard<Vec<T>>) -> Generator<&'static T> {
    incan_std_primitives::iter::retain_source(guard, |source| source.iter())
}

/// Copy a scalar list item, leaving the collection where it is.
pub fn static_list_copied<T: Copy + 'static>(guard: StaticReadGuard<Vec<T>>) -> Generator<T> {
    incan_std_primitives::iter::retain_source(guard, |source| source.iter().copied())
}

/// Lend dictionary keys in the dictionary's own iteration order without copying keys or values.
pub fn static_dict_items<K: 'static, V: 'static>(guard: StaticReadGuard<HashMap<K, V>>) -> Generator<&'static K> {
    incan_std_primitives::iter::retain_source(guard, |source| source.keys())
}

/// Copy scalar dictionary keys under their retained source lease.
pub fn static_dict_copied<K: Copy + 'static, V: 'static>(guard: StaticReadGuard<HashMap<K, V>>) -> Generator<K> {
    incan_std_primitives::iter::retain_source(guard, |source| source.keys().copied())
}

/// Lend set elements under the same retained source lease.
pub fn static_set_items<T: 'static>(guard: StaticReadGuard<HashSet<T>>) -> Generator<&'static T> {
    incan_std_primitives::iter::retain_source(guard, |source| source.iter())
}

/// Copy scalar set elements under their retained source lease.
pub fn static_set_copied<T: Copy + 'static>(guard: StaticReadGuard<HashSet<T>>) -> Generator<T> {
    incan_std_primitives::iter::retain_source(guard, |source| source.iter().copied())
}

/// Decode text characters lazily. A character is a newly produced string, rather than a stored String item.
pub fn static_text_items(guard: StaticReadGuard<String>) -> Generator<String> {
    incan_std_primitives::iter::retain_source(guard, |source| source.chars().map(String::from))
}

/// Keep normalized slice selection under the same retained static guard, lending each selected payload in place.
pub fn static_slice_items<T: 'static>(
    guard: StaticReadGuard<Vec<T>>,
    has_start: bool,
    start: i64,
    has_end: bool,
    end: i64,
    has_step: bool,
    step: i64,
) -> Generator<&'static T> {
    incan_std_primitives::iter::retain_source((guard, has_start, start, has_end, end, has_step, step), |source| {
        crate::borrow_list_slice(&source.0, source.1, source.2, source.3, source.4, source.5, source.6).into_iter()
    })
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
    incan_std_primitives::iter::retain_source((guard, has_start, start, has_end, end, has_step, step), |source| {
        crate::borrow_list_slice(&source.0, source.1, source.2, source.3, source.4, source.5, source.6)
            .into_iter()
            .copied()
    })
}

/// Lend dictionary values without materializing a values list.
pub fn static_values_items<K: 'static, V: 'static>(guard: StaticReadGuard<HashMap<K, V>>) -> Generator<&'static V> {
    incan_std_primitives::iter::retain_source(guard, |source| source.values())
}

/// Copy scalar dictionary values without materializing a values list.
pub fn static_values_copied<K: 'static, V: Copy + 'static>(guard: StaticReadGuard<HashMap<K, V>>) -> Generator<V> {
    incan_std_primitives::iter::retain_source(guard, |source| source.values().copied())
}

/// Enumerate original list items through the existing guarded loop view.
pub fn static_enumerate_items<T: 'static>(guard: StaticReadGuard<Vec<T>>) -> Generator<(i64, &'static T)> {
    incan_std_primitives::iter::retain_source(guard, |source| crate::enumerate_list_view(source).into_iter())
}

/// Zip original list items while retaining both existing static leases.
pub fn static_zip_items<T: 'static, U: 'static>(
    left: StaticReadGuard<Vec<T>>,
    right: StaticReadGuard<Vec<U>>,
) -> Generator<(&'static T, &'static U)> {
    incan_std_primitives::iter::retain_source((left, right), |source| {
        crate::zip_list_view(&source.0, &source.1).into_iter()
    })
}

/// Sort only original-item pointers through the existing guarded loop view.
pub fn static_sorted_items<T: Ord + 'static>(guard: StaticReadGuard<Vec<T>>) -> Generator<&'static T> {
    incan_std_primitives::iter::retain_source(guard, |source| crate::sorted_list_view(source).into_iter())
}

/// Copy a scalar selected by the same sorted pointer view.
pub fn static_sorted_copied<T: Ord + Copy + 'static>(guard: StaticReadGuard<Vec<T>>) -> Generator<T> {
    incan_std_primitives::iter::retain_source(guard, |source| crate::sorted_list_view(source).into_iter().copied())
}

#[cfg(test)]
mod tests {
    use super::{static_list_items, static_text_items};
    use crate::{static_cell_read, static_loop_guard};
    use std::sync::{LazyLock, RwLock};

    /// Non-Clone payloads are lent by address; early drop, exhaustion and unwind release the same static lease.
    #[test]
    fn static_generators_lend_and_release() -> Result<(), Box<dyn std::error::Error>> {
        struct NoCopy(i64);
        static VALUES: LazyLock<RwLock<Vec<NoCopy>>> = LazyLock::new(|| RwLock::new(vec![NoCopy(7)]));
        static TEXT: LazyLock<RwLock<String>> = LazyLock::new(|| RwLock::new("ab".into()));
        let mut values = static_list_items(static_loop_guard(&VALUES, "VALUES"));
        let value = values.poll().ok_or("static generator ended before its first item")?;
        assert_eq!(value.0, 7);
        assert!(std::ptr::eq(value, &static_cell_read(&VALUES, "VALUES")[0]));
        assert!(VALUES.try_write().is_err());
        drop(values);
        assert!(VALUES.try_write().is_ok());
        let mut values = static_list_items(static_loop_guard(&VALUES, "VALUES"));
        assert!(values.poll().is_some());
        assert!(values.poll().is_none());
        assert!(VALUES.try_write().is_ok(), "exhaustion releases a still-named cursor");
        assert!(
            values.poll().is_none(),
            "an exhausted cursor never reads released storage"
        );
        let result = std::panic::catch_unwind(|| {
            let _values = static_list_items(static_loop_guard(&VALUES, "VALUES"));
            std::panic::resume_unwind(Box::new("expected unwind"));
        });
        assert!(result.is_err());
        assert!(VALUES.try_write().is_ok());
        let text = static_text_items(static_loop_guard(&TEXT, "TEXT")).collect();
        assert_eq!(text, ["a", "b"]);
        assert!(TEXT.try_write().is_ok());
        Ok(())
    }
}
