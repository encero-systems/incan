//! The processes of this computer with their arguments, on a host without a program or folder that lists them.

use std::io;

/// Every live process that this user can read, as its process id and its arguments.
///
/// What a caller may rely on, on Windows:
/// - Windows keeps one command line for a process, as its starter wrote it. The arguments are that text split by the
///   system's own rules, so each is what a program started by the standard library was given. The first is the program
///   as the starter spelled it, which need not be a whole path.
/// - The text lies in the process's own memory, so a program can change its own: it is a description, not a proof. A
///   character that is not valid Unicode is replaced.
/// - A process that this user may not open, such as one of the system, or that keeps no command line is left out and is
///   no error.
/// - The list is a snapshot in no order. A process that starts during the call can be missing, one that ends during the
///   call can be in the list or not, and one that had ended before is not. An id can name another process by the time
///   it is used, so a caller that acts on one must first make sure of the process.
///
/// Every other host answers `Unsupported`; it has its own ways to list processes.
pub fn process_arguments() -> io::Result<Vec<(u32, Vec<String>)>> {
    host::process_arguments()
}

/// The hosts that list processes in another way.
#[cfg(not(windows))]
mod host {
    use std::io;

    /// Refuse: this host has no such list here.
    pub(super) fn process_arguments() -> io::Result<Vec<(u32, Vec<String>)>> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this host lists its processes in another way",
        ))
    }
}

/// The Windows side: the system's list of ids, and a question to each process.
#[cfg(windows)]
mod host {
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};

    /// `PROCESS_QUERY_LIMITED_INFORMATION`: the least right that reads a command line.
    const QUERY: u32 = 0x1000;
    /// `ProcessCommandLineInformation`: a text header followed by the text it points at.
    const COMMAND_LINE: i32 = 60;
    /// `STATUS_INFO_LENGTH_MISMATCH`: the buffer is too small, and the needed size was given.
    const TOO_SMALL: i32 = 0xC000_0004_u32.cast_signed();

    /// `UNICODE_STRING`: a length in bytes, a capacity and the text.
    #[repr(C)]
    struct TextHeader {
        length: u16,
        capacity: u16,
        text: *const u16,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        /// Fill `ids` with the ids of all processes and `used` with the bytes written; 0 on failure.
        fn K32EnumProcesses(ids: *mut u32, size: u32, used: *mut u32) -> i32;
        /// Open a process; null when it is gone or may not be opened.
        fn OpenProcess(access: u32, inherit: i32, process: u32) -> RawHandle;
        /// Load a library, or find it when it is loaded; null on failure.
        fn LoadLibraryExW(name: *const u16, reserved: RawHandle, flags: u32) -> RawHandle;
        /// The address of a library's function; null when it has none of that name.
        fn GetProcAddress(library: RawHandle, name: *const std::ffi::c_char) -> *mut c_void;
        /// Free a block that another call allocated.
        fn LocalFree(block: *mut c_void) -> *mut c_void;
    }

    #[link(name = "ntdll")]
    unsafe extern "system" {
        /// Read one kind of information about a process; negative on failure.
        fn NtQueryInformationProcess(
            process: RawHandle,
            kind: i32,
            information: *mut c_void,
            size: u32,
            needed: *mut u32,
        ) -> i32;
    }

    /// `LOAD_LIBRARY_SEARCH_SYSTEM32`: take a library from the system's own folder and nowhere else.
    const SYSTEM_FOLDER: u32 = 0x800;

    /// `CommandLineToArgvW`: split a zero-ended command line that is not empty. The one block returned holds the
    /// pointers and the texts; null on failure.
    type Splitter = unsafe extern "system" fn(command: *const u16, count: *mut i32) -> *mut *mut u16;

    /// The system's splitter. Its library is loaded by the first call and stays: linking it would make every start of
    /// a program that has this function milliseconds longer, also when the program never lists a process.
    fn splitter() -> io::Result<Splitter> {
        let library: Vec<u16> = "shell32.dll\0".encode_utf16().collect();
        // SAFETY: the name is zero-ended, and the reserved argument is null as the call requires.
        let library = unsafe { LoadLibraryExW(library.as_ptr(), std::ptr::null_mut(), SYSTEM_FOLDER) };
        if library.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the library is loaded and never released, and the name is zero-ended.
        let function = unsafe { GetProcAddress(library, c"CommandLineToArgvW".as_ptr()) };
        if function.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the system documents this function under this name with exactly this signature.
        Ok(unsafe { std::mem::transmute::<*mut c_void, Splitter>(function) })
    }

    /// Ask every process that opens for its command line, and split it.
    pub(super) fn process_arguments() -> io::Result<Vec<(u32, Vec<String>)>> {
        let splitter = splitter()?;
        let mut buffer = Vec::new();
        Ok(process_ids(1024)?
            .into_iter()
            .filter_map(|id| {
                // SAFETY: the call takes plain integers.
                let process = unsafe { OpenProcess(QUERY, 0, id) };
                if process.is_null() {
                    return None;
                }
                // SAFETY: the call returned a new handle that nothing else owns.
                let process = unsafe { OwnedHandle::from_raw_handle(process) };
                let command = command_line(&process, &mut buffer)?;
                Some((id, split(splitter, command)?))
            })
            .collect())
    }

    /// Split a command line by the system's rules, or nothing when it cannot be split.
    fn split(splitter: Splitter, mut command: Vec<u16>) -> Option<Vec<String>> {
        // The system answers an empty text with the name of the calling program.
        if command.first().is_none_or(|&unit| unit == 0) {
            return None;
        }
        command.push(0);
        let mut count = 0;
        // SAFETY: the text is zero-ended and not empty, and `count` is one writable integer.
        let block = unsafe { splitter(command.as_ptr(), &raw mut count) };
        if block.is_null() {
            return None;
        }
        let arguments = (0..usize::try_from(count).unwrap_or(0))
            .map(|index| {
                // SAFETY: the block starts with `count` pointers, each to a zero-ended text in the same block.
                let text = unsafe { *block.add(index) };
                let length = (0..)
                    .take_while(|&at| {
                        // SAFETY: every unit up to the closing zero lies in the block.
                        unsafe { *text.add(at) != 0 }
                    })
                    .count();
                // SAFETY: the text has `length` units before its closing zero.
                String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, length) })
            })
            .collect();
        // SAFETY: the call returned the block, which is freed once and not used again.
        unsafe { LocalFree(block.cast()) };
        Some(arguments)
    }

    /// The ids of all processes. The call does not say that a list was cut, so a full one is asked for again, larger.
    /// The first try has room for `room` ids, at least one.
    pub(super) fn process_ids(room: usize) -> io::Result<Vec<u32>> {
        let mut ids = vec![0_u32; room.max(1)];
        loop {
            let size = u32::try_from(size_of_val(ids.as_slice())).map_err(io::Error::other)?;
            let mut used = 0;
            // SAFETY: the buffer is writable for the size given, and `used` is one writable integer.
            if unsafe { K32EnumProcesses(ids.as_mut_ptr(), size, &raw mut used) } == 0 {
                return Err(io::Error::last_os_error());
            }
            if used < size {
                ids.truncate(usize::try_from(used).map_err(io::Error::other)? / size_of::<u32>());
                return Ok(ids);
            }
            ids.resize(ids.len() * 2, 0);
        }
    }

    /// The command line of an open process, or nothing when it has ended or keeps none. The buffer is made of words
    /// that align the header, and is kept for the next process.
    fn command_line(process: &OwnedHandle, buffer: &mut Vec<usize>) -> Option<Vec<u16>> {
        if buffer.is_empty() {
            buffer.resize(512, 0);
        }
        loop {
            let size = size_of_val(buffer.as_slice());
            let mut needed = 0;
            // SAFETY: the handle is open, the buffer is writable for the size given and aligned for the header.
            let status = unsafe {
                NtQueryInformationProcess(
                    process.as_raw_handle(),
                    COMMAND_LINE,
                    buffer.as_mut_ptr().cast(),
                    u32::try_from(size).ok()?,
                    &raw mut needed,
                )
            };
            let needed = usize::try_from(needed).ok()?;
            if status == TOO_SMALL && needed > size {
                buffer.resize(needed.div_ceil(size_of::<usize>()), 0);
                continue;
            }
            if status < 0 {
                return None;
            }
            // SAFETY: a successful call wrote a header at the start of the buffer, which is aligned for it.
            let header = unsafe { buffer.as_ptr().cast::<TextHeader>().read() };
            if header.text.is_null() || header.length == 0 {
                return None;
            }
            // SAFETY: the header names `length` bytes of text that the same call wrote into the buffer behind it.
            let text = unsafe { std::slice::from_raw_parts(header.text, usize::from(header.length) / 2) };
            return Some(text.to_vec());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::process_arguments;

    /// A host with its own list says so.
    #[cfg(not(windows))]
    #[test]
    fn another_host_answers_unsupported() {
        assert!(process_arguments().is_err_and(|error| error.kind() == std::io::ErrorKind::Unsupported));
    }

    /// Marks a run of the test program that only waits, as the child of the test below.
    #[cfg(windows)]
    const WAIT: &str = "INCAN_TEST_LISTED_CHILD";

    /// The child: it waits until its input closes. A run without the mark does nothing.
    #[cfg(windows)]
    #[test]
    fn a_listed_child_waits() -> std::io::Result<()> {
        if std::env::var_os(WAIT).is_some() {
            std::io::stdin().read_line(&mut String::new())?;
        }
        Ok(())
    }

    /// A list that does not fit is asked for again until it does: from room for one id, this process and one started
    /// after many others are both in it, and no id is there twice.
    #[cfg(windows)]
    #[test]
    fn a_list_that_was_cut_is_asked_for_again() -> Result<(), Box<dyn std::error::Error>> {
        let mut child = std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", "process_list::tests::a_listed_child_waits"])
            .env(WAIT, "1")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()?;
        let listed = super::host::process_ids(1);
        let known = [std::process::id(), child.id(), 4];
        drop(child.stdin.take());
        child.wait()?;
        let mut listed = listed?;
        for id in known {
            assert!(listed.contains(&id), "{id} is missing among {}", listed.len());
        }
        let count = listed.len();
        listed.sort_unstable();
        listed.dedup();
        assert_eq!(listed.len(), count);
        Ok(())
    }

    /// Every argument arrives as it was given, with spaces, quotes, a colon or a backslash at its end. A child that
    /// ended is not listed, though its handle is still open, and the system's own processes do not fail the call.
    #[cfg(windows)]
    #[test]
    fn live_processes_are_listed_with_their_arguments() -> Result<(), Box<dyn std::error::Error>> {
        use std::process::{Command, Stdio};

        let find = |id: u32| -> std::io::Result<Option<Vec<String>>> {
            let listed = process_arguments()?.into_iter().find(|(listed, _)| *listed == id);
            Ok(listed.map(|(_, arguments)| arguments))
        };
        assert_eq!(find(std::process::id())?, Some(std::env::args().collect()));
        // Process 4 is the system itself.
        assert_eq!(find(4)?, None);
        let program = std::env::current_exe()?;
        for last in [
            "--owner-scope=plain:1/a.lock",
            "--owner-scope=my folder:1/a.lock",
            "--owner-scope=my folder:",
            "--owner-scope=q\" x:1",
            "--owner-scope=my end\\",
            "é ",
            "",
        ] {
            let mut child = Command::new(&program)
                .args(["a_listed_child_waits", "--skip", last])
                .env(WAIT, "1")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()?;
            let listed = find(child.id());
            child.kill()?;
            child.wait()?;
            let program = program.to_str().ok_or("the program's path is not Unicode")?;
            let given = [program, "a_listed_child_waits", "--skip", last].map(str::to_owned);
            assert_eq!(listed?.as_deref(), Some(given.as_slice()));
            assert_eq!(find(child.id())?, None);
        }
        Ok(())
    }
}
