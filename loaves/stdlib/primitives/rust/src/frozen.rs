//! Provide frozen (deeply immutable) runtime types for RFC 008.
//!
//! These types reference baked `'static` data or computed constant storage kept for the lifetime of the program.
//! Rust remains necessary because rustc MIR constants require concrete Rust carriers over program-lifetime storage.
//!
//! ## Notes
//! - All frozen collection wrappers are backed by `'static` slices.
//! - APIs are intentionally read-only to enforce deep immutability at the type level.
//!
//! ## Examples
//! ```rust
//! use incan_std_primitives::frozen::FrozenList;
//!
//! static NUMS: [i64; 3] = [1, 2, 3];
//! const L: FrozenList<i64> = FrozenList::new(&NUMS);
//! assert_eq!(L.len(), 3);
//! ```

use core::borrow::Borrow;
use core::cmp::Ordering;
use core::fmt;
use core::hash::{Hash, Hasher};
use std::sync::LazyLock;

use incan_frozen_index::{Fingerprint, FrozenKey, candidates};

/// Represent immutable text over baked data or a deferred program-lifetime allocation.
///
/// Copying this handle never evaluates or copies its text. A deferred cell is forced only when an operation observes
/// the text, and owns its resulting string for the rest of the program. The native MIR adapters implement this
/// concrete const carrier boundary; text producers and canonical spelling remain Incan-authored.
#[derive(Clone, Copy)]
pub struct FrozenStr(&'static str, Option<&'static LazyLock<String>>);

impl FrozenStr {
    /// Construct a frozen string from a program-lifetime string slice.
    pub const fn new(value: &'static str) -> Self {
        Self(value, None)
    }

    /// Retain a deferred producer without forcing it. The shared cell owns its text for the program's lifetime.
    pub const fn deferred(value: &'static LazyLock<String>) -> Self {
        Self("", Some(value))
    }

    /// Lend the immutable text, initializing a deferred cell at most once across all copies and threads.
    pub fn as_str(&self) -> &'static str {
        match self.1 {
            Some(value) => LazyLock::force(value).as_str(),
            None => self.0,
        }
    }

    /// Return the string length in bytes.
    pub fn len(&self) -> usize {
        self.as_str().len()
    }

    /// Return whether the string is empty.
    pub fn is_empty(&self) -> bool {
        self.as_str().is_empty()
    }
}

impl PartialEq for FrozenStr {
    /// Compare text contents independently of their eager or deferred storage.
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

impl Eq for FrozenStr {}

impl Hash for FrozenStr {
    /// Hash the observed text with the same encoding as an ordinary string slice.
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_str().hash(state);
    }
}

impl PartialOrd for FrozenStr {
    /// Order immutable text by contents, including when either handle starts deferred.
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for FrozenStr {
    /// Preserve the ordinary lexicographic string order across both storage forms.
    fn cmp(&self, other: &Self) -> Ordering {
        self.as_str().cmp(other.as_str())
    }
}

impl fmt::Debug for FrozenStr {
    /// Format text with the escaping and quotation of a string slice.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), formatter)
    }
}

impl fmt::Display for FrozenStr {
    /// Display the text contents, evaluating a deferred producer when needed.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl AsRef<str> for FrozenStr {
    /// Lend the immutable text through Rust's shared-string boundary.
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

/// Let a frozen-text key answer a lookup through a borrowed text probe.
impl Borrow<str> for FrozenStr {
    /// Preserve content-based lookup when a frozen-text key is queried through a borrowed string.
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

impl FrozenKey for FrozenStr {
    /// Match the fingerprint of the baked UTF-8 bytes.
    fn fingerprint_into(&self, state: &mut Fingerprint) {
        self.as_str().fingerprint_into(state);
    }
}

/// Represent immutable bytes baked into the binary.
///
/// The carrier borrows program-lifetime bytes and is suitable for module-level constant initializers.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FrozenBytes(&'static [u8]);

impl FrozenKey for FrozenBytes {
    /// Match the fingerprint of the baked byte slice.
    fn fingerprint_into(&self, state: &mut Fingerprint) {
        self.0.fingerprint_into(state);
    }
}

impl FrozenBytes {
    /// Construct frozen bytes from a program-lifetime byte slice.
    pub const fn new(bytes: &'static [u8]) -> Self {
        Self(bytes)
    }

    /// Return the underlying byte slice.
    pub const fn as_slice(&self) -> &'static [u8] {
        self.0
    }

    /// Return the number of bytes.
    pub const fn len(&self) -> usize {
        self.0.len()
    }

    /// Return whether the byte slice is empty.
    pub const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Iterate over the bytes.
    pub fn iter(&self) -> core::slice::Iter<'static, u8> {
        self.0.iter()
    }
}

impl fmt::Debug for FrozenBytes {
    /// Retain the carrier name and exact byte slice in diagnostic formatting.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_tuple("FrozenBytes").field(&self.0).finish()
    }
}

impl fmt::Display for FrozenBytes {
    /// Render a byte literal with explicit escapes for delimiters and non-graphic octets.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("b\"")?;
        for byte in self.0 {
            if *byte == b'\\' || *byte == b'"' {
                write!(formatter, "\\{}", *byte as char)?;
            } else if byte.is_ascii_graphic() || *byte == b' ' {
                write!(formatter, "{}", *byte as char)?;
            } else {
                write!(formatter, "\\x{:02x}", byte)?;
            }
        }
        formatter.write_str("\"")
    }
}

impl AsRef<[u8]> for FrozenBytes {
    /// Borrow the immutable backing bytes without copying their payload.
    fn as_ref(&self) -> &[u8] {
        self.0
    }
}

impl core::ops::Index<usize> for FrozenBytes {
    type Output = u8;

    /// Borrow one octet; indexing outside the backing slice panics.
    fn index(&self, index: usize) -> &Self::Output {
        &self.0[index]
    }
}

/// Represent an immutable list backed by a baked `'static` slice.
///
/// ## Notes
/// - Backed by `&'static [T]`, so `T` must be `'static`.
/// - This is a *read-only* wrapper (no `push`, `pop`, etc.).
/// - Copying or cloning the wrapper shares its immutable storage without requiring either trait on its elements.
///
/// ## Examples
/// ```rust
/// use incan_std_primitives::frozen::FrozenList;
///
/// static DATA: [i64; 3] = [10, 20, 30];
/// const L: FrozenList<i64> = FrozenList::new(&DATA);
/// assert_eq!(L.get(1), Some(&20));
/// ```
#[derive(PartialEq, Eq)]
pub struct FrozenList<T: 'static> {
    data: &'static [T],
}

// Copying the immutable slice handle never copies or clones an element.
// Deriving these traits would require T: Copy or T: Clone, rejecting a frozen model list read from a descriptor field.
impl<T: 'static> Copy for FrozenList<T> {}

impl<T: 'static> Clone for FrozenList<T> {
    /// Share the same immutable program-lifetime storage without cloning its elements.
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: 'static> FrozenList<T> {
    /// Keep values computed once (a computed constant's) as the frozen list's storage for the rest of the program.
    pub fn leak(values: Vec<T>) -> Self {
        Self::new(Box::leak(values.into_boxed_slice()))
    }

    /// Construct a frozen list from a baked `'static` slice.
    pub const fn new(data: &'static [T]) -> Self {
        Self { data }
    }

    /// Return the number of elements.
    pub const fn len(&self) -> usize {
        self.data.len()
    }

    /// Return true if the list is empty.
    pub const fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Iterate over elements.
    pub fn iter(&self) -> core::slice::Iter<'static, T> {
        self.data.iter()
    }

    /// Get an element by index.
    pub fn get(&self, idx: usize) -> Option<&'static T> {
        self.data.get(idx)
    }

    /// Return the underlying slice.
    pub fn as_slice(&self) -> &'static [T] {
        self.data
    }
}

impl<T: 'static> AsRef<[T]> for FrozenList<T> {
    /// Return a borrowed view of this value.
    fn as_ref(&self) -> &[T] {
        self.data
    }
}

impl<T: 'static> core::ops::Deref for FrozenList<T> {
    type Target = [T];

    /// Return the underlying target for deref coercions.
    fn deref(&self) -> &Self::Target {
        self.data
    }
}

impl<T: fmt::Debug> fmt::Debug for FrozenList<T> {
    /// Format the items as a list, like the `list` a frozen list was baked from.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.data).finish()
    }
}

impl<T: fmt::Debug> fmt::Display for FrozenList<T> {
    /// Print a frozen list as its `Debug` form, the printed form a `list` has.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

impl<T: 'static> core::ops::Index<usize> for FrozenList<T> {
    type Output = T;

    /// Index into the frozen list.
    ///
    /// ## Panics
    /// Panics if the index is out of bounds.
    fn index(&self, idx: usize) -> &Self::Output {
        &self.data[idx]
    }
}

// The named lifetime relates the borrowed FrozenList handle to yielded element references in the associated types.
#[allow(clippy::needless_lifetimes)]
impl<'a, T: 'static> IntoIterator for &'a FrozenList<T> {
    type Item = &'a T;
    type IntoIter = core::slice::Iter<'a, T>;

    /// Lend each element for the wrapper borrow without copying the backing payload.
    fn into_iter(self) -> Self::IntoIter {
        self.data.iter()
    }
}

/// Iterate over a frozen list by value.
///
/// Yields references because the backing storage is `'static`.
impl<T: 'static> IntoIterator for FrozenList<T> {
    type Item = &'static T;
    type IntoIter = core::slice::Iter<'static, T>;

    /// Consume the handle while retaining program-lifetime references to its shared elements.
    fn into_iter(self) -> Self::IntoIter {
        self.data.iter()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use incan_frozen_index::{Fingerprint, FrozenKey, bake_buckets, candidates};

    use super::{FrozenDict, FrozenList, FrozenSet, FrozenStr};
    use crate::collections::__private::{list_max_copy, list_min_copy};

    static NUMS: [i64; 3] = [3, 1, 4];
    static NAMES: [FrozenStr; 2] = [FrozenStr::new("a"), FrozenStr::new("b")];
    static FLOATS: [f64; 1] = [100.0];
    static ENTRIES: [(FrozenStr, f64); 1] = [(FrozenStr::new("n"), 100.0)];

    /// Frozen slices preserve the collection helper contract without allocating a mutable list.
    #[test]
    fn frozen_list_coerces_to_slice_for_runtime_helpers() {
        let numbers = FrozenList::new(&NUMS);

        assert_eq!(numbers.as_ref(), &[3, 1, 4]);
        assert_eq!(list_min_copy(&numbers), 1);
        assert_eq!(list_max_copy(&numbers), 4);
    }

    /// A text-keyed frozen dict answers a `str` probe of any lifetime, whether its keys are `&'static str` or
    /// `FrozenStr`, and a stored-key probe still works (#1757).
    #[test]
    fn frozen_dict_lookups_accept_borrowed_text_probes() {
        const NAMES: FrozenDict<&'static str, i64> = FrozenDict::new(&[("alpha", 1), ("beta", 2)]);
        const CODES: FrozenDict<FrozenStr, i64> = FrozenDict::new(&[(FrozenStr::new("a"), 10)]);
        let runtime_probe = String::from("beta");

        assert_eq!(NAMES.get(runtime_probe.as_str()), Some(&2));
        assert!(NAMES.contains_key("alpha"));
        assert!(!NAMES.contains_key("gamma"));
        assert!(NAMES.contains_key(&"alpha"));
        assert_eq!(CODES.get("a"), Some(&10));
        assert!(CODES.contains_key(&FrozenStr::new("a")));
    }

    /// Count work performed on the probe even when the candidate belongs to a different fingerprint.
    struct Probe {
        key: i64,
        hashes: Cell<usize>,
        comparisons: Cell<usize>,
    }

    impl FrozenKey for Probe {
        /// Count complete probe fingerprints while delegating the key encoding.
        fn fingerprint_into(&self, state: &mut Fingerprint) {
            self.hashes.set(self.hashes.get() + 1);
            self.key.fingerprint_into(state);
        }
    }

    impl PartialEq for Probe {
        /// Count comparisons on the supplied needle, which is the right operand.
        fn eq(&self, needle: &Self) -> bool {
            needle.comparisons.set(needle.comparisons.get() + 1);
            self.key == needle.key
        }
    }

    impl Probe {
        /// Start with zero measured work for a baked key or a runtime needle.
        fn new(key: i64) -> Self {
            Self {
                key,
                hashes: Cell::new(0),
                comparisons: Cell::new(0),
            }
        }
    }

    /// Indexed set and dictionary misses hash once and compare exactly their bucket, even with 2,049 keys.
    #[test]
    fn indexed_probes_compare_only_candidates() {
        let keys = (0..2049).map(Probe::new).collect::<Vec<_>>().leak();
        let rows = (0..2049).map(|key| (Probe::new(key), key)).collect::<Vec<_>>().leak();
        let hashes: Vec<_> = (0_i64..2049).map(|key| key.fingerprint()).collect();
        let index = bake_buckets(&hashes).leak();
        let set = FrozenSet { data: keys, index };
        let dict = FrozenDict { data: rows, index };

        let missing = (2049_i64..4098).find(|key| !candidates(index, keys.len(), key.fingerprint()).is_empty());
        assert!(missing.is_some());
        if let Some(key) = missing {
            let expected = candidates(index, keys.len(), key.fingerprint()).len();
            assert!(expected < 10);
            let needle = Probe::new(key);
            assert!(!set.contains_indexed(&needle));
            assert_eq!(needle.hashes.get(), 1);
            assert_eq!(needle.comparisons.get(), expected);
            let needle = Probe::new(key);
            assert_eq!(dict.get_indexed(&needle), None);
            assert_eq!(needle.hashes.get(), 1);
            assert_eq!(needle.comparisons.get(), expected);
        }
        let needle = Probe::new(2048);
        assert!(set.contains_indexed(&needle));
        assert_eq!(dict.get_indexed(&needle), Some(&2048));
        assert_eq!(needle.hashes.get(), 2);
    }

    /// Preserve display shapes and content-based observations while a copied deferred handle initializes only once.
    #[test]
    fn frozen_values_match_mutable_display_shapes_issue1838() {
        use core::hash::{Hash, Hasher};
        use std::collections::hash_map::DefaultHasher;
        use std::sync::LazyLock;
        use std::sync::atomic::{AtomicUsize, Ordering};

        static INITIALIZATIONS: AtomicUsize = AtomicUsize::new(0);
        static TEXT: LazyLock<String> = LazyLock::new(|| {
            INITIALIZATIONS.fetch_add(1, Ordering::Relaxed);
            String::from("x")
        });
        let deferred = FrozenStr::deferred(&TEXT);
        let copied = deferred;
        assert_eq!(INITIALIZATIONS.load(Ordering::Relaxed), 0);
        assert_eq!(format!("{:?}", FrozenStr::new("x")), "\"x\"");
        assert_eq!(format!("{:?}", Some(FrozenStr::new("x"))), "Some(\"x\")");
        assert_eq!(format!("{deferred:?}"), "\"x\"");
        assert_eq!(format!("{copied}"), "x");
        assert_eq!(copied, FrozenStr::new("x"));
        assert!(copied < FrozenStr::new("y"));
        assert_eq!(copied.len(), 1);
        assert!(!copied.is_empty());
        let mut eager_hash = DefaultHasher::new();
        let mut deferred_hash = DefaultHasher::new();
        FrozenStr::new("x").hash(&mut eager_hash);
        copied.hash(&mut deferred_hash);
        assert_eq!(eager_hash.finish(), deferred_hash.finish());
        assert_eq!(INITIALIZATIONS.load(Ordering::Relaxed), 1);
        assert_eq!(format!("{}", FrozenList::new(&NAMES)), "[\"a\", \"b\"]");
        assert_eq!(format!("{}", FrozenList::new(&FLOATS)), "[100.0]");
        assert_eq!(format!("{}", FrozenSet::new(&NAMES)), "{\"a\", \"b\"}");
        assert_eq!(format!("{}", FrozenDict::new(&ENTRIES)), "{\"n\": 100.0}");
    }
}

/// Represent an immutable set backed by a baked `'static` slice.
///
/// ## Notes
/// - A compiler-baked index narrows probes to their bucket where the key has a portable fingerprint.
///
/// ## Examples
/// ```rust
/// use incan_std_primitives::frozen::FrozenSet;
///
/// static DATA: [i64; 2] = [1, 3];
/// const S: FrozenSet<i64> = FrozenSet::new(&DATA);
/// assert!(S.contains(&3));
/// ```
pub struct FrozenSet<T: 'static> {
    data: &'static [T],
    index: &'static [usize],
}

impl<T: PartialEq> PartialEq for FrozenSet<T> {
    /// Compare the stored elements in order. An index is derived storage and does not participate in equality.
    fn eq(&self, other: &Self) -> bool {
        self.data == other.data
    }
}

impl<T: Eq> Eq for FrozenSet<T> {}

// Copying a frozen handle copies only the reference to its immutable slice.
impl<T: 'static> Copy for FrozenSet<T> {}

impl<T: 'static> Clone for FrozenSet<T> {
    /// Return another handle to the same static elements.
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: 'static> FrozenSet<T> {
    /// Construct a frozen set from a baked `'static` slice.
    pub const fn new(data: &'static [T]) -> Self {
        Self { data, index: &[] }
    }

    /// Return the number of elements.
    pub const fn len(&self) -> usize {
        self.data.len()
    }

    /// Return true if the set is empty.
    pub const fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Iterate over elements.
    pub fn iter(&self) -> core::slice::Iter<'static, T> {
        self.data.iter()
    }

    /// Return true if the set contains an element equal to `item`.
    pub fn contains(&self, item: &T) -> bool
    where
        T: PartialEq,
    {
        self.contains_by(None, |stored| stored == item)
    }

    /// Test candidates for a borrowed probe. A fingerprint narrows the search when the set owns a baked index.
    pub fn contains_by(&self, fingerprint: Option<u64>, matches: impl FnMut(&T) -> bool) -> bool {
        find(self.data, self.index, fingerprint, matches).is_some()
    }

    /// Hash the probe once and compare it with the candidates in its bucket.
    pub fn contains_indexed(&self, item: &T) -> bool
    where
        T: FrozenKey + PartialEq,
    {
        self.contains_by(Some(item.fingerprint()), |stored| stored == item)
    }

    /// Return the underlying slice.
    pub fn as_slice(&self) -> &'static [T] {
        self.data
    }
}

impl<T: fmt::Debug> fmt::Debug for FrozenSet<T> {
    /// Format the items as a set, like the `set` a frozen set was baked from.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set().entries(self.data).finish()
    }
}

impl<T: fmt::Debug> fmt::Display for FrozenSet<T> {
    /// Print a frozen set as its `Debug` form, the printed form a `set` has.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

/// Represent an immutable dictionary backed by baked `'static` key-value pairs.
///
/// ## Notes
/// - A compiler-baked index narrows probes to their bucket where the key has a portable fingerprint.
///
/// ## Examples
/// ```rust
/// use incan_std_primitives::frozen::{FrozenDict, FrozenStr};
///
/// static DATA: [(FrozenStr, i64); 2] = [(FrozenStr::new("a"), 1), (FrozenStr::new("b"), 2)];
/// const D: FrozenDict<FrozenStr, i64> = FrozenDict::new(&DATA);
/// assert_eq!(D.get(&FrozenStr::new("b")), Some(&2));
/// ```
pub struct FrozenDict<K: 'static, V: 'static> {
    data: &'static [(K, V)],
    index: &'static [usize],
}

impl<K: PartialEq, V: PartialEq> PartialEq for FrozenDict<K, V> {
    /// Compare stored entries in order, independently of the derived index.
    fn eq(&self, other: &Self) -> bool {
        self.data == other.data
    }
}

impl<K: Eq, V: Eq> Eq for FrozenDict<K, V> {}

// A frozen dictionary never copies an entry unless an owned read requests it.
impl<K: 'static, V: 'static> Copy for FrozenDict<K, V> {}

impl<K: 'static, V: 'static> Clone for FrozenDict<K, V> {
    /// Return another handle to the same static entries.
    fn clone(&self) -> Self {
        *self
    }
}

impl<K: 'static, V: 'static> FrozenDict<K, V> {
    /// Construct a frozen dict from baked key-value pairs.
    pub const fn new(data: &'static [(K, V)]) -> Self {
        Self { data, index: &[] }
    }

    /// Return the number of entries.
    pub const fn len(&self) -> usize {
        self.data.len()
    }

    /// Return true if the dict is empty.
    pub const fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Iterate over entries.
    pub fn iter(&self) -> core::slice::Iter<'static, (K, V)> {
        self.data.iter()
    }

    /// Return the first value for `key`, if present.
    ///
    /// Like `HashMap::get`, the probe may be any form the stored key type borrows as, so a `&'static str`- or
    /// `FrozenStr`-keyed dict answers a borrowed `str` probe that is not itself `'static`.
    pub fn get<Q>(&self, key: &Q) -> Option<&'static V>
    where
        K: Borrow<Q>,
        Q: PartialEq + ?Sized,
    {
        self.get_by(None, |stored| stored.borrow() == key)
    }

    /// Return true if `key` exists; the probe follows the same borrowing rule as [`Self::get`].
    pub fn contains_key<Q>(&self, key: &Q) -> bool
    where
        K: Borrow<Q>,
        Q: PartialEq + ?Sized,
    {
        self.get(key).is_some()
    }

    /// Return the first value matching the probe, visiting only its bucket when the probe and index share a
    /// fingerprint.
    pub fn get_by(&self, fingerprint: Option<u64>, mut matches: impl FnMut(&K) -> bool) -> Option<&'static V> {
        find(self.data, self.index, fingerprint, |(key, _)| matches(key)).map(|(_, value)| value)
    }

    /// Hash a borrowed probe once and select the first equal row from its bucket.
    pub fn get_indexed<Q>(&self, key: &Q) -> Option<&'static V>
    where
        K: Borrow<Q>,
        Q: FrozenKey + PartialEq + ?Sized,
    {
        self.get_by(Some(key.fingerprint()), |stored| stored.borrow() == key)
    }

    /// Return the underlying slice of entries.
    pub fn as_slice(&self) -> &'static [(K, V)] {
        self.data
    }
}

/// Visit candidate rows in declaration order. Without a portable fingerprint all rows are candidates.
fn find<T>(
    storage: &'static [T],
    index: &[usize],
    fingerprint: Option<u64>,
    mut matches: impl FnMut(&T) -> bool,
) -> Option<&'static T> {
    if let Some(hash) = fingerprint.filter(|_| !index.is_empty()) {
        return candidates(index, storage.len(), hash)
            .iter()
            .map(|&row| &storage[row])
            .find(|row| matches(row));
    }
    storage.iter().find(|row| matches(row))
}

impl<K: fmt::Debug, V: fmt::Debug> fmt::Debug for FrozenDict<K, V> {
    /// Format the entries as a map, like the `dict` a frozen dict was baked from.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map()
            .entries(self.data.iter().map(|(key, value)| (key, value)))
            .finish()
    }
}

impl<K: fmt::Debug, V: fmt::Debug> fmt::Display for FrozenDict<K, V> {
    /// Print a frozen dict as its `Debug` form, the printed form a `dict` has.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

/// Return whether any element of a frozen list has `needle`'s text, comparing each static element in place: no
/// element is copied or formatted (#2944).
#[must_use]
pub fn frozen_list_contains_str<T: Borrow<str> + 'static>(value: FrozenList<T>, needle: &str) -> bool {
    value.as_slice().iter().any(|item| item.borrow() == needle)
}

/// Check a frozen set for borrowed text using its baked bucket.
#[must_use]
pub fn frozen_set_contains_str<T: Borrow<str> + 'static>(value: FrozenSet<T>, needle: &str) -> bool {
    value.contains_by(Some(needle.fingerprint()), |stored| stored.borrow() == needle)
}

/// Check baked list text from a caller lending an owned string.
#[must_use]
#[allow(clippy::ptr_arg)] // Preserve the compiler-facing ABI for a seed that lends a String.
pub fn frozen_list_contains_text<T: Borrow<str> + 'static>(value: FrozenList<T>, needle: &String) -> bool {
    frozen_list_contains_str(value, needle.as_str())
}

/// Check baked set text from a caller lending an owned string.
#[must_use]
#[allow(clippy::ptr_arg)] // Preserve the compiler-facing ABI for a seed that lends a String.
pub fn frozen_set_contains_text<T: Borrow<str> + 'static>(value: FrozenSet<T>, needle: &String) -> bool {
    frozen_set_contains_str(value, needle.as_str())
}
