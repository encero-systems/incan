//! A key part for the data Loaf's tests that counts how often it is compared.
//!
//! The hashed collections compare a key each time a search finds it, so the count of comparisons is the count of
//! searches that found a present key. Equality and hashing both read only the wrapped value, so equal keys always hash
//! equally.

use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicI64, Ordering};

/// Comparisons made since the last reset, across every key.
static COMPARISONS: AtomicI64 = AtomicI64::new(0);

/// An integer that counts each comparison of two of its values.
#[derive(Debug, Clone)]
pub struct CountedId {
    value: i64,
}

impl CountedId {
    /// Wrap `value`.
    pub fn new(value: i64) -> Self {
        Self { value }
    }

    /// The wrapped value.
    pub fn value(&self) -> i64 {
        self.value
    }
}

impl PartialEq for CountedId {
    fn eq(&self, other: &Self) -> bool {
        COMPARISONS.fetch_add(1, Ordering::Relaxed);
        self.value == other.value
    }
}

impl Eq for CountedId {}

impl Hash for CountedId {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.value.hash(state);
    }
}

/// The comparisons made since the last [`reset_comparisons`].
pub fn comparisons() -> i64 {
    COMPARISONS.load(Ordering::Relaxed)
}

/// Start counting comparisons from zero.
pub fn reset_comparisons() {
    COMPARISONS.store(0, Ordering::Relaxed);
}
