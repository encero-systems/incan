//! Run a program entry its project library compiled, whatever result kind the entry's frame returns.
//!
//! A program whose entry module is a module of its project's library calls the library's compiled `main` and hands its
//! value to the process report. An entry the program compiles itself gets a planned wrapper for its kind instead; this
//! trait gives a linked entry the same outcomes: an integer result is ignored as an integer `main`'s wrapper ignores
//! it, a unit `Result` reports its error, and an async entry runs under the executor its compiled wrapper uses.

use std::fmt::Debug;
use std::future::Future;
use std::pin::Pin;
use std::process::Termination;

use crate::async_::{run_future_entry, run_result_future_entry};

/// The value a linked entry's compiled item returns, and what the process reports for it.
pub trait LinkedEntry {
    /// The result the process entry reports.
    type Report: Termination;

    /// Finish the entry and produce its report.
    fn finish(self) -> Self::Report;
}

impl LinkedEntry for () {
    type Report = ();

    fn finish(self) {}
}

impl LinkedEntry for i64 {
    type Report = ();

    fn finish(self) {}
}

impl<E: Debug> LinkedEntry for Result<(), E> {
    type Report = Self;

    fn finish(self) -> Self {
        self
    }
}

impl LinkedEntry for Pin<Box<dyn Future<Output = ()> + Send>> {
    type Report = ();

    fn finish(self) {
        run_future_entry(self);
    }
}

impl<E: Debug + 'static> LinkedEntry for Pin<Box<dyn Future<Output = Result<(), E>> + Send>> {
    type Report = Result<(), E>;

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

    /// A unit, integer or unit-`Result` entry reports its own value; an async entry's future runs to its result.
    #[test]
    fn a_linked_entry_finishes_by_its_result_kind() {
        finish_linked_entry(());
        finish_linked_entry(7_i64);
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
