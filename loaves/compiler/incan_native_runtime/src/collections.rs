//! HashSet and HashMap operations for checked collection plans, with the legacy missing-key and cursor errors.

use std::collections::{HashMap, HashSet};
use std::fmt::Display;
use std::hash::Hash;

use incan_std_primitives::collections::{
    dict_contains_key, dict_get_mut_with_key_text, dict_get_with_key_text, normalize_list_index, set_contains,
};
use incan_std_primitives::errors::raise_index_error;
use incan_std_primitives::iter::nonnegative_count;

use crate::integer_helpers::int_length;

/// Compare hashed membership without copying either set.
pub fn equal_set<T: Eq + Hash>(left: &HashSet<T>, right: &HashSet<T>) -> bool {
    left == right
}

/// Unequal hashed sets.
pub fn unequal_set<T: Eq + Hash>(left: &HashSet<T>, right: &HashSet<T>) -> bool {
    left != right
}

/// Matching keys and values.
pub fn equal_dict<K: Eq + Hash, V: PartialEq>(left: &HashMap<K, V>, right: &HashMap<K, V>) -> bool {
    left == right
}

/// Unequal dictionaries.
pub fn unequal_dict<K: Eq + Hash, V: PartialEq>(left: &HashMap<K, V>, right: &HashMap<K, V>) -> bool {
    left != right
}

/// Empty hash set storage.
pub fn empty_set<T: Eq + Hash>() -> HashSet<T> {
    HashSet::new()
}

/// Drop every element from the existing set.
pub fn clear_set<T>(values: &mut HashSet<T>) {
    values.clear();
}

/// Insert one owned element, eliminating duplicates.
pub fn insert_set<T: Eq + Hash>(values: &mut HashSet<T>, value: T) {
    values.insert(value);
}

/// The set's size.
pub fn length_set<T>(values: &HashSet<T>) -> i64 {
    int_length(values.len())
}

/// Set membership through the legacy helper.
pub fn contains_set<T: Eq + Hash>(values: &HashSet<T>, value: T) -> bool {
    set_contains(values, &value)
}

/// Copy a set when the checked read requires an owned copy.
pub fn clone_set<T: Clone>(values: &HashSet<T>) -> HashSet<T> {
    values.clone()
}

/// Empty hash map storage.
pub fn empty_dict<K: Eq + Hash, V>() -> HashMap<K, V> {
    HashMap::new()
}

/// Drop every entry from the existing dictionary.
pub fn clear_dict<K, V>(values: &mut HashMap<K, V>) {
    values.clear();
}

/// Insert or overwrite a key.
pub fn insert_dict<K: Eq + Hash, V>(values: &mut HashMap<K, V>, key: K, value: V) {
    values.insert(key, value);
}

/// The dictionary's size.
pub fn length_dict<K, V>(values: &HashMap<K, V>) -> i64 {
    int_length(values.len())
}

/// Key membership through the legacy helper.
pub fn contains_dict<K: Eq + Hash, V>(values: &HashMap<K, V>, key: K) -> bool {
    dict_contains_key(values, &key)
}

/// Copy an owned dictionary for a value-preserving read.
pub fn clone_dict<K: Clone, V: Clone>(values: &HashMap<K, V>) -> HashMap<K, V> {
    values.clone()
}

/// Preserve the seed compiler's two-argument entry point for owned dictionary reads.
#[inline]
pub fn get_dict<K: Eq + Hash + Display, V: Clone>(values: &HashMap<K, V>, key: K) -> V {
    get_dict_with_key_text(values, key, ToString::to_string)
}

/// Preserve the seed compiler's two-argument entry point for writable dictionary places.
#[inline]
pub fn borrow_mut_dict<K: Eq + Hash + Display, V>(values: &mut HashMap<K, V>, key: K) -> &mut V {
    borrow_mut_dict_with_key_text(values, key, ToString::to_string)
}

/// Materialize each Unicode scalar of a text as its own string. Only the seed compiler's driver calls it, to iterate
/// text; it goes once the seed is a dev.16 toolchain.
#[allow(clippy::ptr_arg)] // Preserve the compiler-facing ABI for a seed that lends a String.
pub fn text_items(values: &String) -> Vec<String> {
    values.chars().map(String::from).collect()
}

/// Copy the selected value, formatting the probe only if the key is missing.
pub fn get_dict_with_key_text<K: Eq + Hash, V: Clone>(values: &HashMap<K, V>, key: K, key_text: fn(&K) -> String) -> V {
    dict_get_with_key_text(values, &key, key_text).clone()
}

/// Borrow the selected value in place, formatting the probe only if the key is missing.
pub fn borrow_mut_dict_with_key_text<K: Eq + Hash, V>(
    values: &mut HashMap<K, V>,
    key: K,
    key_text: fn(&K) -> String,
) -> &mut V {
    dict_get_mut_with_key_text(values, &key, key_text)
}

/// Copy a present value or report its absence.
pub fn optional_dict<K: Eq + Hash, V: Clone>(values: &HashMap<K, V>, key: K) -> Option<V> {
    values.get(&key).cloned()
}

/// Copy keys in native order.
pub fn keys_dict<K: Clone, V>(values: &HashMap<K, V>) -> Vec<K> {
    values.keys().cloned().collect()
}

/// Copy values in native order.
pub fn values_dict<K, V: Clone>(values: &HashMap<K, V>) -> Vec<V> {
    values.values().cloned().collect()
}

/// Copy the stored value, or return the eagerly evaluated default.
pub fn default_dict<K: Eq + Hash, V: Clone>(values: &HashMap<K, V>, key: K, default: V) -> V {
    match values.get(&key) {
        Some(value) => value.clone(),
        None => default,
    }
}

/// Copy one element in the live HashSet order; lowering proves the cursor in bounds.
pub fn nth_set<T: Clone>(values: &HashSet<T>, index: i64) -> T {
    match values.iter().nth(nonnegative_count(index)) {
        Some(value) => value.clone(),
        None => raise_index_error("set cursor outside collection"),
    }
}

/// Clone the selected key in native order, with canonical signed index bounds and errors.
pub fn nth_dict<K: Clone, V>(values: &HashMap<K, V>, index: i64) -> K {
    let position = normalize_list_index(values.len(), index);
    match values.keys().nth(position) {
        Some(key) => key.clone(),
        None => raise_index_error("dictionary cursor outside its checked collection bounds"),
    }
}

/// Insert list elements in their source order.
pub fn extend_list_set<T: Eq + Hash + Clone>(values: &mut HashSet<T>, source: &Vec<T>) {
    for value in source {
        values.insert(value.clone());
    }
}

/// Insert a source set's elements.
pub fn extend_set<T: Eq + Hash + Clone>(values: &mut HashSet<T>, source: &HashSet<T>) {
    for value in source {
        values.insert(value.clone());
    }
}

/// Apply a mapping spread, overwriting earlier destination keys.
pub fn extend_dict<K: Eq + Hash + Clone, V: Clone>(values: &mut HashMap<K, V>, source: &HashMap<K, V>) {
    for (key, item) in source {
        values.insert(key.clone(), item.clone());
    }
}
