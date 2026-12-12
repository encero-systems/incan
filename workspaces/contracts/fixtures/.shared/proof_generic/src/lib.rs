//! An ordinary Rust Loaf that implements one closed trait instance.

/// Accept a value when the receiver implements the selected trait instance.
pub trait Select<T> {
    /// Report whether the receiver accepts the value.
    fn accepts(self, value: T) -> bool;
}

impl Select<i64> for i64 {
    fn accepts(self, value: i64) -> bool {
        self == value
    }
}
