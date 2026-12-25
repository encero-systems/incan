//! The peer's owner and the random source on Windows, through the unsafe OS interface forbidden by RFC 005.

use std::io;
use std::os::windows::io::{BorrowedHandle, FromRawHandle, OwnedHandle, RawHandle};

use incan_std_primitives::ownership::process_owner;

use crate::{LocalStream, peer_pid};

/// `PROCESS_QUERY_LIMITED_INFORMATION`.
const QUERY_PROCESS: u32 = 0x1000;

#[link(name = "kernel32")]
unsafe extern "system" {
    /// Open the process with this id to read whose it is; null when it cannot be opened.
    fn OpenProcess(access: u32, inherit: i32, process: u32) -> RawHandle;
    /// A constant that stands for this process and needs no closing.
    fn GetCurrentProcess() -> RawHandle;
}

#[link(name = "bcryptprimitives", kind = "raw-dylib")]
unsafe extern "system" {
    /// Fill `data` from the system's random source; 0 on failure, which no supported Windows reports.
    fn ProcessPrng(data: *mut u8, length: usize) -> i32;
}

/// The account at the other end of a connection, from the token of its process.
///
/// The connection names that process by its number, which Windows gives to another process only once nothing refers to
/// the first. The connection itself does, from the moment it is made until it is closed, so the number still leads to
/// the process that connected when that one has ended, and never to a later one.
pub(crate) fn peer_owner(stream: &LocalStream) -> io::Result<String> {
    let process = u32::try_from(peer_pid(stream)?).map_err(io::Error::other)?;
    // SAFETY: the call takes plain integers.
    let handle = unsafe { OpenProcess(QUERY_PROCESS, 0, process) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call returned a new handle that nothing else owns.
    process_owner(unsafe { OwnedHandle::from_raw_handle(handle) })
}

/// The account this process runs as, from its own token.
pub(crate) fn own_owner() -> io::Result<String> {
    // SAFETY: the call returns a constant that stands for this process and needs no closing.
    let this = unsafe { GetCurrentProcess() };
    // SAFETY: the constant stays valid for the life of the process.
    process_owner(unsafe { BorrowedHandle::borrow_raw(this) })
}

/// Fill `bytes` from the system's random source, which cannot fail on a supported Windows.
pub(crate) fn random(bytes: &mut [u8]) -> io::Result<()> {
    // SAFETY: the buffer is writable for its length.
    if unsafe { ProcessPrng(bytes.as_mut_ptr(), bytes.len()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::process::{Command, Stdio};

    use crate::{LocalListener, LocalStream, ProcessProbe, peer_owner, peer_pid};

    /// Names the socket that [`dials_and_ends`] connects to.
    const SOCKET: &str = "INCAN_TEST_DIALED_SOCKET";

    /// Not a test of its own: the process that connects and ends at once.
    #[test]
    #[ignore = "a process that another test starts"]
    fn dials_and_ends() -> std::io::Result<()> {
        match std::env::var(SOCKET) {
            Ok(path) => LocalStream::connect(&path).map(drop),
            Err(_) => Ok(()),
        }
    }

    /// A caller that ended before it was accepted is still the one its connection names, so its number cannot have
    /// passed to another process whose user would be read in its place. The number is free only after the connection.
    #[test]
    fn an_ended_caller_keeps_its_number_while_its_connection_is_open() -> Result<(), Box<dyn std::error::Error>> {
        let path = std::env::temp_dir().join(format!("incan-ended-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = LocalListener::bind(path.to_str().ok_or("the temporary folder is not Unicode")?)?;
        let mut caller = Command::new(std::env::current_exe()?)
            .args(["--ignored", "--exact", "windows_ownership::tests::dials_and_ends"])
            .env(SOCKET, &path)
            .stdout(Stdio::null())
            .spawn()?;
        let id = i64::from(caller.id());
        let ended = caller.wait()?.success();
        // The starter's own reference to the process goes too.
        drop(caller);
        let accepted = listener.accept();
        std::fs::remove_file(&path)?;
        let (connection, _) = accepted?;
        assert!(ended);
        assert_eq!(peer_pid(&connection)?, id);
        assert_eq!(peer_owner(&connection)?, peer_owner(&LocalStream::pair()?.0)?);
        assert_eq!(ProcessProbe::open(id)?.stamp()?, None);
        Ok(())
    }
}
