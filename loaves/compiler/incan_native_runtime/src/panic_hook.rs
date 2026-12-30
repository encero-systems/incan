//! Canonical language panic reporting through the standard native hook.

use std::backtrace::{Backtrace, BacktraceStatus};
use std::borrow::Cow;
use std::fmt::Display;
use std::io::Write;
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};

mod executable_positions;
#[cfg(all(target_os = "macos", target_pointer_width = "64"))]
mod mapped_image;
mod native_cells;
mod position_index;
use std::panic::{self, PanicHookInfo};

/// Whether a collected test installed the hook, so reports go through the test harness's output capture.
static CAPTURED: AtomicBool = AtomicBool::new(false);

/// Install canonical reporting before a program's entry runs, preserving unwinding and exit status. The hook is
/// installed once per process, and a program's report is written to stderr directly.
pub(crate) fn initialize_panic_hook() {
    static INSTALLED: Once = Once::new();
    INSTALLED.call_once(|| panic::set_hook(Box::new(report_panic)));
}

/// Install the same reporting before a collected test's entry runs. A test's report goes through the harness's
/// capture, as the print macros write: it appears in the failing test's own section, and a test that expects a
/// failure prints nothing.
pub(crate) fn initialize_test_panic_hook() {
    CAPTURED.store(true, Ordering::Relaxed);
    initialize_panic_hook();
}

/// Report the payload, an available authored Incan call site and any requested backtrace: in a test through the
/// harness's capture, where the sink is memory, and in a program in one stderr lock.
fn report_panic(info: &PanicHookInfo<'_>) {
    let message = info.payload_as_str().unwrap_or("generated program panicked");
    let location = info
        .location()
        .and_then(|location| Some((location, incan_source(location.file())?)));
    // Resolve the authored position before taking stderr, so reading the table never holds other threads' output.
    let position = location.map(|(location, source)| {
        let native = (i64::from(location.line()), i64::from(location.column()));
        let caller = std::ptr::from_ref(location).addr();
        (
            source.clone(),
            executable_positions::authored(caller, &source, native).unwrap_or(native),
        )
    });
    let position = position.as_ref().map(|(source, point)| (source.as_ref(), *point));
    // `RUST_BACKTRACE` asks for the frames, as it asks Rust's own hook, which this one replaces.
    let trace = Backtrace::capture();
    let frames = (trace.status() == BacktraceStatus::Captured).then_some(&trace as &dyn Display);
    if CAPTURED.load(Ordering::Relaxed) {
        let mut report = Vec::new();
        write_report(&mut report, message, position, frames);
        eprint!("{}", String::from_utf8_lossy(&report));
    } else {
        write_report(&mut std::io::stderr().lock(), message, position, frames);
    }
}

/// The Incan source a caller location names, as the position table and the report spell it, or `None` for a Rust
/// source.
///
/// rustc wraps the synthetic filename in a joined crate so it stays out of Rust dependency discovery. On Windows it
/// puts a `\` between the logical prefix a build gives a source folder and the rest of the path, where the table has
/// `/`, so a logical name is spelled with `/`. An absolute path, which no build gave a logical name, stays as the host
/// writes it.
fn incan_source(file: &str) -> Option<Cow<'_, str>> {
    let name = file
        .strip_prefix('<')
        .and_then(|path| path.strip_suffix('>'))
        .unwrap_or(file);
    if !name.ends_with(".incn") {
        return None;
    }
    if cfg!(windows) && name.contains('\\') && !std::path::Path::new(name).is_absolute() {
        return Some(Cow::Owned(name.replace('\\', "/")));
    }
    Some(Cow::Borrowed(name))
}

/// Write one panic report: the message, then the authored position when one is known, then any requested frames.
///
/// The sink may fail while the original panic is already unwinding. A failed write is dropped, so the hook never
/// raises a second panic that would abort the process instead of letting the original one unwind.
fn write_report(
    sink: &mut impl Write,
    message: &str,
    position: Option<(&str, (i64, i64))>,
    frames: Option<&dyn Display>,
) {
    let _ = match position {
        Some((source, (line, column))) => writeln!(sink, "{message}\n  --> {source}:{line}:{column}"),
        None => writeln!(sink, "{message}"),
    };
    if let Some(frames) = frames {
        let _ = writeln!(sink, "stack backtrace:\n{frames}");
    }
}

#[cfg(test)]
mod tests {
    use std::io::{self, Write};

    use super::{incan_source, write_report};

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

    /// A joined crate's name loses its marks, a logical name is spelled as the position table spells it, an absolute
    /// path stays, and a Rust source has no Incan name.
    #[test]
    fn a_source_is_named_as_the_position_table_names_it() {
        assert_eq!(
            incan_source("<source/src/main.incn>").as_deref(),
            Some("source/src/main.incn")
        );
        assert_eq!(incan_source("source/src/main.rs"), None);
        #[cfg(windows)]
        for (file, name) in [
            (
                r"source/loaves/models\src\keys.incn",
                "source/loaves/models/src/keys.incn",
            ),
            (r"<source\src\main.incn>", "source/src/main.incn"),
            (r"C:\work\main.incn", r"C:\work\main.incn"),
        ] {
            assert_eq!(incan_source(file).as_deref(), Some(name));
        }
    }

    /// A refused report returns, leaving the original panic to unwind, instead of panicking inside the hook.
    #[test]
    fn a_refused_report_returns_without_panicking() {
        let reported = std::panic::catch_unwind(|| {
            write_report(
                &mut Refusing,
                "original panic",
                Some(("main.incn", (3, 7))),
                Some(&"   0: main"),
            );
            write_report(&mut Refusing, "original panic", None, None);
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
            None,
        );
        write_report(&mut sink, "ValueError: plain", None, None);
        assert_eq!(
            String::from_utf8_lossy(&sink),
            "IndexError: index 1 out of range\n  --> source/main.incn:10:13\nValueError: plain\n"
        );
    }

    /// A requested backtrace follows the authored position, under the header Rust's own hook writes.
    #[test]
    fn a_requested_backtrace_follows_the_position() {
        let mut sink = Vec::new();
        let frames = "   0: lookup\n             at source/src/helpers.incn:5:5";
        let position = Some(("source/src/helpers.incn", (5, 5)));
        write_report(&mut sink, "IndexError: index 5", position, Some(&frames));
        let expected = "IndexError: index 5\n  --> source/src/helpers.incn:5:5\nstack backtrace:\n   0: lookup\n";
        assert_eq!(
            String::from_utf8_lossy(&sink),
            format!("{expected}             at source/src/helpers.incn:5:5\n")
        );
    }
}
