//! Run a program entry its project library compiled, whatever result kind the entry's frame returns.
//!
//! A program whose entry module is a module of its project's library calls the library's compiled `main` and hands its
//! value to the process report. An entry the program compiles itself gets a planned wrapper for its kind instead; this
//! trait gives a linked entry the same outcomes: an integer result selects the host exit status after normal cleanup, a
//! unit `Result` reports its error, and an async entry runs under the executor its compiled wrapper uses.

use std::fmt::Debug;
use std::future::Future;
use std::pin::Pin;
use std::process::Termination;

use crate::async_::{run_future_entry, run_result_future_entry};

/// The value a linked entry's compiled item returns, and what the process reports for it.
pub trait LinkedEntry {
    /// The result the process entry reports.
    type Report: Termination;

    /// Complete the already evaluated entry under its checked result contract and produce its report.
    fn finish(self) -> Self::Report;
}

impl LinkedEntry for () {
    type Report = ();

    /// Complete the already evaluated entry under its checked result contract.
    fn finish(self) {}
}

impl LinkedEntry for i64 {
    type Report = ();

    /// Select the integer status only after its compiled evaluator has returned.
    fn finish(self) {
        crate::finish_integer_entry(self);
    }
}

impl<E: Debug> LinkedEntry for Result<i64, E> {
    type Report = ();

    /// Consume the result and its owners at the same status boundary as a compiled entry.
    fn finish(self) {
        crate::finish_integer_entry(self);
    }
}

impl LinkedEntry for Pin<Box<dyn Future<Output = i64> + Send>> {
    type Report = ();

    /// Drive the entry before selecting its integer status.
    fn finish(self) {
        crate::run_integer_future_entry(self);
    }
}

impl<E: Debug + 'static> LinkedEntry for Pin<Box<dyn Future<Output = Result<i64, E>> + Send>> {
    type Report = ();

    /// Drive the fallible entry before consuming its result and selecting the status.
    fn finish(self) {
        crate::run_integer_future_entry(self);
    }
}

impl<E: Debug> LinkedEntry for Result<(), E> {
    type Report = Self;

    /// Complete the already evaluated entry under its checked result contract.
    fn finish(self) -> Self {
        self
    }
}

impl LinkedEntry for Pin<Box<dyn Future<Output = ()> + Send>> {
    type Report = ();

    /// Complete the already evaluated entry under its checked result contract.
    fn finish(self) {
        run_future_entry(self);
    }
}

impl<E: Debug + 'static> LinkedEntry for Pin<Box<dyn Future<Output = Result<(), E>> + Send>> {
    type Report = Result<(), E>;

    /// Complete the already evaluated entry under its checked result contract.
    fn finish(self) -> Result<(), E> {
        run_result_future_entry(self)
    }
}

/// Finish the value a linked entry returned; the process entry reports what this returns.
pub fn finish_linked_entry<T: LinkedEntry>(value: T) -> T::Report {
    value.finish()
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::pin::Pin;

    use super::finish_linked_entry;

    /// Integer values retain host status bits and refuse overflow; unit Results and futures preserve their reports.
    #[test]
    fn a_linked_entry_finishes_by_its_result_kind() {
        finish_linked_entry(());
        use crate::IntegerEntryValue;
        for (value, status) in [(0, 0), (3, 3), (256, 256), (-1, -1), (4294967295, -1)] {
            assert_eq!(value.status(), status);
            assert_eq!(Ok::<i64, String>(value).status(), status);
        }
        assert_eq!(Err::<i64, _>("failed").status(), 1);
        assert!(std::panic::catch_unwind(|| 4294967296_i64.status()).is_err());
        assert!(std::panic::catch_unwind(|| (-2147483649_i64).status()).is_err());
        assert_eq!(
            finish_linked_entry(Err::<(), _>(String::from("bad"))),
            Err(String::from("bad"))
        );
        let ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let witness = std::sync::Arc::clone(&ran);
        let unit: Pin<Box<dyn Future<Output = ()> + Send>> = Box::pin(async move {
            witness.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        finish_linked_entry(unit);
        assert!(ran.load(std::sync::atomic::Ordering::SeqCst));
        let failing: Pin<Box<dyn Future<Output = Result<(), String>> + Send>> =
            Box::pin(async { Err(String::from("late")) });
        assert_eq!(finish_linked_entry(failing), Err(String::from("late")));
    }
}
