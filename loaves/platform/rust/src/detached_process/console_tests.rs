//! The console of a test process: its three standard streams, what it shows and what is typed into it.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::io::{AsRawHandle, RawHandle};

/// Names the file that receives what the console showed, for a test that cannot see the console.
pub(super) const REPORT: &str = "INCAN_TEST_CONSOLE_REPORT";
/// `STD_INPUT_HANDLE`, `STD_OUTPUT_HANDLE` and `STD_ERROR_HANDLE`.
const SLOTS: [u32; 3] = [0xFFFF_FFF6, 0xFFFF_FFF5, 0xFFFF_FFF4];
/// `KEY_EVENT`.
const KEY_EVENT: u16 = 1;
/// How many characters of the console are read, from its first cell.
const SHOWN: usize = 16_384;

/// `INPUT_RECORD` holding a `KEY_EVENT_RECORD`.
#[repr(C)]
struct KeyRecord {
    kind: u16,
    down: i32,
    repeat: u16,
    key: u16,
    scan: u16,
    character: u16,
    control: u32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    /// Replace one standard handle of this process; 0 on failure.
    fn SetStdHandle(slot: u32, handle: RawHandle) -> i32;
    /// Put records in a console's input; 0 on failure.
    fn WriteConsoleInputW(input: RawHandle, records: *const KeyRecord, count: u32, written: *mut u32) -> i32;
    /// Read the characters of a console from a cell on, given as a packed `COORD`; 0 on failure.
    fn ReadConsoleOutputCharacterW(output: RawHandle, text: *mut u16, count: u32, cell: u32, read: *mut u32) -> i32;
}

/// This process's console, open while its standard streams are.
pub(super) struct Console {
    input: File,
    output: File,
}

impl Console {
    /// Open the console this process is attached to and make it the three standard streams.
    pub(super) fn take() -> io::Result<Self> {
        let open = |name: &str| OpenOptions::new().read(true).write(true).open(name);
        let console = Self {
            input: open("CONIN$")?,
            output: open("CONOUT$")?,
        };
        for (slot, stream) in SLOTS
            .into_iter()
            .zip([&console.input, &console.output, &console.output])
        {
            // SAFETY: the call stores the value of a handle that stays open with `console`.
            if unsafe { SetStdHandle(slot, stream.as_raw_handle()) } == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(console)
    }

    /// Type `text`, a key down for each character.
    pub(super) fn enter(&self, text: &str) -> io::Result<()> {
        let records = text
            .encode_utf16()
            .map(|character| KeyRecord {
                kind: KEY_EVENT,
                down: 1,
                repeat: 1,
                key: 0,
                scan: 0,
                character,
                control: 0,
            })
            .collect::<Vec<_>>();
        let count = u32::try_from(records.len()).map_err(io::Error::other)?;
        let mut written = 0;
        // SAFETY: `records` holds `count` whole records, and `written` is one writable integer.
        let done = unsafe { WriteConsoleInputW(self.input.as_raw_handle(), records.as_ptr(), count, &raw mut written) };
        if done == 0 || written != count {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// What the console shows, which also goes to the file that [`REPORT`] names.
    pub(super) fn text(&self) -> io::Result<String> {
        let mut text = vec![0_u16; SHOWN];
        let mut read = 0;
        let count = u32::try_from(text.len()).map_err(io::Error::other)?;
        // SAFETY: the buffer is writable for `count` characters, and `read` is one writable integer.
        let done = unsafe {
            ReadConsoleOutputCharacterW(self.output.as_raw_handle(), text.as_mut_ptr(), count, 0, &raw mut read)
        };
        if done == 0 {
            return Err(io::Error::last_os_error());
        }
        text.truncate(usize::try_from(read).map_err(io::Error::other)?);
        let shown = String::from_utf16_lossy(&text);
        let shown = shown.split_whitespace().collect::<Vec<_>>().join(" ");
        if let Some(report) = std::env::var_os(REPORT) {
            std::fs::write(report, &shown)?;
        }
        Ok(shown)
    }
}
