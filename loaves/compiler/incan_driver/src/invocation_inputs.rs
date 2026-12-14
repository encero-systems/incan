//! Request-owned inputs used by the native compiler and the threads it joins before answering a caller.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Mutex;

/// A resident invocation's executable, temporary directory and compiler-side settings.
pub struct InvocationInputs {
    /// The issuing Oven that can reopen staged peer data.
    pub oven: String,
    /// The caller's absolute temporary directory.
    pub temporary: String,
    /// Named settings selected for this invocation.
    pub environment: BTreeMap<String, String>,
}

static ACTIVE: Mutex<Option<InvocationInputs>> = Mutex::new(None);

/// Own one resident activation until all its compiler threads have returned.
pub struct InvocationScope;

impl InvocationScope {
    /// Install request data for compiler threads without mutating their process environment.
    pub fn enter(inputs: InvocationInputs) -> Self {
        *ACTIVE.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(inputs);
        Self
    }
}

impl Drop for InvocationScope {
    /// Release every owned request value, including on an unwinding failure.
    fn drop(&mut self) {
        *ACTIVE.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }
}

/// A compiler-side request setting, or the environment in the short-lived CLI process.
pub fn setting(name: &str) -> Option<OsString> {
    let active = ACTIVE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    match active.as_ref() {
        Some(inputs) => inputs.environment.get(name).map(OsString::from),
        None => std::env::var_os(name),
    }
}

/// The Oven selected by this activation to read reopened namespace peers.
pub fn peer_reader() -> Option<OsString> {
    let active = ACTIVE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    match active.as_ref() {
        Some(inputs) => Some(OsString::from(&inputs.oven)),
        None => std::env::var_os("INCAN_GRAPH_PEER_READER"),
    }
}

/// The request's temporary location, shared by its compiler threads for the life of the invocation.
pub fn temporary_root() -> PathBuf {
    let active = ACTIVE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    match active.as_ref() {
        Some(inputs) => PathBuf::from(&inputs.temporary),
        None => std::env::temp_dir(),
    }
}
