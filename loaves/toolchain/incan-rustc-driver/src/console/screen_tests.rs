//! What a Windows console shows of a diagnostic, whatever its code page is and whether it acts on escape codes.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::io::{AsRawHandle, RawHandle};
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};

use incan_frontend::ast::Span;
use incan_frontend::diagnostics::{CompileError, format_error};

/// Makes the test below the child with a console, and names the file for what its console showed.
const REPORT: &str = "INCAN_TEST_SCREEN_REPORT";
/// `CREATE_NO_WINDOW`: a console of its own that is not shown.
const HIDDEN_CONSOLE: u32 = 0x0800_0000;
/// `STD_ERROR_HANDLE`.
const STDERR: u32 = 0xFFFF_FFF4;
/// `ENABLE_PROCESSED_OUTPUT | ENABLE_WRAP_AT_EOL_OUTPUT`, without the flag that makes a console act on escape codes.
const NO_ESCAPE_CODES: u32 = 3;
/// How many characters of the console are read, from its first cell.
const SHOWN: u32 = 8_192;

#[link(name = "kernel32")]
unsafe extern "system" {
    /// Replace one standard handle of this process; 0 on failure.
    fn SetStdHandle(slot: u32, handle: RawHandle) -> i32;
    /// Set how a console reads bytes; 0 on failure.
    fn SetConsoleOutputCP(page: u32) -> i32;
    /// Set the mode of a console; 0 on failure.
    fn SetConsoleMode(console: RawHandle, mode: u32) -> i32;
    /// Read the characters of a console from a cell on, given as a packed `COORD`; 0 on failure.
    fn ReadConsoleOutputCharacterW(output: RawHandle, text: *mut u16, count: u32, cell: u32, read: *mut u32) -> i32;
}

/// Turn a call's failure into its error.
fn done(result: i32) -> io::Result<()> {
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Print a diagnostic to a console that does not act on escape codes yet, and return what the console then shows.
fn show(console: &File, page: u32) -> io::Result<String> {
    let handle = console.as_raw_handle();
    // SAFETY: the handle stays open with `console`, and the calls take plain numbers beside it.
    unsafe {
        done(SetConsoleOutputCP(page))?;
        done(SetConsoleMode(handle, NO_ESCAPE_CODES))?;
        done(SetStdHandle(STDERR, handle))?;
    }
    let source = "größe = \"да\" + other\n";
    let start = source.find("other").unwrap_or_default();
    let error = CompileError::type_error("no such name ✓".to_owned(), Span::new(start, start + 5));
    let message = format_error("naïve.incn", source, &error);
    // The macro would print into the test harness's own capture.
    io::Write::write_all(&mut io::stderr(), message.as_bytes())?;
    let mut text = vec![0_u16; usize::try_from(SHOWN).map_err(io::Error::other)?];
    let mut read = 0;
    // SAFETY: the buffer is writable for `SHOWN` characters, and `read` is one writable integer.
    done(unsafe { ReadConsoleOutputCharacterW(handle, text.as_mut_ptr(), SHOWN, 0, &raw mut read) })?;
    text.truncate(usize::try_from(read).map_err(io::Error::other)?);
    let color = if message.contains('\u{1b}') { "colored" } else { "plain" };
    Ok(format!("{color} {}", String::from_utf16_lossy(&text)))
}

/// A diagnostic with text that is not ASCII is shown whole and without escape codes, at the code pages of an American
/// and of a Western European Windows.
#[test]
fn a_console_shows_a_diagnostic_as_text() -> Result<(), Box<dyn std::error::Error>> {
    const PAGE: &str = "INCAN_TEST_SCREEN_PAGE";
    if let Some(report) = std::env::var_os(REPORT) {
        let console = OpenOptions::new().read(true).write(true).open("CONOUT$")?;
        let shown = show(&console, std::env::var(PAGE)?.parse()?);
        std::fs::write(report, shown?)?;
        return Ok(());
    }
    let folder = tempfile::tempdir()?;
    for page in ["437", "1252"] {
        let report = folder.path().join(page);
        let status = Command::new(std::env::current_exe()?)
            .args(["a_console_shows_a_diagnostic_as_text", "--nocapture"])
            .env(REPORT, &report)
            .env(PAGE, page)
            .env_remove("NO_COLOR")
            .creation_flags(HIDDEN_CONSOLE)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        assert!(status.success());
        let shown = std::fs::read_to_string(&report)?;
        for expected in [
            "colored ",
            "type error: no such name ✓ ",
            "--> naïve.incn:1:16 ",
            "1 | größe = \"да\" + other ",
            "  |                ^^^^^ ",
        ] {
            assert!(
                shown.contains(expected),
                "code page {page}: {expected:?} is not in {shown:?}"
            );
        }
        assert!(
            !shown.contains("[0m") && !shown.contains('\u{1b}'),
            "code page {page}: {shown:?}"
        );
    }
    Ok(())
}
