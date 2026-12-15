//! Canonical language panic reporting through the standard native hook.

use std::io::Write;

mod executable_positions;
use std::panic::{self, PanicHookInfo};

/// Install canonical reporting before native entry execution, preserving unwinding and exit status.
pub(crate) fn initialize_panic_hook() {
    panic::set_hook(Box::new(report_panic));
}

/// Report the payload and an available authored Incan call site in one stderr lock.
fn report_panic(info: &PanicHookInfo<'_>) {
    let message = info.payload_as_str().unwrap_or("generated program panicked");
    let location = info.location().filter(|location| location.file().ends_with(".incn"));
    let mut stderr = std::io::stderr().lock();
    let result = match location {
        Some(location) => {
            let (line, column) =
                authored_position(location).unwrap_or((i64::from(location.line()), i64::from(location.column())));
            writeln!(stderr, "{message}\n  --> {}:{line}:{column}", location.file())
        }
        None => writeln!(stderr, "{message}"),
    };
    if let Err(error) = result {
        panic::panic_any(format!("failed printing to stderr: {error}"));
    }
}

/// Open the executable's source map only for a panic that reports an Incan source location.
fn authored_position(location: &panic::Location<'_>) -> Option<(i64, i64)> {
    let rows = executable_positions::read().or_else(|| {
        let path = std::env::var_os("INCAN_NATIVE_POSITION_MAP")?;
        std::fs::read_to_string(path).ok()
    })?;
    let native = (i64::from(location.line()), i64::from(location.column()));
    let mut nearest = None;
    for row in rows.lines() {
        let Some((file, values)) = row.split_once('\t') else {
            continue;
        };
        if file != location.file() {
            continue;
        }
        let mut values = values.split('\t').map(str::parse::<i64>);
        let mut point = || Some((values.next()?.ok()?, values.next()?.ok()?));
        let authored_start = point()?;
        let authored_end = point()?;
        let native_start = point()?;
        let native_end = point()?;
        if native_start > native {
            break;
        }
        nearest = Some(if native < native_end {
            authored_start
        } else {
            let line = native.0 - native_end.0 + authored_end.0;
            let column = if native.0 == native_end.0 {
                native.1 - native_end.1 + authored_end.1
            } else {
                native.1
            };
            (line, column)
        });
    }
    nearest
}
