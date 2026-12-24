//! Read-only observations and owned snapshots of the static frozen carriers, in baked order.

use std::borrow::Borrow;
use std::fmt::{Debug, Display};

use incan_frozen_index::FrozenKey;
use incan_std_primitives::collections::list_get;
use incan_std_primitives::errors::raise_key_error;
use incan_std_primitives::frozen::{FrozenDict, FrozenList, FrozenSet};

use crate::integer_helpers::int_length;

/// Keep a list computed once, a computed constant's value, as frozen storage for the rest of the program.
pub fn freeze_list<T: 'static>(values: Vec<T>) -> FrozenList<T> {
    FrozenList::leak(values)
}

/// Measure static list storage.
pub fn frozen_list_length<T: 'static>(value: FrozenList<T>) -> i64 {
    int_length(value.len())
}

/// Measure borrowed static list storage.
pub fn frozen_list_length_ref<T: 'static>(value: &FrozenList<T>) -> i64 {
    int_length(value.len())
}

/// Test an exact-type probe against baked list elements without taking ownership of any element.
pub fn frozen_list_contains<T: PartialEq + 'static>(value: &FrozenList<T>, probe: &T) -> bool {
    value.as_slice().contains(probe)
}

/// Test a probe whose native representation differs from the list's baked element layout.
pub fn frozen_list_contains_by<T: 'static, Q>(value: &FrozenList<T>, probe: &Q, matches: fn(&T, &Q) -> bool) -> bool {
    value.iter().any(|stored| matches(stored, probe))
}

/// Lend the selected element of a frozen list, keeping the ordinary signed-index and bounds behavior.
pub fn borrow_frozen_list<T: 'static>(value: &FrozenList<T>, index: i64) -> &'static T {
    list_get(value.as_slice(), index)
}

/// Measure borrowed static set storage.
pub fn frozen_set_length_ref<T: 'static>(value: &FrozenSet<T>) -> i64 {
    int_length(value.len())
}

/// Test an exact-type probe through the frozen set's borrowed membership operation.
pub fn frozen_set_contains<T: PartialEq + 'static>(value: &FrozenSet<T>, probe: &T) -> bool {
    value.contains(probe)
}

/// Hash and compare a borrowed key of the set's exact indexed layout.
pub fn frozen_set_indexed_contains<T: FrozenKey + PartialEq + 'static>(value: &FrozenSet<T>, probe: &T) -> bool {
    value.contains_indexed(probe)
}

/// Test a probe whose native representation differs from the set's baked element layout.
pub fn frozen_set_contains_by<T: 'static, Q>(value: &FrozenSet<T>, probe: &Q, matches: fn(&T, &Q) -> bool) -> bool {
    value.contains_by(None, |stored| matches(stored, probe))
}

/// Hash an observed probe and compare only its candidates through the checked cross-layout predicate.
pub fn frozen_set_indexed_contains_by<T: 'static, Q: FrozenKey>(
    value: &FrozenSet<T>,
    probe: &Q,
    matches: fn(&T, &Q) -> bool,
) -> bool {
    value.contains_by(Some(probe.fingerprint()), |stored| matches(stored, probe))
}

/// Measure borrowed static dictionary storage, duplicate keys included.
pub fn frozen_dict_length_ref<K: 'static, V: 'static>(value: &FrozenDict<K, V>) -> i64 {
    int_length(value.len())
}

/// Lend one visited list element directly from its static slice.
pub fn frozen_list_item<T: 'static>(value: &FrozenList<T>, position: i64) -> &'static T {
    list_get(value.as_slice(), position)
}

/// Lend one visited set element directly from its static slice.
pub fn frozen_set_item<T: 'static>(value: &FrozenSet<T>, position: i64) -> &'static T {
    list_get(value.as_slice(), position)
}

/// Lend the visited dictionary key in declaration order without touching its value.
pub fn frozen_dict_key<K: 'static, V: 'static>(value: &FrozenDict<K, V>, position: i64) -> &'static K {
    &list_get(value.as_slice(), position).0
}

/// Owned elements in baked order through their Clone implementations.
pub fn frozen_list_items<T: Clone + 'static>(value: FrozenList<T>) -> Vec<T> {
    value.as_slice().to_vec()
}

/// Each element's display text in baked order.
pub fn frozen_list_text_items<T: Display + 'static>(value: FrozenList<T>) -> Vec<String> {
    value.as_slice().iter().map(ToString::to_string).collect()
}

/// Owned byte buffers copied from each static byte element.
pub fn frozen_list_byte_items<Source: Clone + Into<Vec<u8>> + 'static>(value: FrozenList<Source>) -> Vec<Vec<u8>> {
    value.as_slice().iter().map(|item| item.clone().into()).collect()
}

/// Copy a static byte slice into the owned buffer a frozen element read returns.
pub fn own_static_bytes<Source: Into<Vec<u8>>>(value: Source) -> Vec<u8> {
    value.into()
}

/// Measure baked set storage.
pub fn frozen_set_length<T: 'static>(value: FrozenSet<T>) -> i64 {
    int_length(value.len())
}

/// Owned set elements in baked order.
pub fn frozen_set_items<T: Clone + 'static>(value: FrozenSet<T>) -> Vec<T> {
    value.as_slice().to_vec()
}

/// Set elements' display text in baked order.
pub fn frozen_set_text_items<T: Display + 'static>(value: FrozenSet<T>) -> Vec<String> {
    value.as_slice().iter().map(ToString::to_string).collect()
}

/// Read byte elements as independent buffers in baked order.
pub fn frozen_set_byte_items<T: Copy + Into<Vec<u8>> + 'static>(value: FrozenSet<T>) -> Vec<Vec<u8>> {
    value.as_slice().iter().copied().map(Into::into).collect()
}

/// Measure baked entries, including duplicate-key storage.
pub fn frozen_dict_length<K: 'static, V: 'static>(value: FrozenDict<K, V>) -> i64 {
    int_length(value.len())
}

/// Copy keys in baked order without reading values.
pub fn frozen_dict_keys<K: Clone + 'static, V: 'static>(value: FrozenDict<K, V>) -> Vec<K> {
    value.as_slice().iter().map(|(key, _)| key.clone()).collect()
}

/// Keys' display text in baked order.
pub fn frozen_dict_text_keys<K: Display + 'static, V: 'static>(value: FrozenDict<K, V>) -> Vec<String> {
    value.as_slice().iter().map(|(key, _)| key.to_string()).collect()
}

/// Read byte keys as independent buffers without cloning any values.
pub fn frozen_dict_byte_keys<K: Copy + Into<Vec<u8>> + 'static, V: 'static>(value: FrozenDict<K, V>) -> Vec<Vec<u8>> {
    value.as_slice().iter().map(|(key, _)| (*key).into()).collect()
}

/// Find a value by borrowed text identity, cloning only the selected result, or raise KeyError.
pub fn frozen_dict_str_get<K: Borrow<str> + 'static, V: Clone + 'static>(value: FrozenDict<K, V>, key: &str) -> V {
    borrow_indexed_frozen_dict(&value, key).clone()
}

/// Read a baked value from a caller lending an owned string.
#[allow(clippy::ptr_arg)] // Preserve the compiler-facing ABI for a seed that lends a String.
pub fn frozen_dict_text_get<K: Borrow<str> + 'static, V: Clone + 'static>(value: FrozenDict<K, V>, key: &String) -> V {
    frozen_dict_str_get(value, key.as_str())
}

/// Copy the first value matching the exact stored key, including a key with a structural Debug representation.
pub fn frozen_dict_get<K: PartialEq + Debug + 'static, V: Clone + 'static>(value: FrozenDict<K, V>, key: K) -> V {
    match value.get(&key) {
        Some(item) => item.clone(),
        None => raise_key_error(&format!("'{key:?}' not found in dict")),
    }
}

/// Copy the value from the first row matching the exact indexed key.
pub fn frozen_dict_indexed_get<K: FrozenKey + PartialEq + Debug + 'static, V: Clone + 'static>(
    value: FrozenDict<K, V>,
    key: K,
) -> V {
    match value.get_indexed(&key) {
        Some(item) => item.clone(),
        None => raise_key_error(&format!("'{key:?}' not found in dict")),
    }
}

/// Lend the first stored value matching a borrowed key, with the same missing-key error as an owned read.
pub fn borrow_frozen_dict<K, Q, V>(value: &FrozenDict<K, V>, key: &Q) -> &'static V
where
    K: Borrow<Q> + 'static,
    Q: PartialEq + Display + ?Sized,
    V: 'static,
{
    match value.get(key) {
        Some(item) => item,
        None => raise_key_error(&format!("'{key}' not found in dict")),
    }
}

/// Lend the first matching value from the checked key's bucket, including a borrowed text probe.
pub fn borrow_indexed_frozen_dict<K, Q, V>(value: &FrozenDict<K, V>, key: &Q) -> &'static V
where
    K: Borrow<Q> + 'static,
    Q: FrozenKey + PartialEq + Display + ?Sized,
    V: 'static,
{
    match value.get_indexed(key) {
        Some(item) => item,
        None => raise_key_error(&format!("'{key}' not found in dict")),
    }
}

/// Lend the first matching value when baked and observed key carriers need a field-wise comparison.
pub fn borrow_frozen_dict_by<K: 'static, Q: Debug, V: 'static>(
    value: &FrozenDict<K, V>,
    key: &Q,
    matches: fn(&K, &Q) -> bool,
) -> &'static V {
    match value.get_by(None, |stored| matches(stored, key)) {
        Some(item) => item,
        None => raise_key_error(&format!("'{key:?}' not found in dict")),
    }
}

/// Lend the first indexed value matching a key with a different observed layout.
pub fn borrow_indexed_frozen_dict_by<K: 'static, Q: FrozenKey + Debug, V: 'static>(
    value: &FrozenDict<K, V>,
    key: &Q,
    matches: fn(&K, &Q) -> bool,
) -> &'static V {
    match value.get_by(Some(key.fingerprint()), |stored| matches(stored, key)) {
        Some(item) => item,
        None => raise_key_error(&format!("'{key:?}' not found in dict")),
    }
}

/// Test a key with the same borrowed field comparisons as a value lookup.
pub fn frozen_dict_contains_by<K: 'static, Q, V: 'static>(
    value: &FrozenDict<K, V>,
    key: &Q,
    matches: fn(&K, &Q) -> bool,
) -> bool {
    value.get_by(None, |stored| matches(stored, key)).is_some()
}

/// Check the dictionary's candidate rows with its borrowed cross-layout predicate.
pub fn frozen_dict_indexed_contains_by<K: 'static, Q: FrozenKey, V: 'static>(
    value: &FrozenDict<K, V>,
    key: &Q,
    matches: fn(&K, &Q) -> bool,
) -> bool {
    value
        .get_by(Some(key.fingerprint()), |stored| matches(stored, key))
        .is_some()
}

/// Compare baked text against an ordinary borrowed string without allocating.
pub fn frozen_key_text_equal(stored: &'static str, probe: &String) -> bool {
    stored == probe.as_str()
}

/// Compare baked bytes against an ordinary borrowed buffer without allocating.
pub fn frozen_key_bytes_equal(stored: &'static [u8], probe: &Vec<u8>) -> bool {
    stored == probe.as_slice()
}

/// Test a borrowed text key.
pub fn frozen_dict_str_contains<K: Borrow<str> + 'static, V: 'static>(value: FrozenDict<K, V>, key: &str) -> bool {
    value.get_indexed(key).is_some()
}

/// Probe baked keys from a caller lending an owned string.
#[allow(clippy::ptr_arg)] // Preserve the compiler-facing ABI for a seed that lends a String.
pub fn frozen_dict_text_contains<K: Borrow<str> + 'static, V: 'static>(value: FrozenDict<K, V>, key: &String) -> bool {
    frozen_dict_str_contains(value, key.as_str())
}

/// Test a scalar key, stopping at the first equal key.
pub fn frozen_dict_contains<K: PartialEq + 'static, V: 'static>(value: FrozenDict<K, V>, key: K) -> bool {
    value.contains_key(&key)
}

/// Test an exact-width key by hashing it once and comparing only its bucket.
pub fn frozen_dict_indexed_contains<K: FrozenKey + PartialEq + 'static, V: 'static>(
    value: FrozenDict<K, V>,
    key: K,
) -> bool {
    value.get_indexed(&key).is_some()
}
