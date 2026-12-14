/// Produce the digest error via the algorithm this library uses.
pub fn invalid_length() -> blake2::digest::InvalidLength {
    blake2::digest::InvalidLength
}

/// Accept the same error type by value across the Rust call boundary.
pub fn error_number(_: blake2::digest::InvalidLength) -> i64 {
    29
}
