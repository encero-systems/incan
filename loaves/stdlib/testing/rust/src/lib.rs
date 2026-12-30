//! Test-marker and assertion runtime: the Rust facet of the `testing` standard library component.
//!
//! `loaves/stdlib/testing/src/testing.incn` is the source-of-truth surface API for `std.testing`. This crate implements
//! only the host-boundary functions imported directly by `std.testing`.

#![deny(clippy::unwrap_used)]

use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, Once, OnceLock, PoisonError, TryLockError};

pub use incan_lang::lang::testing::{
    RUNNER_ONLY_MARKER_NAMES, TESTING_MARKER_FIXTURE, TESTING_MARKER_MARK, TESTING_MARKER_PARAMETRIZE,
    TESTING_MARKER_RESOURCE, TESTING_MARKER_SERIAL, TESTING_MARKER_SKIP, TESTING_MARKER_SKIPIF, TESTING_MARKER_SLOW,
    TESTING_MARKER_TEST, TESTING_MARKER_TIMEOUT, TESTING_MARKER_XFAIL, TESTING_MARKER_XFAILIF,
};

/// Generic panic primitive used by `std.testing` helpers with non-`None` return types.
///
/// # Panics
///
/// Always panics with the provided `msg`.
pub fn fail_t<T>(msg: String) -> T {
    incan_std_primitives::errors::__private::raise_runtime_misuse(&msg)
}

/// Run `block` and return the text of the panic it raises, or `None` when it returns.
///
/// The primitive the native runtime's `assert_raises` also reads panics with; this keeps its `std.testing` path.
pub fn panic_text<F: FnOnce()>(block: F) -> Option<String> {
    incan_std_primitives::errors::panic_text(block)
}

/// Raise a failure `panic_text` caught again, with its text as the payload, without reporting it again: resuming the
/// unwind runs no panic hook, so a test that fails before its fixtures' teardown is reported once.
///
/// # Panics
///
/// Always unwinds with `msg` as its payload.
pub fn rethrow_t<T>(msg: String) -> T {
    std::panic::resume_unwind(Box::new(msg))
}

/// Return the canonical runtime misuse message for a runner-only `std.testing` marker.
pub fn testing_marker_runtime_misuse_message(marker: &str) -> String {
    format!("std.testing.{marker} is marker metadata for `incan test` and is not executable runtime logic")
}

/// Report misuse of compile-time testing markers at runtime.
fn marker_runtime_misuse(marker: &str) -> ! {
    incan_std_primitives::errors::__private::raise_runtime_misuse(&testing_marker_runtime_misuse_message(marker));
}

/// Marker runtime for `@std.testing.skip`.
///
/// `incan test` handles skip semantics during test discovery. Calling this at runtime is a misuse.
pub fn skip(_reason: String) {
    marker_runtime_misuse(TESTING_MARKER_SKIP);
}

/// Marker runtime for `@std.testing.skipif`.
///
/// `incan test` evaluates skipif conditions during discovery. Calling this at runtime is a misuse.
pub fn skipif(_condition: bool, _reason: String) {
    marker_runtime_misuse(TESTING_MARKER_SKIPIF);
}

/// Marker runtime for `@std.testing.test`.
///
/// `incan test` handles explicit test discovery. Calling this at runtime is a misuse.
pub fn test() {
    marker_runtime_misuse(TESTING_MARKER_TEST);
}

/// Marker runtime for `@std.testing.xfail`.
///
/// `incan test` handles xfail semantics during test discovery/execution. Calling this at runtime is a misuse.
pub fn xfail(_reason: String) {
    marker_runtime_misuse(TESTING_MARKER_XFAIL);
}

/// Marker runtime for `@std.testing.xfailif`.
///
/// `incan test` evaluates xfailif conditions during discovery. Calling this at runtime is a misuse.
pub fn xfailif(_condition: bool, _reason: String) {
    marker_runtime_misuse(TESTING_MARKER_XFAILIF);
}

/// Return the host platform identifier used by collection-time marker probes.
pub fn platform() -> String {
    std::env::consts::OS.to_string()
}

/// Runtime fallback for collection-time testing feature probes.
///
/// Runner features are only meaningful during `incan test` collection, so ordinary runtime calls return false.
pub fn feature(_name: String) -> bool {
    false
}

/// Marker runtime for `@std.testing.slow`.
///
/// `incan test` handles slow-test filtering. Calling this at runtime is a misuse.
pub fn slow() {
    marker_runtime_misuse(TESTING_MARKER_SLOW);
}

/// Marker runtime for `@std.testing.mark`.
///
/// `incan test` handles marker selection during discovery. Calling this at runtime is a misuse.
pub fn mark(_name: String) {
    marker_runtime_misuse(TESTING_MARKER_MARK);
}

/// Marker runtime for `@std.testing.resource`.
///
/// `incan test` uses resource metadata to avoid overlapping generated test batches that declare the same resource.
/// Calling this at runtime is a misuse.
pub fn resource(_name: String) {
    marker_runtime_misuse(TESTING_MARKER_RESOURCE);
}

/// Marker runtime for `@std.testing.serial`.
///
/// `incan test` uses serial metadata to run a generated test batch alone. Calling this at runtime is a misuse.
pub fn serial() {
    marker_runtime_misuse(TESTING_MARKER_SERIAL);
}

/// Marker runtime for `@std.testing.timeout`.
///
/// `incan test` uses timeout metadata when running generated test batches. Calling this at runtime is a misuse.
pub fn timeout(_duration: String) {
    marker_runtime_misuse(TESTING_MARKER_TIMEOUT);
}

/// Marker runtime for `@std.testing.fixture`.
///
/// `incan test` consumes fixture metadata during discovery. Calling this at runtime is a misuse.
pub fn fixture() {
    marker_runtime_misuse(TESTING_MARKER_FIXTURE);
}

/// Marker runtime for `@std.testing.parametrize`.
///
/// Parameter expansion is handled by `incan test`; calling this at runtime is a misuse.
pub fn parametrize<T>(_argnames: String, _argvalues: Vec<T>) {
    marker_runtime_misuse(TESTING_MARKER_PARAMETRIZE);
}

/// Parameter case wrapper for decorator metadata.
///
/// When executed outside decorator metadata, this returns the wrapped value unchanged.
pub fn param_case<T>(value: T, _marks: Vec<String>, _id: String) -> T {
    value
}

/// The directories the built-in `tmp_path` and `tmp_workdir` fixtures made in this process, removed when it exits.
static FIXTURE_DIRECTORIES: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
static FIXTURE_REMOVAL: Once = Once::new();
/// The process's working directory before any built-in fixture made a directory, where the exit hook returns to.
static FIRST_WORKING_DIRECTORY: OnceLock<Option<PathBuf>> = OnceLock::new();

/// Remove `path`, a directory built-in fixtures made, when the test process exits; registering it again does nothing. A
/// failed or panicking test is caught by the harness, which still exits through the hook, so its directories go too. A
/// process that is killed or aborts runs no hook, and its directories stay.
pub fn remove_at_exit(path: PathBuf) {
    FIXTURE_REMOVAL.call_once(|| {
        let _ = FIRST_WORKING_DIRECTORY.set(std::env::current_dir().ok());
        exit_hook::install();
    });
    let mut directories = FIXTURE_DIRECTORIES.lock().unwrap_or_else(PoisonError::into_inner);
    if !directories.contains(&path) {
        directories.push(path);
    }
}

/// Remove every directory registered with [`remove_at_exit`], and name one that stays behind on standard error. A
/// directory that is already gone is no failure. A process inside one first returns to the directory it started in,
/// because Windows does not remove a working directory.
fn remove_fixture_directories() {
    // On Windows the other threads are gone by now, and one may have ended while it held the lock.
    let mut registered = match FIXTURE_DIRECTORIES.try_lock() {
        Ok(registered) => registered,
        Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
        Err(TryLockError::WouldBlock) => {
            report("incan: the test directories of this process stay behind: their list is in use\n");
            return;
        }
    };
    let directories = std::mem::take(&mut *registered);
    let current = std::env::current_dir().ok();
    let first = FIRST_WORKING_DIRECTORY.get().and_then(Option::as_deref);
    if let Some(first) = return_directory(&directories, current.as_deref(), first) {
        let _ = std::env::set_current_dir(first);
    }
    for directory in directories {
        match std::fs::remove_dir_all(&directory) {
            Err(error) if error.kind() != ErrorKind::NotFound => {
                report(&format!(
                    "incan: the test directory {} stays behind: {error}\n",
                    directory.display()
                ));
            }
            _ => {}
        }
    }
}

/// Write a message to standard error without its lock, which a thread that has ended may still hold.
#[cfg(unix)]
fn report(message: &str) {
    if let Ok(stream) = std::os::fd::AsFd::as_fd(&std::io::stderr()).try_clone_to_owned() {
        let _ = std::fs::File::from(stream).write_all(message.as_bytes());
    }
}

/// Write a message to standard error without its lock, which a thread that has ended may still hold. A console gets
/// characters: it would show the bytes in its code page, which is rarely UTF-8.
#[cfg(windows)]
fn report(message: &str) {
    use std::ffi::c_void;
    use std::os::windows::io::{AsHandle, AsRawHandle, RawHandle};

    #[link(name = "kernel32")]
    unsafe extern "system" {
        /// Write UTF-16 text to a console; 0 when `console` is none.
        fn WriteConsoleW(
            console: RawHandle,
            text: *const u16,
            units: u32,
            written: *mut u32,
            reserved: *mut c_void,
        ) -> i32;
    }

    let Ok(stream) = std::io::stderr().as_handle().try_clone_to_owned() else {
        return;
    };
    let text = message.encode_utf16().collect::<Vec<_>>();
    let mut written = 0;
    // SAFETY: the handle is open for the call, `text` holds `units` units, and `written` is one writable integer.
    let shown = u32::try_from(text.len()).is_ok_and(|units| unsafe {
        WriteConsoleW(
            stream.as_raw_handle(),
            text.as_ptr(),
            units,
            &raw mut written,
            std::ptr::null_mut(),
        ) != 0
    });
    if !shown {
        let _ = std::fs::File::from(stream).write_all(message.as_bytes());
    }
}

#[cfg(not(windows))]
mod exit_hook {
    //! The C library's exit hook, which `std::process::exit` and a return from `main` both run.

    unsafe extern "C" {
        /// Run `callback` when the process exits.
        fn atexit(callback: extern "C" fn()) -> std::ffi::c_int;
    }

    /// Remove the fixture directories when libtest's harness ends, whether its tests passed or failed.
    pub(super) fn install() {
        // SAFETY: the callback is a plain function that captures nothing and does not unwind.
        let _ = unsafe { atexit(remove) };
    }

    /// The callback the C library runs.
    extern "C" fn remove() {
        super::remove_fixture_directories();
    }
}

#[cfg(windows)]
mod exit_hook {
    //! The loader's notice that the process ends. On Windows `std::process::exit`, with which the harness reports a
    //! failed test, does not run the C library's exit hooks, but every regular exit gives this notice to the callbacks
    //! listed in the image's `.CRT$XL*` sections.

    use std::ffi::c_void;
    use std::hint::black_box;
    use std::sync::atomic::{AtomicBool, Ordering};

    const DLL_PROCESS_DETACH: u32 = 0;

    /// One entry of the callback list. The linker sorts the list by section name between the C runtime's own `$XLA`
    /// and `$XLZ`.
    type Callback = unsafe extern "system" fn(*mut c_void, u32, *mut c_void);

    // SAFETY: the C runtime reserves this section for pointers of exactly this function type.
    #[used]
    #[unsafe(link_section = ".CRT$XLI")]
    static CALLBACK: Callback = notice;

    /// Set once a directory is registered, so the callback does nothing in any other program.
    static INSTALLED: AtomicBool = AtomicBool::new(false);

    /// Let the callback remove the fixture directories, and keep it in the linked program.
    pub(super) fn install() {
        black_box(&raw const CALLBACK);
        INSTALLED.store(true, Ordering::Release);
    }

    /// Runs on every thread start and end, and at the process's end after Windows ended the other threads.
    unsafe extern "system" fn notice(_image: *mut c_void, reason: u32, _reserved: *mut c_void) {
        if reason == DLL_PROCESS_DETACH && INSTALLED.load(Ordering::Acquire) {
            super::remove_fixture_directories();
        }
    }
}

/// Where the exit hook moves the process before removing `directories`: to `first` when the `current` working
/// directory is inside one of them, and nowhere otherwise.
fn return_directory<'a>(directories: &[PathBuf], current: Option<&Path>, first: Option<&'a Path>) -> Option<&'a Path> {
    let current = current?;
    directories
        .iter()
        .any(|directory| current.starts_with(directory))
        .then_some(first)
        .flatten()
}

/// Environment mutation fixture helper.
///
/// Values changed through this helper are restored when the helper is dropped.
pub struct TestEnv {
    previous: Vec<(String, Option<String>)>,
}

impl TestEnv {
    /// Create an environment helper with no recorded mutations.
    pub fn new() -> Self {
        Self { previous: Vec::new() }
    }

    /// Set an environment variable and remember its previous value for restoration.
    pub fn set(&mut self, key: String, value: String) {
        let old = std::env::var(&key).ok();
        self.previous.push((key.clone(), old));
        // SAFETY: process environment mutation is only sound when the caller ensures no other thread concurrently
        // reads or writes the environment. The generated runner invokes tests with libtest test-threads=1.
        unsafe { std::env::set_var(key, value) };
    }

    /// Remove an environment variable and remember its previous value for restoration.
    pub fn unset(&mut self, key: String) {
        let old = std::env::var(&key).ok();
        self.previous.push((key.clone(), old));
        // SAFETY: see `TestEnv::set`.
        unsafe { std::env::remove_var(key) };
    }

    /// Read the current process value for an environment variable.
    pub fn get(&self, key: String) -> Option<String> {
        std::env::var(key).ok()
    }
}

impl Default for TestEnv {
    /// Create the default environment helper.
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for TestEnv {
    /// Restore environment variables changed through this helper in reverse order.
    fn drop(&mut self) {
        for (key, value) in self.previous.drain(..).rev() {
            if let Some(value) = value {
                // SAFETY: see `TestEnv::set`.
                unsafe { std::env::set_var(key, value) };
            } else {
                // SAFETY: see `TestEnv::set`.
                unsafe { std::env::remove_var(key) };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::any::Any;
    use std::panic;

    use std::collections::HashSet;

    use super::{
        RUNNER_ONLY_MARKER_NAMES, TESTING_MARKER_FIXTURE, TESTING_MARKER_MARK, TESTING_MARKER_PARAMETRIZE,
        TESTING_MARKER_RESOURCE, TESTING_MARKER_SERIAL, TESTING_MARKER_SKIP, TESTING_MARKER_SKIPIF,
        TESTING_MARKER_SLOW, TESTING_MARKER_TEST, TESTING_MARKER_TIMEOUT, TESTING_MARKER_XFAIL, TESTING_MARKER_XFAILIF,
        fail_t, fixture, mark, parametrize, remove_at_exit, remove_fixture_directories, resource, return_directory,
        serial, skip, skipif, slow, test, testing_marker_runtime_misuse_message, timeout, xfail, xfailif,
    };
    use std::path::{Path, PathBuf};

    fn panic_message(payload: &(dyn Any + Send)) -> Option<&str> {
        if let Some(message) = payload.downcast_ref::<String>() {
            Some(message.as_str())
        } else {
            payload.downcast_ref::<&str>().copied()
        }
    }

    fn assert_marker_runtime_misuse<F>(marker: &str, call: F) -> Result<(), Box<dyn std::error::Error>>
    where
        F: FnOnce() + panic::UnwindSafe,
    {
        let result = panic::catch_unwind(call);
        let expected_message = testing_marker_runtime_misuse_message(marker);

        match result {
            Ok(()) => Err(std::io::Error::other(format!("{marker} marker returned instead of panicking")).into()),
            Err(payload) => {
                assert_eq!(panic_message(payload.as_ref()), Some(expected_message.as_str()));
                Ok(())
            }
        }
    }

    #[test]
    fn fail_t_panics_with_the_given_message() -> Result<(), Box<dyn std::error::Error>> {
        let result = panic::catch_unwind(|| fail_t::<()>("custom failure".to_string()));

        match result {
            Ok(()) => Err(std::io::Error::other("fail_t returned instead of panicking").into()),
            Err(payload) => {
                assert_eq!(panic_message(payload.as_ref()), Some("custom failure"));
                Ok(())
            }
        }
    }

    #[test]
    fn marker_runtime_panics_explain_runner_only_usage() -> Result<(), Box<dyn std::error::Error>> {
        assert_marker_runtime_misuse(TESTING_MARKER_TEST, test)?;
        assert_marker_runtime_misuse(TESTING_MARKER_FIXTURE, fixture)?;
        assert_marker_runtime_misuse(TESTING_MARKER_SKIP, || skip("not implemented".to_string()))?;
        assert_marker_runtime_misuse(TESTING_MARKER_SKIPIF, || skipif(true, "not implemented".to_string()))?;
        assert_marker_runtime_misuse(TESTING_MARKER_XFAIL, || xfail("known issue".to_string()))?;
        assert_marker_runtime_misuse(TESTING_MARKER_XFAILIF, || xfailif(true, "known issue".to_string()))?;
        assert_marker_runtime_misuse(TESTING_MARKER_SLOW, slow)?;
        assert_marker_runtime_misuse(TESTING_MARKER_MARK, || mark("db".to_string()))?;
        assert_marker_runtime_misuse(TESTING_MARKER_RESOURCE, || resource("db".to_string()))?;
        assert_marker_runtime_misuse(TESTING_MARKER_SERIAL, serial)?;
        assert_marker_runtime_misuse(TESTING_MARKER_TIMEOUT, || timeout("5s".to_string()))?;
        assert_marker_runtime_misuse(TESTING_MARKER_PARAMETRIZE, || {
            parametrize("value".to_string(), vec![1]);
        })?;
        Ok(())
    }

    /// The variable that hands [`a_process_uses_a_fixture_directory`] its directory and how to end.
    const ENDING: &str = "INCAN_TEST_FIXTURE_ENDING";

    /// Started by the test below as a process of its own: work inside a registered directory, then pass or fail.
    #[test]
    #[ignore = "started as a child process by a_process_that_ends_removes_its_fixture_directories"]
    fn a_process_uses_a_fixture_directory() -> Result<(), Box<dyn std::error::Error>> {
        let (ending, directory) = std::env::var(ENDING)?
            .split_once(' ')
            .map(|(ending, directory)| (ending.to_owned(), std::path::PathBuf::from(directory)))
            .ok_or("no directory")?;
        std::fs::create_dir_all(directory.join("inside"))?;
        remove_at_exit(directory.clone());
        std::env::set_current_dir(directory.join("inside"))?;
        std::fs::write("file", "x")?;
        assert_ne!(ending, "fails");
        Ok(())
    }

    /// The directory goes when the harness ends, after a passed and after a failed test, also when it was the
    /// working directory.
    #[test]
    fn a_process_that_ends_removes_its_fixture_directories() -> Result<(), Box<dyn std::error::Error>> {
        for ending in ["passes", "fails"] {
            let directory = std::env::temp_dir().join(format!("incan-test-{}-{ending}", std::process::id()));
            // A contained test has no `/dev/null` to open, so standard input is a pipe, not the null device that
            // `output` would give it.
            let ended = std::process::Command::new(std::env::current_exe()?)
                .args(["tests::a_process_uses_a_fixture_directory", "--exact", "--ignored"])
                .env(ENDING, format!("{ending} {}", directory.display()))
                .stdin(std::process::Stdio::piped())
                .output()?;
            let output = String::from_utf8_lossy(&ended.stdout);
            assert!(output.contains("running 1 test"), "{output}");
            assert_eq!(ended.status.success(), ending == "passes", "{output}");
            assert!(!directory.exists(), "{} stays behind", directory.display());
        }
        Ok(())
    }

    /// A built-in fixture's directory, with what a test wrote in it, is gone once the exit hook has run.
    #[test]
    fn fixture_directories_are_removed_at_exit() -> Result<(), Box<dyn std::error::Error>> {
        let directory = std::env::temp_dir().join(format!("incan-test-{}-removed-at-exit", std::process::id()));
        std::fs::create_dir_all(directory.join("written"))?;
        std::fs::write(directory.join("written/file"), "kept until exit")?;
        remove_at_exit(directory.clone());
        remove_at_exit(directory.clone());
        assert!(directory.is_dir());
        remove_fixture_directories();
        assert!(!directory.exists(), "{} survived the exit hook", directory.display());
        Ok(())
    }

    /// A process inside a fixture directory goes back to where it started before the directory is removed; one
    /// elsewhere stays where it is.
    #[test]
    fn the_exit_hook_leaves_a_working_directory_it_removes() {
        let fixtures = [PathBuf::from("/tmp/incan-test-7")];
        let first = Path::new("/home/dev/proj");
        let inside = Path::new("/tmp/incan-test-7/workdir");
        assert_eq!(return_directory(&fixtures, Some(inside), Some(first)), Some(first));
        assert_eq!(return_directory(&fixtures, Some(first), Some(first)), None);
        assert_eq!(return_directory(&fixtures, None, Some(first)), None);
    }

    #[test]
    fn runner_only_marker_names_are_unique() {
        let mut seen = HashSet::new();

        for marker in RUNNER_ONLY_MARKER_NAMES {
            assert!(seen.insert(marker), "duplicate std.testing marker name `{marker}`");
        }
    }
}
