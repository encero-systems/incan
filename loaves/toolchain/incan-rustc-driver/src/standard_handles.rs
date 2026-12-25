//! The standard handles of a Windows process, which every copy of the Rust standard library asks for at each write.

use std::ffi::c_void;
use std::io;

/// `STD_OUTPUT_HANDLE`, the slot for standard output.
pub(crate) const OUTPUT: u32 = 0xFFFF_FFF5;
/// `STD_ERROR_HANDLE`, the slot for standard error.
pub(crate) const ERROR: u32 = 0xFFFF_FFF4;

#[link(name = "kernel32")]
unsafe extern "system" {
    /// Replace one standard handle of this process; 0 on failure. The previous handle stays open.
    fn SetStdHandle(slot: u32, handle: *mut c_void) -> i32;
}

/// Put a handle value in one standard slot; 0 is a process without that stream. Whoever passes the value keeps its
/// file open while the slot holds it. C++ code keeps the handle it started with, so LLVM's own messages do not follow.
pub(crate) fn set(slot: u32, handle: usize) -> io::Result<()> {
    // SAFETY: the call only stores the value.
    if unsafe { SetStdHandle(slot, std::ptr::with_exposed_provenance_mut(handle)) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
