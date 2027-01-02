//! Scoped corpus observations of structural bytes actually appended by the explicit model-preimage API.

use std::cell::Cell;

thread_local! {
    /// An absent observer leaves explicit capture with one check and no counter mutation.
    static CAPTURED: Cell<Option<usize>> = const { Cell::new(None) };
}

/// Measure completed structural S appends within this thread's operation, excluding the profile prefix and count.
///
/// This hidden boundary lets a consuming crate's existing corpus test observe actual capture work in its codec
/// dependency. Nested scopes count their own appends and contribute them to the enclosing scope; unwinding restores
/// the prior observer. Counts saturate at usize::MAX. No observer retains the appended bytes.
#[doc(hidden)]
pub fn measure_model_spelling_capture<T>(operation: impl FnOnce() -> T) -> (T, usize) {
    let scope = CaptureScope {
        previous: CAPTURED.with(|count| count.replace(Some(0))),
    };
    let result = operation();
    let captured = CAPTURED.with(|count| count.get().map_or(0, |bytes| bytes));
    drop(scope);
    (result, captured)
}

/// Preserve the enclosing thread-local observer even when the measured operation unwinds.
struct CaptureScope {
    previous: Option<usize>,
}

impl Drop for CaptureScope {
    /// Merge nested work into its parent, or disable measurement when the outermost operation ends.
    fn drop(&mut self) {
        CAPTURED.with(|count| {
            let captured = count.get().map_or(0, |bytes| bytes);
            count.set(self.previous.map(|previous| previous.saturating_add(captured)));
        });
    }
}

/// Charge the exact output length delta after an explicit model-preimage append completes.
pub(super) fn record(bytes: usize) {
    CAPTURED.with(|count| {
        if let Some(previous) = count.get() {
            count.set(Some(previous.saturating_add(bytes)));
        }
    });
}
