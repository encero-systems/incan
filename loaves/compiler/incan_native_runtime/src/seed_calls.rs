//! Calls that only the driver of an older toolchain makes, kept for a relink of this tree.
//!
//! A relink builds this runtime and the standard Loaves with the installed toolchain's driver, and that driver still
//! takes the key or element of a lookup by value and iterates text through a list of strings. This tree's lowering
//! calls the borrowed lookups of `incan_std_primitives::collections` (RFC 164) and walks text in place, so the whole
//! module goes once every toolchain that relinks it does too.

use std::collections::{HashMap, HashSet};
use std::fmt::Display;
use std::hash::Hash;

use incan_std_primitives::collections::{
    dict_contains_key, dict_copy_with_key_text, dict_find, dict_find_or, dict_get_mut_with_key_text, list_contains,
    list_count, list_index, set_contains,
};

/// Set membership of an owned element.
pub fn contains_set<T: Eq + Hash>(values: &HashSet<T>, value: T) -> bool {
    set_contains(values, &value)
}

/// Key membership of an owned key.
pub fn contains_dict<K: Eq + Hash, V>(values: &HashMap<K, V>, key: K) -> bool {
    dict_contains_key(values, &key)
}

/// Copy the value an owned key selects, formatting the key through `Display` if it is missing.
#[inline]
pub fn get_dict<K: Eq + Hash + Display, V: Clone>(values: &HashMap<K, V>, key: K) -> V {
    get_dict_with_key_text(values, key, ToString::to_string)
}

/// Borrow the value an owned key selects in place, formatting the key through `Display` if it is missing.
#[inline]
pub fn borrow_mut_dict<K: Eq + Hash + Display, V>(values: &mut HashMap<K, V>, key: K) -> &mut V {
    borrow_mut_dict_with_key_text(values, key, ToString::to_string)
}

/// Copy the value an owned key selects, formatting the key only if it is missing.
pub fn get_dict_with_key_text<K: Eq + Hash, V: Clone>(values: &HashMap<K, V>, key: K, key_text: fn(&K) -> String) -> V {
    dict_copy_with_key_text(values, &key, key_text)
}

/// Borrow the value an owned key selects in place, formatting the key only if it is missing.
pub fn borrow_mut_dict_with_key_text<K: Eq + Hash, V>(
    values: &mut HashMap<K, V>,
    key: K,
    key_text: fn(&K) -> String,
) -> &mut V {
    dict_get_mut_with_key_text(values, &key, key_text)
}

/// Copy the value stored for an owned key, or report its absence.
pub fn optional_dict<K: Eq + Hash, V: Clone>(values: &HashMap<K, V>, key: K) -> Option<V> {
    dict_find(values, &key)
}

/// Copy the value stored for an owned key, or return the eagerly evaluated default.
pub fn default_dict<K: Eq + Hash, V: Clone>(values: &HashMap<K, V>, key: K, default: V) -> V {
    dict_find_or(values, &key, default)
}

/// Membership of an owned element, by the list's element equality.
pub fn contains_list<T: PartialEq>(values: &Vec<T>, value: T) -> bool {
    list_contains(values, &value)
}

/// Count the elements that equal an owned one.
pub fn count_list<T: PartialEq>(values: &Vec<T>, value: T) -> i64 {
    list_count(values, &value)
}

/// The first position of an owned element, or the missing-value error.
pub fn index_list<T: PartialEq>(values: &Vec<T>, value: T) -> i64 {
    list_index(values, &value)
}

/// Copy each Unicode scalar of a text into its own string, for a driver that iterates text through such a list.
#[allow(clippy::ptr_arg)] // Preserve the compiler-facing ABI for a seed that lends a String.
pub fn text_items(values: &String) -> Vec<String> {
    values.chars().map(String::from).collect()
}
