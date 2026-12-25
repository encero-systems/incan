//! HashSet and HashMap operations for checked collection plans, with the legacy missing-key and cursor errors.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;

use incan_std_primitives::collections::normalize_list_index;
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

/// Copy an owned dictionary for a value-preserving read.
pub fn clone_dict<K: Clone, V: Clone>(values: &HashMap<K, V>) -> HashMap<K, V> {
    values.clone()
}

/// Copy keys in native order.
pub fn keys_dict<K: Clone, V>(values: &HashMap<K, V>) -> Vec<K> {
    values.keys().cloned().collect()
}

/// Copy values in native order.
pub fn values_dict<K, V: Clone>(values: &HashMap<K, V>) -> Vec<V> {
    values.values().cloned().collect()
}

/// Copy every entry as a key and value pair, in native order, as `keys_dict` and `values_dict` order them.
pub fn items_dict<K: Clone, V: Clone>(values: &HashMap<K, V>) -> Vec<(K, V)> {
    values.iter().map(|(key, value)| (key.clone(), value.clone())).collect()
}

/// A loop's walk over a dictionary whose body changes the visited values in place: each poll lends the next key and
/// an exclusive reference to its value, so the loop visits each entry once and copies no key.
pub struct DictEntryWalk<'a, K, V> {
    entries: std::collections::hash_map::IterMut<'a, K, V>,
}

/// Start walking every entry of a dictionary that the loop holds exclusively.
pub fn walk_dict_entries<K, V>(values: &mut HashMap<K, V>) -> DictEntryWalk<'_, K, V> {
    DictEntryWalk {
        entries: values.iter_mut(),
    }
}

/// The next entry of the walk, or none once every entry was visited.
pub fn next_dict_entry<'a, K, V>(walk: &mut DictEntryWalk<'a, K, V>) -> Option<(&'a K, &'a mut V)> {
    walk.entries.next()
}

// `nth_set` and `nth_dict` serve only standard Loaves that the 0.6.0-dev.16 seed lowered during a release hop, which
// still fetched a loop's entries by position. Remove both once the seed is a toolchain that walks hashed loops.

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
