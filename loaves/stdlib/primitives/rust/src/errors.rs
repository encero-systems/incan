//! Runtime error helpers for compiled Incan code.
//!
//! Rust remains necessary here because the current native ABI represents thrown Incan errors as Rust panics.
//!
//! The semantic core (`incan_lang`) owns the canonical error taxonomy + formatting (`IncanError`). The runtime
//! (`incan_std_primitives`) provides convenience helpers to *raise* those errors as panics, keeping the
//! compiler/runtime user-facing text aligned.

use core::fmt::Write as _;
use core::fmt::{self, Display};

use incan_lang::errors::{ErrorKind, IncanError, ZeroDivisionOperation};
use incan_lang::lang;

/// Raise a `ValueError` with the canonical `ValueError: ...` prefix.
#[cold]
#[track_caller]
pub fn raise_value_error(message: &str) -> ! {
    raise(IncanError::with_message(ErrorKind::ValueError, message))
}

/// Raise a runtime error (implemented as a panic) with canonical formatting.
#[cold]
#[track_caller]
pub fn raise(err: impl Display) -> ! {
    if caller::active() {
        std::panic::panic_any(caller::RuntimeFailure(err.to_string()));
    }
    panic!("{err}");
}

/// Compiler-only runtime helpers used by compiled Incan code.
#[doc(hidden)]
pub mod __private {
    /// Raise an explicit panic-hosted runtime-misuse boundary.
    ///
    /// This is reserved for generated or stdlib-backed surfaces that are intentionally not ordinary Incan
    /// exceptions, such as runner-only markers or proc-macro-backed decorator placeholders that cannot execute as
    /// normal runtime functions. Keep these behind named helpers so compiled code does not embed ad hoc `panic!`
    /// stubs inline.
    #[cold]
    #[track_caller]
    pub fn raise_runtime_misuse(message: &str) -> ! {
        panic!("{message}");
    }
}

/// Raise a canonical `Kind: ...` error without allocating an intermediate `String`.
#[cold]
#[track_caller]
pub fn raise_kind_fmt(kind: ErrorKind, msg: fmt::Arguments<'_>) -> ! {
    if caller::active() {
        std::panic::panic_any(caller::RuntimeFailure(error_string_kind_fmt(kind, msg)));
    }
    panic!("{}: {}", lang::errors::as_str(kind), msg);
}

/// Format a canonical `Kind: ...` error into a `String` (single-pass; no intermediate `String`s).
pub fn error_string_kind_fmt(kind: ErrorKind, msg: fmt::Arguments<'_>) -> String {
    let mut out = String::with_capacity(lang::errors::as_str(kind).len() + 2 + 64);
    // Writing to String cannot fail.
    let _ = write!(&mut out, "{}: {}", lang::errors::as_str(kind), msg);
    out
}

/// Raise a `TypeError` with a canonical `TypeError: ...` prefix.
#[cold]
#[track_caller]
pub fn raise_type_error(msg: &str) -> ! {
    raise(IncanError::with_message(ErrorKind::TypeError, msg))
}

/// Raise an `IndexError` with a canonical `IndexError: ...` prefix.
#[cold]
#[track_caller]
pub fn raise_index_error(msg: &str) -> ! {
    raise(IncanError::with_message(ErrorKind::IndexError, msg))
}

/// Raise `IndexError: pop from empty list` (Python-compatible empty `list.pop()`).
#[cold]
#[track_caller]
pub fn raise_list_pop_empty() -> ! {
    raise(IncanError::list_pop_empty())
}

/// Raise `ValueError: value not found in list`.
#[cold]
#[track_caller]
pub fn raise_list_value_not_found() -> ! {
    raise(IncanError::list_value_not_found())
}

/// Raise a `KeyError` with a canonical `KeyError: ...` prefix.
#[cold]
#[track_caller]
pub fn raise_key_error(msg: &str) -> ! {
    raise(IncanError::with_message(ErrorKind::KeyError, msg))
}

/// Raise a canonical `ZeroDivisionError` carrying the message for the operator and operand family that met the zero
/// divisor (`division by zero`, `integer division or modulo by zero`, `float division by zero`, ...).
#[cold]
#[track_caller]
pub fn raise_zero_division(operation: ZeroDivisionOperation) -> ! {
    raise(IncanError::zero_division(operation))
}

/// Raise a Python-like JSON serialization error.
///
/// Mirrors Python's `json.dumps(...)` behavior (a `TypeError` with a canonical message).
#[cold]
#[track_caller]
pub fn raise_json_serialization_error(type_name: &str) -> ! {
    raise(IncanError::json_not_serializable(type_name))
}

/// Format a Python-like JSON decode error as a `String`.
///
/// This is useful in APIs that return `Result<T, String>` rather than panicking.
pub fn json_decode_error_string(err: impl Display) -> String {
    error_string_kind_fmt(ErrorKind::JsonDecodeError, format_args!("{err}"))
}

/// Raise a Python-like JSON decode error (panic) with a canonical `JSONDecodeError: ...` prefix.
#[cold]
#[track_caller]
pub fn raise_json_decode_error(message: &str) -> ! {
    raise(IncanError::json_decode_error(message))
}

/// Run `block` and return the text of the panic it raises, or `None` when it returns.
///
/// A panic payload is a type-erased `Box<dyn Any + Send>` with no Incan type, so the payload is read here: a `String`
/// or `&str` payload yields its text, any other payload an empty string.
pub fn panic_text<F: FnOnce()>(block: F) -> Option<String> {
    let payload = std::panic::catch_unwind(std::panic::AssertUnwindSafe(block)).err()?;
    let text = match payload.downcast::<String>() {
        Ok(text) => *text,
        Err(payload) => payload
            .downcast_ref::<&str>()
            .map_or_else(String::new, |text| (*text).to_string()),
    };
    Some(text)
}

/// Shared error and unwind policy for Rust-hosted Incan caller facets.
pub mod caller {
    use std::any::Any;
    use std::cell::Cell;
    use std::fmt;
    use std::future::{Future, poll_fn};
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::pin::pin;
    use std::task::Poll;

    /// Boundary support schema linked into the generated caller artifact.
    pub const VERSION: &str = "1";

    thread_local! {
        static ACTIVE: Cell<bool> = const { Cell::new(false) };
    }

    /// Preserve the normal Incan panic text for entry points without a Rust caller boundary.
    pub(super) fn active() -> bool {
        ACTIVE.get()
    }

    /// A compiler-owned runtime failure within a caller scope, distinct from a foreign panic with the same text.
    pub(super) struct RuntimeFailure(pub(super) String);

    /// Checked provenance of one caller export. The receipt identity selects the published public source map.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct CallerSite {
        /// The Loaf that published the export.
        pub package: &'static str,
        /// The caller namespace's public export name.
        pub export: &'static str,
        /// The full public path the Rust host uses to select the export.
        pub path: &'static str,
        /// The checked Incan function at its declaration.
        pub function: &'static str,
        /// The source-map anchor when the compiler retained one.
        pub source: &'static str,
        /// The Oven caller-unit receipt identity.
        pub receipt: &'static str,
    }

    /// A boundary failure category. The function's declared result carries domain errors separately.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum CallerErrorKind {
        /// An Incan runtime operation raised a language error.
        Runtime,
        /// An explicitly selected projection failed to convert a value.
        Conversion,
        /// The host could not satisfy the export's service requirement.
        Capability,
        /// The selected artifacts failed their version or ABI compatibility check.
        Version,
        /// An unwind from compiled Incan or Rust code outside the language error primitives.
        Panic,
    }

    /// One boundary failure with the source and build that the caller can inspect.
    #[derive(Debug, PartialEq, Eq)]
    pub struct CallerError {
        /// The distinction the caller can match without inspecting text.
        pub kind: CallerErrorKind,
        /// The authored export and its verified build identity.
        pub site: CallerSite,
        /// Human-readable detail from the failed boundary operation.
        pub message: String,
    }

    impl fmt::Display for CallerError {
        /// Render the source and receipt alongside the typed boundary failure.
        fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(
                out,
                "{} ({}, {}; receipt {}): {:?}: {}",
                self.site.path, self.site.function, self.site.source, self.site.receipt, self.kind, self.message
            )
        }
    }

    impl std::error::Error for CallerError {}

    /// Restore the previous caller state after a nested call or unwind.
    struct Scope(bool);

    impl Drop for Scope {
        /// Keep the language's ordinary panic payload at the host's other entry points.
        fn drop(&mut self) {
            ACTIVE.set(self.0);
        }
    }

    /// Contain unwinding without changing the host's panic hook or the declared return type.
    pub fn call<T>(site: CallerSite, operation: impl FnOnce() -> T) -> Result<T, CallerError> {
        let scope = Scope(ACTIVE.replace(true));
        let outcome = catch_unwind(AssertUnwindSafe(operation));
        drop(scope);
        outcome.map_err(|payload| from_panic(site, payload.as_ref()))
    }

    /// Contain each poll of the Incan future using the host's current task and waker.
    pub async fn call_async<T>(site: CallerSite, future: impl Future<Output = T>) -> Result<T, CallerError> {
        let mut future = pin!(future);
        poll_fn(|context| match call(site, || future.as_mut().poll(context)) {
            Ok(Poll::Pending) => Poll::Pending,
            Ok(Poll::Ready(value)) => Poll::Ready(Ok(value)),
            Err(error) => Poll::Ready(Err(error)),
        })
        .await
    }

    /// Validate one checked provider operation against the host's existing invocation policy before calling it.
    pub fn require_capability(site: CallerSite, request: &str, scope: &[&str]) -> Result<(), CallerError> {
        let refusal = call(site, || crate::authority::provider_refusal(request, scope))?;
        if refusal.is_empty() {
            return Ok(());
        }
        Err(CallerError {
            kind: CallerErrorKind::Capability,
            site,
            message: refusal,
        })
    }

    /// Classify the payload by its native identity, regardless of the host's panic text.
    fn from_panic(site: CallerSite, payload: &(dyn Any + Send)) -> CallerError {
        let (kind, message) = if let Some(runtime) = payload.downcast_ref::<RuntimeFailure>() {
            (CallerErrorKind::Runtime, runtime.0.as_str())
        } else {
            let message = payload
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| payload.downcast_ref::<&str>().copied())
                .unwrap_or("non-text panic payload");
            (CallerErrorKind::Panic, message)
        };
        CallerError {
            kind,
            site,
            message: message.to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::panic_text;

    /// A block that returns has no panic text; a text payload is read whole, and any other payload as empty text.
    #[test]
    fn panic_text_reads_text_payloads() {
        assert_eq!(panic_text(|| {}), None);
        assert_eq!(
            panic_text(|| std::panic::panic_any(String::from("ValueError: owned"))),
            Some(String::from("ValueError: owned"))
        );
        assert_eq!(
            panic_text(|| std::panic::panic_any("static text")),
            Some(String::from("static text"))
        );
        assert_eq!(panic_text(|| std::panic::panic_any(7_i64)), Some(String::new()));
    }
}
