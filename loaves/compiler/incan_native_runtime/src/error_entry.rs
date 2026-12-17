//! Render an unhandled authored error at the process boundary.

use crate::{DiagnosticError, format_error};
use std::io::Write as _;

/// Report an unhandled authored failure and return process status one. A handled result continues normally.
pub fn report_entry_error<E: DiagnosticError>(result: Result<(), E>) {
    if let Err(error) = result {
        let report = format_error(&error);
        let mut output = std::io::stderr().lock();
        let _ = writeln!(output, "{report}");
        drop(output);
        drop(error);
        std::process::exit(1);
    }
}
