//! Native declarations for the #1224 collision contracts. The witnesses require Rust's own foreign ADTs and re-exports.

pub use std::collections::HashMap as NativeMap;
pub use std::fs::read as read_bytes;
pub use std::option::Option as NativeOption;
pub use std::result::Result as NativeResult;

/// A nominal outcome with an owned payload and no error variant.
pub struct Result<T>(T);

impl<T: Copy> Result<T> {
    /// Copy the retained scalar payload for the consumer.
    pub fn value(&self) -> T {
        self.0
    }
}

/// A nominal carrier whose payload is always present.
pub struct Option<T>(T);

impl<T: Copy> Option<T> {
    /// Copy the retained scalar payload for the consumer.
    pub fn value(&self) -> T {
        self.0
    }
}

/// The foreign encoder's single copied payload.
pub struct Vec<T>(T);

impl<T: Copy> Vec<T> {
    /// Return the nominal outcome from this encoder.
    pub fn to_vec(&self) -> Result<T> {
        Result(self.0)
    }
}

/// Encodes the number of bytes in the probe text.
pub struct Encoding;

impl Encoding {
    /// Create an empty receiver for the contract.
    pub fn new() -> Self {
        Self
    }

    /// Report the byte length in the foreign carrier.
    pub fn encode(&self, label: &str) -> Vec<i64> {
        Vec(i64::try_from(label.len()).unwrap_or(i64::MAX))
    }
}

/// Encodes a supplied token count.
pub struct Tokenizer;

impl Tokenizer {
    /// Create an empty receiver for the contract.
    pub fn new() -> Self {
        Self
    }

    /// Keep the numeric input in the foreign carrier.
    pub fn encode(&self, tokens: i64) -> Vec<i64> {
        Vec(tokens)
    }
}

/// A stateless lookup with an owned numeric argument and result.
pub struct HashMap;

impl HashMap {
    /// Create an empty receiver for the contract.
    pub fn new() -> Self {
        Self
    }

    /// Return the successor in the foreign option carrier.
    pub fn get(&self, key: i64) -> Option<i64> {
        Option(key + 1)
    }
}

/// Return a nominal result from the unrelated read API.
pub fn read() -> Result<i64> {
    Result(17)
}

/// Keep both standard carrier layers around the byte buffer.
pub fn native_bytes() -> NativeResult<NativeOption<std::vec::Vec<u8>>, i64> {
    Ok(Some(vec![2, 4, 6]))
}

pub use std::panic::set_hook as install_hook;

/// A same-named foreign function whose argument and result are ordinary integers.
pub fn set_hook(value: i64) -> i64 {
    value + 1
}

/// Compare a native owned path, consumed by the call, with the supplied text without copying either value.
pub fn path_matches(path: std::path::PathBuf, expected: &str) -> bool {
    path == std::path::Path::new(expected)
}

/// Compare a native owned OS string, consumed by the call, with the supplied text without copying either value.
pub fn os_matches(path: std::ffi::OsString, expected: &str) -> bool {
    path == std::ffi::OsStr::new(expected)
}

/// Observe a native shared path view without creating an owned path.
pub fn path_view_matches(path: &std::path::Path, expected: &str) -> bool {
    path == std::path::Path::new(expected)
}

/// Observe a native shared OS string view without creating an owned string.
pub fn os_view_matches(path: &std::ffi::OsStr, expected: &str) -> bool {
    path == std::ffi::OsStr::new(expected)
}
