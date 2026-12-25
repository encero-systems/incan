//! The Windows side of the request console: standard handles.
//!
//! LLVM's own messages do not follow a changed handle (see [`crate::standard_handles`]) and go to the stream the
//! process started with; rustc's and the driver's do follow, and so does the output of every program started with an
//! inherited stream.

use std::fs::{File, OpenOptions};
use std::io::{self, Seek};
use std::mem::ManuallyDrop;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::Path;

use incan_platform_clock::create_private;

use crate::standard_handles;

/// One standard stream, by its slot.
pub(super) const STDOUT: u32 = standard_handles::OUTPUT;
/// One standard stream, by its slot.
pub(super) const STDERR: u32 = standard_handles::ERROR;

/// What a standard stream was before a request: the handle's value, which stays open and may be absent.
pub(super) struct Original(usize);

/// Open a sink that only its owner can reach when this creates it. A file system that keeps no access rights gets an
/// ordinary file, as it does on Unix.
pub(super) fn sink(path: &Path) -> io::Result<File> {
    let name = path
        .to_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "a console path is not Unicode"))?;
    match create_private(name) {
        Ok(_) => {}
        Err(error) if matches!(error.kind(), io::ErrorKind::AlreadyExists | io::ErrorKind::Unsupported) => {}
        Err(error) => return Err(error),
    }
    OpenOptions::new().create(true).append(true).open(path)
}

/// Empty the file that this process has as its error stream; a stream that is no file stays as it is.
///
/// Oven starts the resident compiler with a file there, for what LLVM writes past the request's own file, and shows the
/// file's end when the process dies during a request. Emptied before each request, the file holds what that request
/// left and cannot grow over the process's life. Call this only while no request has the stream.
pub(crate) fn empty_error_file() -> io::Result<()> {
    let handle = io::stderr().as_raw_handle();
    if handle.is_null() {
        return Ok(());
    }
    // SAFETY: the process keeps its error handle open, and `ManuallyDrop` leaves it open here.
    let mut file = ManuallyDrop::new(unsafe { File::from_raw_handle(handle) });
    let is_written = file.metadata().is_ok_and(|found| found.is_file() && found.len() > 0);
    if is_written {
        file.set_len(0)?;
        // LLVM writes at the position that every copy of this handle shares.
        file.rewind()?;
    }
    Ok(())
}

/// Remember what a standard stream is now.
pub(super) fn original(stream: u32) -> io::Result<Original> {
    let handle = match stream {
        STDOUT => io::stdout().as_raw_handle(),
        _ => io::stderr().as_raw_handle(),
    };
    Ok(Original(handle.expose_provenance()))
}

/// Point a standard stream at a sink, which must stay open until [`restore`].
pub(super) fn point(stream: u32, sink: &File) -> io::Result<()> {
    standard_handles::set(stream, sink.as_raw_handle().expose_provenance())
}

/// Point a standard stream back at what it was.
pub(super) fn restore(stream: u32, original: &Original) -> io::Result<()> {
    standard_handles::set(stream, original.0)
}
