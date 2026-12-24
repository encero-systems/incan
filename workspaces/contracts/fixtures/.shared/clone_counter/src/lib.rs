//! Test-only copy counting, for programs that show which of their operations copy a value.
//!
//! Every clone of a `Token` adds one to a process-wide counter, and `clones()` reads it. A program prints the counter
//! after each step, so a step that lends its value adds nothing and a step that copies adds one per token copied.

use std::sync::atomic::{AtomicI64, Ordering};

static CLONES: AtomicI64 = AtomicI64::new(0);

/// A value whose every copy is counted.
#[derive(Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Token {
    value: i64,
}

impl Token {
    /// The token's value.
    pub fn value(&self) -> i64 {
        self.value
    }
}

impl Clone for Token {
    /// Copy the token and count the copy.
    fn clone(&self) -> Token {
        CLONES.fetch_add(1, Ordering::SeqCst);
        Token { value: self.value }
    }
}

/// A new token holding `value`; creating one is not a copy.
pub fn token(value: i64) -> Token {
    Token { value }
}

/// How many token copies were made so far.
pub fn clones() -> i64 {
    CLONES.load(Ordering::SeqCst)
}
