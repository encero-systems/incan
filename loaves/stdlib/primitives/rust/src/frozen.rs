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
use core::fmt;
use std::hash::{DefaultHasher, Hash, Hasher};

/// Represent an immutable string baked into the binary.
///
/// The carrier borrows a program-lifetime string and is suitable for module-level constant initializers.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FrozenStr(&'static str);

impl FrozenStr {
    /// Construct a frozen string from a program-lifetime string slice.
    pub const fn new(value: &'static str) -> Self {
        Self(value)
    }

    /// Return the underlying string slice.
    pub const fn as_str(&self) -> &'static str {
        self.0
    }

    /// Return the string length in bytes.
    pub const fn len(&self) -> usize {
        self.0.len()
    }

    /// Return whether the string is empty.
    pub const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for FrozenStr {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.0, formatter)
    }
}

impl fmt::Display for FrozenStr {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.0)
    }
}

impl AsRef<str> for FrozenStr {
    fn as_ref(&self) -> &str {
        self.0
    }
}

/// Let a frozen-text key answer a lookup through a borrowed text probe.
impl Borrow<str> for FrozenStr {
    fn borrow(&self) -> &str {
        self.0
    }
}

/// Represent immutable bytes baked into the binary.
///
/// The carrier borrows program-lifetime bytes and is suitable for module-level constant initializers.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FrozenBytes(&'static [u8]);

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
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_tuple("FrozenBytes").field(&self.0).finish()
    }
}

impl fmt::Display for FrozenBytes {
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
    fn as_ref(&self) -> &[u8] {
        self.0
    }
}

impl core::ops::Index<usize> for FrozenBytes {
    type Output = u8;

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

// Clippy can suggest eliding `'a` here, but this `IntoIterator` impl needs a named lifetime because it is referenced
// in the associated types (`Item` / `IntoIter`). Keeping `'a` explicit makes the relationship between
// `&FrozenList<T>` and the yielded `&T` clear.
#[allow(clippy::needless_lifetimes)]
impl<'a, T: 'static> IntoIterator for &'a FrozenList<T> {
    type Item = &'a T;
    type IntoIter = core::slice::Iter<'a, T>;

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

    fn into_iter(self) -> Self::IntoIter {
        self.data.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::{FrozenDict, FrozenList, FrozenSet, FrozenStr};
    use crate::collections::__private::{list_max_copy, list_min_copy};

    static NUMS: [i64; 3] = [3, 1, 4];
    static NAMES: [FrozenStr; 2] = [FrozenStr::new("a"), FrozenStr::new("b")];
    static FLOATS: [f64; 1] = [100.0];
    static ENTRIES: [(FrozenStr, f64); 1] = [(FrozenStr::new("n"), 100.0)];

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
        const NAMES: FrozenDict<&'static str, i64> = FrozenDict::new(&[("alpha", 1), ("beta", 2)], &[2, 0, 1, 0]);
        const CODES: FrozenDict<FrozenStr, i64> = FrozenDict::new(&[(FrozenStr::new("a"), 10)], &[0, 1]);
        let runtime_probe = String::from("beta");

        assert_eq!(NAMES.get(runtime_probe.as_str()), Some(&2));
        assert!(NAMES.contains_key("alpha"));
        assert!(!NAMES.contains_key("gamma"));
        assert!(NAMES.contains_key(&"alpha"));
        assert_eq!(CODES.get("a"), Some(&10));
        assert!(CODES.contains_key(&FrozenStr::new("a")));
    }

    /// Frozen slices and indexed collections retain the display of their mutable counterparts.
    #[test]
    fn frozen_values_match_mutable_display_shapes_issue1838() {
        assert_eq!(format!("{:?}", FrozenStr::new("x")), "\"x\"");
        assert_eq!(format!("{:?}", Some(FrozenStr::new("x"))), "Some(\"x\")");
        assert_eq!(format!("{}", FrozenList::new(&NAMES)), "[\"a\", \"b\"]");
        assert_eq!(format!("{}", FrozenList::new(&FLOATS)), "[100.0]");
        assert_eq!(format!("{}", FrozenSet::new(&NAMES, &[0, 0, 2, 1])), "{\"a\", \"b\"}");
        assert_eq!(format!("{}", FrozenDict::new(&ENTRIES, &[0, 1])), "{\"n\": 100.0}");
    }
}

/// Represent immutable, source-ordered elements with a baked membership index.
///
/// ```rust
/// use incan_std_primitives::frozen::FrozenSet;
///
/// const SET: FrozenSet<i64> = FrozenSet::new(&[3, 1], &[0, 2, 1, 0]);
/// assert!(SET.contains(&3));
/// ```
pub struct FrozenSet<T: 'static> {
    data: &'static [T],
    index: &'static [u64],
}

// Copying a frozen handle copies the references to its immutable elements and index.
impl<T: 'static> Copy for FrozenSet<T> {}

impl<T: 'static> Clone for FrozenSet<T> {
    /// Return another handle to the same static elements.
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: 'static> FrozenSet<T> {
    /// Construct a frozen set from static elements and the lookup index produced by the Incan compiler.
    ///
    /// The index is empty for an empty set. Otherwise it is a power-of-two table of one-based element positions,
    /// with zero marking a vacant slot. The compiler hashes each key with the pinned Rust toolchain's
    /// `DefaultHasher` and inserts positions in source order, advancing through occupied slots.
    pub const fn new(data: &'static [T], index: &'static [u64]) -> Self
    where
        T: Eq + Hash,
    {
        Self { data, index }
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

    /// Test membership using the baked index and the element's equality.
    pub fn contains(&self, item: &T) -> bool
    where
        T: Eq + Hash,
    {
        self.contains_by(item, T::eq)
    }

    /// Test membership when a borrowed probe hashes like the stored element and has a different native layout.
    #[doc(hidden)]
    pub fn contains_by<Q: Eq + Hash + ?Sized>(&self, probe: &Q, matches: fn(&T, &Q) -> bool) -> bool {
        find_indexed(self.data, self.index, probe, matches).is_some()
    }

    /// Return the underlying slice.
    pub fn as_slice(&self) -> &'static [T] {
        self.data
    }
}

impl<T: PartialEq> PartialEq for FrozenSet<T> {
    /// Compare the stored elements in their original order.
    fn eq(&self, other: &Self) -> bool {
        self.data == other.data
    }
}

impl<T: Eq> Eq for FrozenSet<T> {}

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

/// Represent immutable, source-ordered key-value pairs with a baked key index.
///
/// ```rust
/// use incan_std_primitives::frozen::{FrozenDict, FrozenStr};
///
/// const DICT: FrozenDict<FrozenStr, i64> = FrozenDict::new(
///     &[(FrozenStr::new("a"), 1), (FrozenStr::new("b"), 2)],
///     &[0, 0, 2, 1],
/// );
/// assert_eq!(DICT.get("b"), Some(&2));
/// ```
pub struct FrozenDict<K: 'static, V: 'static> {
    data: &'static [(K, V)],
    index: &'static [u64],
}

// A frozen dictionary never copies an entry unless an owned read requests it.
impl<K: 'static, V: 'static> Copy for FrozenDict<K, V> {}

impl<K: 'static, V: 'static> Clone for FrozenDict<K, V> {
    /// Return another handle to the same static entries.
    fn clone(&self) -> Self {
        *self
    }
}

impl<K: 'static, V: 'static> FrozenDict<K, V> {
    /// Construct a frozen dict from static entries and the lookup index produced by the Incan compiler.
    ///
    /// The index is empty for an empty dict. Otherwise it is a power-of-two table of one-based entry positions,
    /// with zero marking a vacant slot. The compiler hashes each key with the pinned Rust toolchain's
    /// `DefaultHasher` and inserts positions in source order, advancing through occupied slots.
    pub const fn new(data: &'static [(K, V)], index: &'static [u64]) -> Self
    where
        K: Eq + Hash,
    {
        Self { data, index }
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

    /// Return the first stored value for `key` using the baked index.
    ///
    /// Like `HashMap::get`, the probe may be any form the stored key type borrows as, so a `&'static str`- or
    /// `FrozenStr`-keyed dict answers a borrowed `str` probe that is not itself `'static`.
    pub fn get<Q>(&self, key: &Q) -> Option<&'static V>
    where
        K: Borrow<Q>,
        Q: Eq + Hash + ?Sized,
    {
        self.get_by(key, |stored, probe| stored.borrow() == probe)
    }

    /// Return true if `key` exists; the probe follows the same borrowing rule as [`Self::get`].
    pub fn contains_key<Q>(&self, key: &Q) -> bool
    where
        K: Borrow<Q>,
        Q: Eq + Hash + ?Sized,
    {
        self.get(key).is_some()
    }

    /// Lend the first matching value when the probe hashes like the stored key and has a different native layout.
    #[doc(hidden)]
    pub fn get_by<Q: Eq + Hash + ?Sized>(&self, probe: &Q, matches: fn(&K, &Q) -> bool) -> Option<&'static V> {
        find_indexed(self.data, self.index, probe, |(key, _), probe| matches(key, probe)).map(|(_, value)| value)
    }

    /// Return the underlying slice of entries.
    pub fn as_slice(&self) -> &'static [(K, V)] {
        self.data
    }
}

impl<K: PartialEq, V: PartialEq> PartialEq for FrozenDict<K, V> {
    /// Compare the stored entries in their original order.
    fn eq(&self, other: &Self) -> bool {
        self.data == other.data
    }
}

impl<K: Eq, V: Eq> Eq for FrozenDict<K, V> {}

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
///
/// Native lowering lends an Incan `str` as `&String`, so the needle keeps that type.
#[must_use]
#[allow(clippy::ptr_arg)]
pub fn frozen_list_contains_text<T: Borrow<str> + 'static>(value: FrozenList<T>, needle: &String) -> bool {
    value.as_slice().iter().any(|item| item.borrow() == needle.as_str())
}

/// Test a borrowed string against the frozen set's baked index.
#[must_use]
#[allow(clippy::ptr_arg)]
pub fn frozen_set_contains_text<T: Borrow<str> + 'static>(value: FrozenSet<T>, needle: &String) -> bool {
    value.contains_by(needle.as_str(), |stored, probe| stored.borrow() == probe)
}

/// Check only the occupied slots on the key's probe path, preserving the first matching position.
fn find_indexed<T, Q: Hash + ?Sized>(
    data: &'static [T],
    index: &[u64],
    probe: &Q,
    matches: impl Fn(&T, &Q) -> bool,
) -> Option<&'static T> {
    if index.is_empty() {
        return None;
    }
    let mut hasher = DefaultHasher::new();
    probe.hash(&mut hasher);
    let start = (hasher.finish() as usize) & (index.len() - 1);
    for slot in (start..index.len()).chain(0..start) {
        let row = index[slot].checked_sub(1)?;
        let entry = data.get(usize::try_from(row).ok()?)?;
        if matches(entry, probe) {
            return Some(entry);
        }
    }
    None
}
