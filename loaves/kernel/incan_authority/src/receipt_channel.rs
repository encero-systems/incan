//! Carry runtime evidence over a launcher-owned append descriptor outside the program's console streams.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::sync::Arc;

/// Reserved environment channel containing only the inherited descriptor number.
pub const RECEIPT_DESCRIPTOR: &str = "INCAN_PROGRAM_RECEIPT_DESCRIPTOR";
/// Reserved environment channel for an explicitly selected receipt audit key.
pub const RECEIPT_AUDIT_KEY: &str = "INCAN_RECEIPT_AUDIT_KEY";

/// Open a launcher-owned journal and retain the descriptor across the immediate exec only.
pub fn bind_receipt_output(command: &mut Command, path: Option<String>) -> io::Result<()> {
    command.env_remove(RECEIPT_DESCRIPTOR);
    let Some(path) = path else {
        return Ok(());
    };
    let output = OpenOptions::new().append(true).open(path)?;
    let identity = output.metadata()?;
    command.env(
        RECEIPT_DESCRIPTOR,
        format!("{}:{}:{}", output.as_raw_fd(), identity.dev(), identity.ino()),
    );
    // The parent keeps its close-on-exec flag. Only the child clears it on the already owned descriptor.
    unsafe {
        command.pre_exec(move || {
            if libc::fcntl(output.as_raw_fd(), libc::F_SETFD, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok(())
}

/// Take the inherited append descriptor once, preventing incidental inheritance by further subprocesses.
pub fn receive_receipt_output() -> io::Result<Option<File>> {
    let descriptor = match std::env::var(RECEIPT_DESCRIPTOR) {
        Ok(value) => value,
        Err(std::env::VarError::NotPresent) => return Ok(None),
        Err(_) => return Err(invalid_descriptor()),
    };
    let fields = descriptor.split(':').collect::<Vec<_>>();
    let [fd, device, inode] = fields.as_slice() else {
        return Err(invalid_descriptor());
    };
    let descriptor = fd.parse::<i32>().map_err(|_| invalid_descriptor())?;
    let device = device.parse::<u64>().map_err(|_| invalid_descriptor())?;
    let inode = inode.parse::<u64>().map_err(|_| invalid_descriptor())?;
    if descriptor < 3 {
        return Err(invalid_descriptor());
    }
    // The descriptor is borrowed until its mode and close-on-exec flag have been checked.
    let flags = unsafe { libc::fcntl(descriptor, libc::F_GETFL) };
    if flags < 0 || flags & libc::O_APPEND == 0 || flags & libc::O_ACCMODE == libc::O_RDONLY {
        return Ok(None);
    }
    // A descendant can inherit the environment without the close-on-exec descriptor.
    let borrowed = unsafe { BorrowedFd::borrow_raw(descriptor) };
    let output = File::from(borrowed.try_clone_to_owned()?);
    let identity = output.metadata()?;
    if !identity.is_file() || identity.dev() != device || identity.ino() != inode {
        return Ok(None);
    }
    // The verified inherited descriptor belongs to the runtime. Only the close-on-exec duplicate is retained.
    drop(unsafe { OwnedFd::from_raw_fd(descriptor) });
    Ok(Some(output))
}

/// Refuse invalid launch plumbing without echoing user-controlled environment text.
fn invalid_descriptor() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "invalid receipt output descriptor")
}

/// Owned original stdout while a foreground report sends the command's ordinary output to stderr.
#[derive(Clone, Debug)]
pub struct ReportStdout(Arc<StdoutGuard>);

/// The final retained console handle restores stdout when its owner leaves the command.
#[derive(Debug)]
struct StdoutGuard(OwnedFd);

impl ReportStdout {
    /// Redirect the current CLI process and the children it starts to stderr until the guard is released.
    pub fn to_stderr() -> io::Result<Self> {
        io::stdout().flush()?;
        let original = unsafe { libc::fcntl(libc::STDOUT_FILENO, libc::F_DUPFD_CLOEXEC, 3) };
        if original < 0 {
            return Err(io::Error::last_os_error());
        }
        let guard = Self(Arc::new(StdoutGuard(unsafe { OwnedFd::from_raw_fd(original) })));
        if unsafe { libc::dup2(libc::STDERR_FILENO, libc::STDOUT_FILENO) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(guard)
    }

    /// Restore the original stdout before writing the JSON document.
    pub fn restore(&self) -> io::Result<()> {
        self.0.restore()
    }
}

impl StdoutGuard {
    /// Copy the original descriptor back onto stdout while keeping the original alive.
    fn restore(&self) -> io::Result<()> {
        io::stdout().flush()?;
        if unsafe { libc::dup2(self.0.as_raw_fd(), libc::STDOUT_FILENO) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for StdoutGuard {
    /// Restore the report's original stdout after the normal command returns.
    fn drop(&mut self) {
        let _ = self.restore();
    }
}
