//! The raises assertion of RFC 018: lowering runs the asserted expression inside the primitives' panic boundary and
//! compares the payload text it reads with the expected error category.

use incan_std_primitives::errors::__private::raise_runtime_misuse;
use incan_std_primitives::errors::panic_text;
use incan_std_primitives::strings::str_starts_with;

/// Run one deferred expression inside the panic boundary, dropping its result there. An explicit helper-call message
/// has already been evaluated by ordinary argument evaluation and is consumed only if the assertion fails.
pub fn assert_raises_value<F: FnOnce() -> R, R>(block: F, expected: String, message: String) {
    if let Some(failure) = raises_failure(block, expected) {
        finish_raises_failure(failure, message);
    }
}

/// Finish and release the invocation before a language assertion creates message loans. None means the expected
/// category matched; Some owns the exact default failure, constructed only once.
pub fn raises_failure<F: FnOnce() -> R, R>(block: F, expected: String) -> Option<String> {
    let actual = panic_text(|| drop(block()));
    if actual
        .as_ref()
        .is_some_and(|actual| actual == &expected || str_starts_with(actual, &format!("{expected}:")))
    {
        return None;
    }
    match actual {
        None => Some(format!("AssertionError: expected {expected} to be raised")),
        Some(actual) => Some(format!(
            "AssertionError: expected {expected} to be raised, got {actual}"
        )),
    }
}

/// Raise the retained default failure or its explicit-message override after lazy message evaluation has finished.
/// The caller enters this function only for a mismatch, so it never returns normally.
pub fn finish_raises_failure(failure: String, message: String) {
    if message.is_empty() {
        raise_runtime_misuse(&failure);
    }
    raise_runtime_misuse(&format!("AssertionError: {message}"));
}
