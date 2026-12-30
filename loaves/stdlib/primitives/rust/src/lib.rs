//! Native foundations required by the Incan-authored primitive standard package.

#![deny(clippy::unwrap_used, clippy::expect_used)]
#![cfg_attr(
    incan_unstable_library,
    feature(fn_traits, ptr_metadata, rustc_attrs, tuple_trait, unboxed_closures)
)]

pub mod authority;
/// Multi-pattern matching of logical path bytes in a borrowed native buffer.
pub mod byte_patterns;
// The seed builds the stable primitives closure. The candidate admits this module with its declared Rust features.
#[cfg(incan_unstable_library)]
#[doc(hidden)]
pub mod callable;
pub mod channel;
pub mod collections;
pub mod crumb;
pub mod directory;
pub mod errors;
pub mod file;
pub mod file_mode;
pub mod file_status;
pub mod filesystem;
pub mod frozen;
pub mod held_files;
mod image_load;
pub mod iter;
#[doc(hidden)]
pub mod json;
pub mod links;
pub mod locking;
pub mod mapping;
pub mod num;
mod os_text;
pub mod ownership;
pub mod path_spelling;
mod pipes;
mod positions;
pub mod program_files;
pub mod race;
pub mod reflection;
pub mod runtime;
pub mod strings;
pub mod sync;
pub mod task;
pub mod time;
pub mod tree_removal;
pub use incan_crumb_codec::unicode_names;
pub mod validation;

// The one comparison of environment names lives with the grants that decide by it.
pub use incan_authority::environment_names::{environment_name_key, same_environment_name};
pub use os_text::{
    environment_bytes_named, environment_bytes_text, os_bytes_contain_nul, os_string_bytes, os_string_from_bytes,
    validate_os_bytes,
};
pub use reflection::{HasClassName, HasFieldInfo, HasFieldValueReflection, HasTypeClassName};

/// Internal re-exports used by compiler-generated code and primitive async sources.
///
/// These are toolchain-locked implementation details rather than user-facing standard-library API.
pub mod __private {
    #[cfg(all(target_os = "linux", target_pointer_width = "64", target_endian = "little"))]
    pub use crate::image_load::main_executable_load_bias;
    #[cfg(windows)]
    pub use crate::image_load::main_executable_path;
    #[cfg(all(windows, target_pointer_width = "64"))]
    pub use crate::image_load::{main_executable_base, main_executable_headers};
    #[cfg(all(target_os = "macos", target_pointer_width = "64"))]
    pub use crate::image_load::{main_executable_load_commands, main_executable_mapped_segment, main_executable_slide};
    pub use tokio;
}
