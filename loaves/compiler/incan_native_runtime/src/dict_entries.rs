//! Set and dictionary writes that search once: adding a set element with its answer, removing a dictionary entry, and
//! finding or adding the entry a key selects before lending its value.
//!
//! Each generic list names the key, then the value, then the borrowed form of the key a probe passes, the order
//! lowering declares these calls in.

use std::borrow::Borrow;
use std::collections::{HashMap, HashSet};
use std::hash::Hash;

/// Insert one owned element and answer whether it was new. One search.
pub fn add_set<T: Eq + Hash>(values: &mut HashSet<T>, value: T) -> bool {
    values.insert(value)
}

/// Remove the entry `key` selects and return its value, or `None` when no entry holds `key`. One search; the stored
/// value moves out.
pub fn pop_dict<K, V, Q>(map: &mut HashMap<K, V>, key: &Q) -> Option<V>
where
    K: Eq + Hash + Borrow<Q>,
    Q: Eq + Hash + ?Sized,
{
    map.remove(key)
}

/// Remove the entry `key` selects and return its value, or `default` when no entry holds `key`. One search; the
/// stored value moves out.
pub fn pop_dict_or<K, V, Q>(map: &mut HashMap<K, V>, key: &Q, default: V) -> V
where
    K: Eq + Hash + Borrow<Q>,
    Q: Eq + Hash + ?Sized,
{
    map.remove(key).unwrap_or(default)
}

/// Lend the stored value `key` selects, after moving `key` and `default` into the dictionary when no entry holds
/// `key`. One search; `default` is dropped on a hit.
pub fn setdefault_dict<K: Eq + Hash, V>(map: &mut HashMap<K, V>, key: K, default: V) -> &mut V {
    map.entry(key).or_insert(default)
}

/// Lend the stored value a key the caller still uses selects, adding `default` under a copy of the key only when no
/// entry holds it.
///
/// A hit costs one search and no copy; a miss costs two searches and one copy of the key. The hit returns the first
/// search's loan, and the miss searches again to insert; safe Rust refuses returning a loan on one path and using its
/// map on the other, so the hit's loan is extended in the crate's one `unsafe` block.
#[allow(unsafe_code)]
pub fn setdefault_dict_probed<'a, K, V, Q>(map: &'a mut HashMap<K, V>, key: &Q, default: V) -> &'a mut V
where
    K: Eq + Hash + Borrow<Q>,
    Q: Eq + Hash + ToOwned<Owned = K> + ?Sized,
{
    if let Some(stored) = map.get_mut(key) {
        let stored: *mut V = stored;
        // SAFETY: `stored` comes from `map.get_mut`, a unique loan of an entry of `map`, which this function holds for
        // `'a`. On this path the returned loan is the only use of the first search's result, and nothing touches
        // `map` after it, so the loan stays unique for `'a`. On the miss path the first loan is dead before `map` is
        // touched again. This is the borrow checker's known refused case (a loan returned on one path, its owner
        // used on the other) that the next-generation checker accepts.
        return unsafe { &mut *stored };
    }
    map.entry(key.to_owned()).or_insert(default)
}

#[cfg(test)]
#[path = "dict_entries_tests.rs"]
mod tests;
