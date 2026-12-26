//! The Unix side of the request console: standard descriptors.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

/// One standard stream, by its descriptor.
pub(super) const STDOUT: i32 = libc::STDOUT_FILENO;
/// One standard stream, by its descriptor.
pub(super) const STDERR: i32 = libc::STDERR_FILENO;

/// What a standard stream was before a request, under a descriptor of its own.
pub(super) struct Original(OwnedFd);

/// Open a sink that only its owner can reach when this creates it.
pub(super) fn sink(path: &Path) -> io::Result<File> {
    OpenOptions::new().create(true).append(true).mode(0o600).open(path)
}

/// Remember what a standard stream is now.
pub(super) fn original(stream: i32) -> io::Result<Original> {
    duplicate(stream).map(Original)
}

/// Point a standard stream at a sink.
pub(super) fn point(stream: i32, sink: &File) -> io::Result<()> {
    replace(sink.as_raw_fd(), stream)
}

/// Point a standard stream back at what it was.
pub(super) fn restore(stream: i32, original: &Original) -> io::Result<()> {
    replace(original.0.as_raw_fd(), stream)
}

/// Own a duplicate without taking ownership of the process's original standard descriptor.
fn duplicate(descriptor: i32) -> io::Result<OwnedFd> {
    // SAFETY: fcntl borrows the live descriptor. CLOEXEC keeps the saved stream private when rustc runs a linker.
    let copied = unsafe { libc::fcntl(descriptor, libc::F_DUPFD_CLOEXEC, 3) };
    if copied < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the successful call returned this unique descriptor, which OwnedFd closes exactly once.
    Ok(unsafe { OwnedFd::from_raw_fd(copied) })
}

/// Atomically replace a standard descriptor while leaving the supplied source handle owned by its caller.
fn replace(source: i32, destination: i32) -> io::Result<()> {
    // SAFETY: both integers name open descriptors owned by this request or the process's standard streams.
    if unsafe { libc::dup2(source, destination) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
