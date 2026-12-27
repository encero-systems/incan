//! A console that a test closes as a terminal closes a tab.
//!
//! A console window is no way to close one: where consoles open in a terminal program, the window that
//! `GetConsoleWindow` names is a stand-in that takes a close message and does nothing. A pseudoconsole is closed by a
//! call, has no window, and sends the same close event to every process attached to it, whatever the terminal is.

use super::ROLE;
use std::ffi::{OsStr, c_void};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::path::Path;
use std::ptr::{null, null_mut};

/// The size of the console in characters.
#[repr(C)]
#[derive(Clone, Copy)]
struct Size {
    columns: i16,
    rows: i16,
}

/// `STARTUPINFOEXW`: how the process starts, with the list that names its console.
#[repr(C)]
struct Startup {
    /// The size of this value in bytes.
    size: u32,
    /// The names of a desktop and a title, left to the system.
    names: [usize; 3],
    /// The place, size and colors of a window, left to the system.
    window: [u32; 7],
    /// `STARTF_USESTDHANDLES` with no handles, so that the process does not take this one's streams.
    flags: u32,
    show: u32,
    reserved: usize,
    streams: [usize; 3],
    /// The attribute list.
    attributes: *mut c_void,
}

/// `PROCESS_INFORMATION`.
#[repr(C)]
struct Started {
    process: RawHandle,
    thread: RawHandle,
    process_id: u32,
    thread_id: u32,
}

/// `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE`.
const PSEUDOCONSOLE: usize = 0x0002_0016;
/// `STARTF_USESTDHANDLES`.
const USE_STREAMS: u32 = 0x100;
/// `EXTENDED_STARTUPINFO_PRESENT` and `CREATE_UNICODE_ENVIRONMENT`.
const FLAGS: u32 = 0x0008_0000 | 0x0000_0400;
/// How long a closed starter may take to end, in milliseconds.
const PATIENCE: u32 = 10_000;

#[link(name = "kernel32")]
unsafe extern "system" {
    /// Make a console that reads `input` and draws on `output`; negative on failure.
    fn CreatePseudoConsole(size: Size, input: RawHandle, output: RawHandle, flags: u32, made: *mut *mut c_void) -> i32;
    /// Close the console, which sends the close event to the processes attached to it.
    fn ClosePseudoConsole(console: *mut c_void);
    /// Prepare a list for `count` attributes, or only give the bytes it needs when `list` is null; 0 on failure.
    fn InitializeProcThreadAttributeList(list: *mut c_void, count: u32, flags: u32, bytes: *mut usize) -> i32;
    /// Set one attribute of the list; 0 on failure.
    fn UpdateProcThreadAttribute(
        list: *mut c_void,
        flags: u32,
        attribute: usize,
        value: *const c_void,
        bytes: usize,
        previous: *mut c_void,
        returned: *mut usize,
    ) -> i32;
    /// End the use of a prepared list.
    fn DeleteProcThreadAttributeList(list: *mut c_void);
    /// Start a program; 0 on failure.
    fn CreateProcessW(
        program: *const u16,
        arguments: *mut u16,
        process_rights: *const c_void,
        thread_rights: *const c_void,
        inherit: i32,
        flags: u32,
        environment: *const c_void,
        folder: *const u16,
        startup: *const Startup,
        started: *mut Started,
    ) -> i32;
    /// Wait until the object is signaled, at most `milliseconds`; 0 once it is.
    fn WaitForSingleObject(object: RawHandle, milliseconds: u32) -> u32;
    /// Read the exit code of a process that has ended; 0 on failure.
    fn GetExitCodeProcess(process: RawHandle, code: *mut u32) -> i32;
}

/// An open pseudoconsole, closed with this value.
struct Console(*mut c_void);

impl Drop for Console {
    /// Close the console, and with it what still runs there.
    fn drop(&mut self) {
        // SAFETY: the console is open and closed once, here. Its output is drained by a thread of its own.
        unsafe { ClosePseudoConsole(self.0) };
    }
}

/// A copy of the test program in a console of its own that can be closed.
pub(super) struct ClosingConsole {
    console: Console,
    process: OwnedHandle,
    /// What would be typed. A console whose input ends closes itself.
    _typed: io::PipeWriter,
}

/// `text` as Windows takes it, with its end mark.
fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain([0]).collect()
}

/// The error of the last call when `succeeded` is 0.
fn checked(succeeded: i32) -> io::Result<()> {
    if succeeded == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

impl ClosingConsole {
    /// Start a copy that plays `role`, with `paths` as further environment variables.
    pub(super) fn start(role: &str, paths: &[(&str, &Path)]) -> io::Result<Self> {
        // ---- The console, whose drawing is read and dropped, since a full pipe would stop it ----
        let (input, typed) = io::pipe()?;
        let (mut drawn, output) = io::pipe()?;
        let mut made = null_mut();
        let size = Size { columns: 80, rows: 25 };
        // SAFETY: both handles are open for the call, which duplicates them, and `made` can be written.
        let result = unsafe { CreatePseudoConsole(size, input.as_raw_handle(), output.as_raw_handle(), 0, &mut made) };
        if result < 0 {
            return Err(io::Error::from_raw_os_error(result));
        }
        let console = Console(made);
        drop(output);
        std::thread::spawn(move || io::copy(&mut drawn, &mut io::sink()));

        // ---- The program, its arguments and its environment ----
        let program = wide(std::env::current_exe()?.as_os_str());
        let mut arguments = wide(OsStr::new(
            "copy detached_process::survival_tests::a_copy_plays_its_role --exact --nocapture",
        ));
        let mut environment: Vec<u16> = Vec::new();
        let given = paths.iter().map(|(name, path)| (OsStr::new(name), path.as_os_str()));
        for (name, value) in given.chain([(OsStr::new(ROLE), OsStr::new(role))]) {
            environment.extend(name.encode_wide().chain([u16::from(b'=')]).chain(wide(value)));
        }
        for (name, value) in std::env::vars_os() {
            environment.extend(name.encode_wide().chain([u16::from(b'=')]).chain(wide(&value)));
        }
        environment.push(0);

        // ---- The start, with the console as the list's one attribute ----
        let mut bytes = 0;
        // SAFETY: without a list the call only writes the size that one needs.
        unsafe { InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut bytes) };
        let mut list = vec![0_usize; bytes.div_ceil(size_of::<usize>())];
        let attributes = list.as_mut_ptr().cast::<c_void>();
        // SAFETY: the list has the size the system asked for.
        checked(unsafe { InitializeProcThreadAttributeList(attributes, 1, 0, &mut bytes) })?;
        let startup = Startup {
            size: u32::try_from(size_of::<Startup>()).map_err(io::Error::other)?,
            names: [0; 3],
            window: [0; 7],
            flags: USE_STREAMS,
            show: 0,
            reserved: 0,
            streams: [0; 3],
            attributes,
        };
        let mut started = Started {
            process: null_mut(),
            thread: null_mut(),
            process_id: 0,
            thread_id: 0,
        };
        // SAFETY: the list is prepared and the console open; this attribute is the console itself, not a place it is
        // in.
        let set = checked(unsafe {
            UpdateProcThreadAttribute(
                attributes,
                0,
                PSEUDOCONSOLE,
                console.0,
                size_of::<*mut c_void>(),
                null_mut(),
                null_mut(),
            )
        });
        let result = set.and_then(|()| {
            // SAFETY: every text ends in its mark, and all that is pointed to lives through the call.
            checked(unsafe {
                CreateProcessW(
                    program.as_ptr(),
                    arguments.as_mut_ptr(),
                    null(),
                    null(),
                    0,
                    FLAGS,
                    environment.as_ptr().cast(),
                    null(),
                    &startup,
                    &mut started,
                )
            })
        });
        // SAFETY: the list was prepared above and is not used after this.
        unsafe { DeleteProcThreadAttributeList(attributes) };
        result?;
        // SAFETY: the start gave both handles to this process, which owns each once.
        let (process, thread) = unsafe {
            (
                OwnedHandle::from_raw_handle(started.process),
                OwnedHandle::from_raw_handle(started.thread),
            )
        };
        drop(thread);
        Ok(Self {
            console,
            process,
            _typed: typed,
        })
    }

    /// Close the console and return the exit code of the program that was started in it.
    pub(super) fn close(self) -> io::Result<i32> {
        drop(self.console);
        // SAFETY: the process handle is open.
        if unsafe { WaitForSingleObject(self.process.as_raw_handle(), PATIENCE) } != 0 {
            return Err(io::Error::other("the program outlived its console"));
        }
        let mut code = 0;
        // SAFETY: the handle is open and `code` can be written.
        checked(unsafe { GetExitCodeProcess(self.process.as_raw_handle(), &mut code) })?;
        Ok(code.cast_signed())
    }
}
