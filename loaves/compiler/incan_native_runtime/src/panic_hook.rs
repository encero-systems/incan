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
    write_report(&mut std::io::stderr().lock(), message, position);
}

/// Write one panic report: the message, then the authored position when one is known.
///
/// The sink may fail while the original panic is already unwinding. A failed write is dropped, so the hook never
/// raises a second panic that would abort the process instead of letting the original one unwind.
fn write_report(sink: &mut impl Write, message: &str, position: Option<(&str, (i64, i64))>) {
    let _ = match position {
        Some((source, (line, column))) => writeln!(sink, "{message}\n  --> {source}:{line}:{column}"),
        None => writeln!(sink, "{message}"),
    };
}

#[cfg(test)]
mod tests {
    use std::io::{self, Write};

    use super::write_report;

    /// A sink that refuses every write, as stderr does once its reader has closed the pipe.
    struct Refusing;

    impl Write for Refusing {
        fn write(&mut self, _bytes: &[u8]) -> io::Result<usize> {
            Err(io::Error::from(io::ErrorKind::BrokenPipe))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// A refused report returns, leaving the original panic to unwind, instead of panicking inside the hook.
    #[test]
    fn a_refused_report_returns_without_panicking() {
        let reported = std::panic::catch_unwind(|| {
            write_report(&mut Refusing, "original panic", Some(("main.incn", (3, 7))));
            write_report(&mut Refusing, "original panic", None);
        });
        assert!(reported.is_ok());
    }

    /// A report names the message and, below it, the authored position when one is known.
    #[test]
    fn a_report_names_the_message_and_its_authored_position() {
        let mut sink = Vec::new();
        write_report(
            &mut sink,
            "IndexError: index 1 out of range",
            Some(("source/main.incn", (10, 13))),
        );
        write_report(&mut sink, "ValueError: plain", None);
        assert_eq!(
            String::from_utf8_lossy(&sink),
            "IndexError: index 1 out of range\n  --> source/main.incn:10:13\nValueError: plain\n"
        );
    }
}
