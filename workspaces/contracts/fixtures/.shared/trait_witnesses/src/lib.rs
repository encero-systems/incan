//! Native obligations for the provenance and deferral cases in #4177.

use std::sync::Mutex;

static REFERENCE: Mutex<i64> = Mutex::new(23);

/// A dependency trait whose implementations can be enumerated for closed scalar receivers.
pub trait Qualified {
    /// Return the value recognized by the provider.
    fn qualify(&self) -> i64;
}

impl Qualified for i64
where
    for<'value> &'value str: Clone,
    for<'value> &'value [u8; 2]: IntoIterator<Item = &'value u8>,
{
    /// Return the scalar after the closed higher-ranked predicate holds.
    fn qualify(&self) -> i64 {
        *self
    }
}

/// A lifetime restriction that applies only to static references.
pub trait StaticOnly {}

impl StaticOnly for &'static str {}

impl Qualified for f64
where
    for<'value> &'value str: StaticOnly,
{
    /// The higher-ranked condition must hold before native callers can use this method.
    fn qualify(&self) -> i64 {
        0
    }
}

/// A generic carrier with a lifetime-dependent implementation.
pub struct Deferred<T>(T);

impl<T> Qualified for Deferred<T>
where
    for<'value> &'value T: Clone,
{
    /// Return the witness for the native implementation after substituting its payload.
    fn qualify(&self) -> i64 {
        19
    }
}

/// Construct a receiver whose implementation still needs a native binder substitution.
pub fn deferred() -> Deferred<i64> {
    Deferred(0)
}

/// Return a native function pointer with compiler-provided Copy and Clone.
pub fn pointer() -> fn(i64) -> i64 {
    |value| value + 1
}

/// Return a tuple whose shared reference is Copy independently of its mutex.
pub fn reference() -> (&'static Mutex<i64>,) {
    (&REFERENCE,)
}

/// An alias whose layout has an unsized slice tail.
pub type Tail = [u8];
