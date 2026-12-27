//! Finish integer program values after their checked evaluator and executor have returned.

use std::fmt::Debug;
use std::io::Write;

use incan_lang::lang::conventions::program_exit_status;

/// A checked integer entry's direct result or Result payload; only these shapes may select a process status.
pub trait IntegerEntryValue {
    /// Consume every owned payload before returning the status; errors retain native main's Debug report.
    fn status(self) -> i32;
}

impl IntegerEntryValue for i64 {
    /// Preserve all host exit bits, and name an out-of-range dynamic value in its panic.
    fn status(self) -> i32 {
        program_exit_status(self)
            .unwrap_or_else(|| panic!("program entry exit status {self} is outside the 32-bit range"))
    }
}

impl<E: Debug> IntegerEntryValue for Result<i64, E> {
    /// Render and release an error before the process boundary, just as a unit Result's Termination does.
    fn status(self) -> i32 {
        match self {
            Ok(value) => value.status(),
            Err(error) => {
                eprintln!("Error: {error:?}");
                1
            }
        }
    }
}

/// Finish only after the evaluator's owners and any executor scope have been released. Explicitly flush standard
/// streams before the existing host exit operation, which does not unwind Rust owners or flush Rust's stdout buffer.
pub fn finish_integer_entry<T: IntegerEntryValue>(value: T) {
    let _ = std::io::stdout().flush();
    let status = value.status();
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    std::process::exit(status);
}
