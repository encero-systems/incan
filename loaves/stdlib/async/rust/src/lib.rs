//! The Rust facet of the higher-level `async` standard library component.
//!
//! Task, timer, channel, synchronization, race and runtime entry adapters live in `incan_std_primitives`, where the
//! native runtime reaches them without depending on a higher-level standard package. This facet preserves their
//! established module paths through identity-preserving re-exports.

#![deny(clippy::unwrap_used)]

pub use incan_std_primitives::{channel, race, runtime, sync, task, time};

/// Internal re-exports used by compiler-generated code and the `std.async` sources.
///
/// These are **not** part of the user-facing stdlib API and may change alongside the compiler (toolchain-locked).
pub mod __private {
    pub use tokio;
}
