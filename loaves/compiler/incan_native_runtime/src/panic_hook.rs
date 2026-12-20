//! Canonical language panic reporting through the standard native hook.

use std::io::Write;

mod executable_positions;
mod native_cells;
mod position_index;
use std::panic::{self, PanicHookInfo};

/// Install canonical reporting before native entry execution, preserving unwinding and exit status.
pub(crate) fn initialize_panic_hook() {
    panic::set_hook(Box::new(report_panic));
}

/// Report the payload and an available authored Incan call site in one stderr lock.
fn report_panic(info: &PanicHookInfo<'_>) {
    let message = info.payload_as_str().unwrap_or("generated program panicked");
    let location = info.location().and_then(|location| {
        // rustc wraps the synthetic filename in a joined crate so it stays out of Rust dependency discovery.
        let name = location.file();
        let source = name
            .strip_prefix('<')
            .and_then(|path| path.strip_suffix('>'))
            .unwrap_or(name);
        source.ends_with(".incn").then_some((location, source))
    });
    // Resolve the authored position before taking stderr, so reading the table never holds other threads' output.
    let position = location.map(|(location, source)| {
        let native = (i64::from(location.line()), i64::from(location.column()));
        let caller = std::ptr::from_ref(location).addr();
        (
            source,
            executable_positions::authored(caller, source, native).unwrap_or(native),
        )
    });
    let mut stderr = std::io::stderr().lock();
    let result = match position {
        Some((source, (line, column))) => writeln!(stderr, "{message}\n  --> {source}:{line}:{column}"),
        None => writeln!(stderr, "{message}"),
    };
    if let Err(error) = result {
        panic::panic_any(format!("failed printing to stderr: {error}"));
    }
}
