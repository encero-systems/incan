//! The peer's owner and the random source on Windows, through the unsafe OS interface forbidden by RFC 005.

use std::io;
use std::os::windows::io::{FromRawHandle, OwnedHandle, RawHandle};

use incan_std_primitives::ownership::process_owner;

use crate::{LocalStream, peer_pid};

/// `PROCESS_QUERY_LIMITED_INFORMATION`.
const QUERY_PROCESS: u32 = 0x1000;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn OpenProcess(access: u32, inherit: i32, process: u32) -> RawHandle;
}

#[link(name = "bcryptprimitives", kind = "raw-dylib")]
unsafe extern "system" {
    fn ProcessPrng(data: *mut u8, length: usize) -> i32;
}

/// The account at the other end of a connection, from the token of its process.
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

/// Fill `bytes` from the system's random source, which cannot fail on a supported Windows.
pub(crate) fn random(bytes: &mut [u8]) -> io::Result<()> {
    // SAFETY: the buffer is writable for its length.
    if unsafe { ProcessPrng(bytes.as_mut_ptr(), bytes.len()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
