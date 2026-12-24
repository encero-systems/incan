//! The processes of this computer with their command lines, on a host without a program or folder that lists them.

use std::io;

/// Every live process that this user can read, as its process id and its command line.
///
/// What a caller may rely on, on Windows:
/// - The text is the one the process was started with, unsplit and with its quotes, as its starter wrote it. Windows
///   keeps it in the process's own memory, so a program can change its own: it is a description, not a proof. A
///   character that is not valid Unicode is replaced.
/// - A process that this user may not open, such as one of the system, is left out and is no error.
/// - The list is a snapshot in no order. A process that starts during the call can be missing, one that ends during the
///   call can be in the list or not, and one that had ended before is not. An id can name another process by the time
///   it is used, so a caller that acts on one must first make sure of the process.
///
/// Every other host answers `Unsupported`; it has its own ways to list processes.
pub fn process_commands() -> io::Result<Vec<(u32, String)>> {
    host::process_commands()
}

/// The hosts that list processes in another way.
#[cfg(not(windows))]
mod host {
    use std::io;

    /// Refuse: this host has no such list here.
    pub(super) fn process_commands() -> io::Result<Vec<(u32, String)>> {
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

    /// Ask every process that opens for its command line.
    pub(super) fn process_commands() -> io::Result<Vec<(u32, String)>> {
        let mut buffer = Vec::new();
        Ok(process_ids()?
            .into_iter()
            .filter_map(|id| {
                // SAFETY: the call takes plain integers.
                let process = unsafe { OpenProcess(QUERY, 0, id) };
                if process.is_null() {
                    return None;
                }
                // SAFETY: the call returned a new handle that nothing else owns.
                let process = unsafe { OwnedHandle::from_raw_handle(process) };
                command_line(&process, &mut buffer).map(|command| (id, command))
            })
            .collect())
    }

    /// The ids of all processes. The call does not say that a list was cut, so a full one is asked for again, larger.
    fn process_ids() -> io::Result<Vec<u32>> {
        let mut ids = vec![0_u32; 1024];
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
    fn command_line(process: &OwnedHandle, buffer: &mut Vec<usize>) -> Option<String> {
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
            return Some(String::from_utf16_lossy(text));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::process_commands;

    /// A host with its own list says so.
    #[cfg(not(windows))]
    #[test]
    fn another_host_answers_unsupported() {
        assert!(process_commands().is_err_and(|error| error.kind() == std::io::ErrorKind::Unsupported));
    }

    /// This process and a child are listed with their arguments, a child that ended is not, though its handle is still
    /// open, and the system's own processes, which no user may open, do not fail the call.
    #[cfg(windows)]
    #[test]
    fn live_processes_are_listed_with_their_arguments() -> Result<(), Box<dyn std::error::Error>> {
        use std::process::{Command, Stdio};

        let own = std::process::id();
        let mark = format!("a mark é {own}");
        let mut child = Command::new("cmd.exe")
            .args(["/d", "/k", "rem", &mark])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()?;
        let listed = process_commands();
        child.kill()?;
        child.wait()?;
        let listed = listed?;
        let command = |id: u32| {
            listed
                .iter()
                .find(|(listed, _)| *listed == id)
                .map(|(_, command)| command)
        };

        let own_command = command(own).ok_or("this process is not listed")?;
        for argument in std::env::args().skip(1) {
            assert!(own_command.contains(&argument), "{own_command}");
        }
        let program = std::env::current_exe()?;
        let name = program
            .file_stem()
            .and_then(|name| name.to_str())
            .ok_or("no program name")?;
        assert!(own_command.contains(name), "{own_command}");
        let quoted = format!("\"{mark}\"");
        assert!(command(child.id()).is_some_and(|command| command.ends_with(&quoted)));
        // Process 4 is the system itself.
        assert!(command(4).is_none());
        assert!(process_commands()?.iter().all(|(id, _)| *id != child.id()));
        Ok(())
    }
}
