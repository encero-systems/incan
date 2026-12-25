//! A tag whose every copy, hash and comparison is counted, so an Incan program can show what a loop over a set or a
//! dictionary costs per entry.
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicUsize, Ordering};

static CLONES: AtomicUsize = AtomicUsize::new(0);
static HASHES: AtomicUsize = AtomicUsize::new(0);
static EQUALS: AtomicUsize = AtomicUsize::new(0);

/// One number, counted whenever it is copied, hashed or compared.
#[derive(Debug)]
pub struct Tag {
    value: i64,
}

impl Tag {
    /// A fresh tag; making one counts nothing.
    pub fn new(value: i64) -> Tag {
        Tag { value }
    }

    /// The tag's number.
    pub fn value(&self) -> i64 {
        self.value
    }
}

impl Clone for Tag {
    fn clone(&self) -> Self {
        CLONES.fetch_add(1, Ordering::SeqCst);
        Tag { value: self.value }
    }
}

impl Hash for Tag {
    fn hash<H: Hasher>(&self, state: &mut H) {
        HASHES.fetch_add(1, Ordering::SeqCst);
        self.value.hash(state);
    }
}

impl PartialEq for Tag {
    fn eq(&self, other: &Self) -> bool {
        EQUALS.fetch_add(1, Ordering::SeqCst);
        self.value == other.value
    }
}

impl Eq for Tag {}

/// The counts so far, as `clones C hashes H equals E`.
pub fn counts() -> String {
    format!(
        "clones {} hashes {} equals {}",
        CLONES.load(Ordering::SeqCst),
        HASHES.load(Ordering::SeqCst),
        EQUALS.load(Ordering::SeqCst)
    )
}

/// Start every count again from zero.
pub fn reset() {
    CLONES.store(0, Ordering::SeqCst);
    HASHES.store(0, Ordering::SeqCst);
    EQUALS.store(0, Ordering::SeqCst);
}
