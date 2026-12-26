//! Runtime support for `std.collections.OrdinalMap`.
//!
//! The user-facing map is authored in the component's own `collections.incn`; generated `std.collections` modules
//! splice in [`__incan_ordinal_map_string_fast_impls!`](crate::__incan_ordinal_map_string_fast_impls) for borrowed
//! string-key lookup and call the key-encoding helpers below. Both hash with xxh3, which is why they live in this
//! facet rather than in `incan_std_primitives`: a program that never imports `std.collections` links no hasher.
//!
//! [`find_or_claim`], [`find_or_claim_with`] and [`lower_positions_after`] serve the insertion-ordered collections: one
//! search that finds a key or claims its slot, and one pass that lowers the positions behind a removed entry. Incan
//! code cannot hold a map's entry or walk its values mutably in a generic body that a consumer instantiates.

pub(crate) mod ordinal_map;

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::hash::{BuildHasher, Hash};

/// Find `key`'s position in the hashed index of an insertion-ordered collection, or claim `next` for it.
///
/// One search answers both cases. A present key gives `Ok` with its position and is dropped. An absent key moves into
/// the index with position `next`, and `Err` hands back one copy of it for the collection's entry list. The caller
/// appends that entry at `next` before anything else reads the index.
pub fn find_or_claim<K: Eq + Hash + Clone, S: BuildHasher>(
    positions: &mut HashMap<K, i64, S>,
    key: K,
    next: i64,
) -> Result<i64, K> {
    match positions.entry(key) {
        Entry::Occupied(found) => Ok(*found.get()),
        Entry::Vacant(vacant) => {
            let copy = vacant.key().clone();
            vacant.insert(next);
            Err(copy)
        }
    }
}

/// Find `key`'s position like [`find_or_claim`], or make its value with `make` and claim `next` for it.
///
/// `make` runs only for an absent key, before the key takes its slot, so a `make` that raises leaves the index as it
/// was. A claimed key gives `Err` with one copy of the key and the value made for it.
pub fn find_or_claim_with<K: Eq + Hash + Clone, V, S: BuildHasher, F: FnOnce() -> V>(
    positions: &mut HashMap<K, i64, S>,
    key: K,
    next: i64,
    make: F,
) -> Result<i64, (K, V)> {
    match positions.entry(key) {
        Entry::Occupied(found) => Ok(*found.get()),
        Entry::Vacant(vacant) => {
            let value = make();
            let copy = vacant.key().clone();
            vacant.insert(next);
            Err((copy, value))
        }
    }
}

/// Lower by one every position after `removed` in the hashed index of an insertion-ordered collection.
///
/// `OrderedDict`, `OrderedSet`, `DefaultDict` and `Counter` map each key to its position in their entry list. Taking
/// the entry at `removed` out moves each later entry one place toward the front; this pass over the index's values
/// keeps every position in step without hashing or comparing any key, in O(n) time for n keys.
pub fn lower_positions_after<K, S: BuildHasher>(positions: &mut HashMap<K, i64, S>, removed: i64) {
    for position in positions.values_mut() {
        if *position > removed {
            *position -= 1;
        }
    }
}

/// Compiler-only ordinal-key helpers used by compiled Incan code.
#[doc(hidden)]
pub mod __private {
    /// Hash canonical `OrdinalKey` bytes into the signed positive hash domain used by `std.collections.OrdinalMap`.
    #[inline]
    #[must_use]
    pub fn ordinal_key_hash_bytes(data: &[u8]) -> i64 {
        // The remainder is below `i64::MAX`, so its bits read the same as an `i64`.
        (::xxhash_rust::xxh3::xxh3_64(data) % 9_223_372_036_854_775_807u64).cast_signed()
    }

    /// Decode an exact-width little-endian `OrdinalKey` payload.
    #[inline]
    pub fn ordinal_key_exact_bytes<const N: usize>(data: Vec<u8>, encoding: &str) -> Result<[u8; N], String> {
        if data.len() != N {
            return Err(format!("{encoding} OrdinalMap key bytes must be {N} bytes"));
        }
        <[u8; N]>::try_from(data.as_slice())
            .map_err(|_| format!("{encoding} OrdinalMap key bytes could not be decoded"))
    }

    /// Decode a UTF-8 string `OrdinalKey` payload.
    #[inline]
    pub fn ordinal_key_string_from_bytes(data: Vec<u8>) -> Result<String, String> {
        String::from_utf8(data).map_err(|err| format!("OrdinalMap string key bytes are not UTF-8: {err}"))
    }

    /// Encode a decimal `OrdinalKey` into its canonical coefficient/scale payload.
    #[inline]
    #[must_use]
    pub fn ordinal_key_decimal_bytes(value: &incan_std_primitives::num::Decimal128) -> [u8; 17] {
        let mut out = [0u8; 17];
        out[0..16].copy_from_slice(&value.coefficient().to_le_bytes());
        out[16] = value.scale();
        out
    }
}
