//! A downstream implementation on a fundamental wrapper around a crate-owned payload.

/// Payload whose enclosing Box can be cloned.
pub struct Payload(i64);

impl Clone for Box<Payload> {
    /// Copy the payload into an independent allocation.
    fn clone(&self) -> Self {
        Box::new(Payload(self.0))
    }
}

/// Construct the boxed payload without supplying a Clone implementation on Payload itself.
pub fn new_payload() -> Box<Payload> {
    Box::new(Payload(9))
}

/// Observe the value preserved by cloning the Box.
pub fn read_payload(value: &Box<Payload>) -> i64 {
    value.0
}
