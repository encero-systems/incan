//! Native foundations required by the Incan-authored primitive standard package.

#![deny(clippy::unwrap_used, clippy::expect_used)]
#![cfg_attr(
    incan_unstable_library,
    feature(fn_traits, ptr_metadata, random, rustc_attrs, tuple_trait, unboxed_closures)
)]

pub mod authority;
// The seed builds the stable primitives closure. The candidate admits this module with its declared Rust features.
#[cfg(incan_unstable_library)]
#[doc(hidden)]
pub mod callable;
pub mod channel;
pub mod collections;
pub mod crumb;
pub mod errors;
pub mod file;
pub mod frozen;
pub mod iter;
pub mod locking;
pub mod mapping;
pub mod num;
mod positions;
mod receipt_redaction;
pub mod receipts;
pub mod reflection;
pub mod strings;
pub mod sync;
pub mod task;
pub mod time;
pub use incan_crumb_codec::unicode_names;
pub mod validation;

pub use reflection::{HasClassName, HasFieldInfo, HasFieldValueReflection, HasTypeClassName};

/// Internal re-exports used by compiler-generated code and primitive async sources.
///
/// These are toolchain-locked implementation details rather than user-facing standard-library API.
pub mod __private {
    pub use tokio;
}
