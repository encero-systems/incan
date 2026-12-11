//! Request-scoped Unix console descriptors. The serial worker restores its original descriptors before replying,
//! including after a caught panic, so diagnostics cannot become a later request's output.

use std::fs::OpenOptions;
use std::io::{self, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

/// Saved original descriptors, restored before the request's completion frame is sent.
pub(crate) struct Capture {
    stdout: OwnedFd,
    stderr: OwnedFd,
    cwd: Option<PathBuf>,
    restored: bool,
}

impl Capture {
    /// Open private append-only sinks and redirect only this serialized request's process console.
    pub(crate) fn open(stdout: &Path, stderr: &Path, cwd: &Path) -> io::Result<Self> {
        Self::redirect(stdout, stderr, Some(cwd))
    }

    /// Keep a contained native compiler in the project directory its owner selected on spawn.
    pub(crate) fn open_current(stdout: &Path, stderr: &Path) -> io::Result<Self> {
        Self::redirect(stdout, stderr, None)
    }

    /// Replace the streams and change directory only for requests that supply a new working directory.
    fn redirect(stdout: &Path, stderr: &Path, cwd: Option<&Path>) -> io::Result<Self> {
        let out = OpenOptions::new().create(true).append(true).mode(0o600).open(stdout)?;
        let err = OpenOptions::new().create(true).append(true).mode(0o600).open(stderr)?;
        io::stdout().flush()?;
        io::stderr().flush()?;
        let saved = Self {
            stdout: duplicate(libc::STDOUT_FILENO)?,
            stderr: duplicate(libc::STDERR_FILENO)?,
            cwd: cwd.map(|_| std::env::current_dir()).transpose()?,
            restored: false,
        };
        if let Some(cwd) = cwd {
            std::env::set_current_dir(cwd)?;
        }
        replace(out.as_raw_fd(), libc::STDOUT_FILENO)?;
        replace(err.as_raw_fd(), libc::STDERR_FILENO)?;
        Ok(saved)
    }

    /// Restore every process resource, preserving the first failure so the worker can retire before another request.
    pub(crate) fn restore(mut self) -> io::Result<()> {
        self.restored = true;
        self.restore_resources()
    }

    /// Attempt every restoration even if an earlier flush, descriptor replacement or directory change fails.
    fn restore_resources(&self) -> io::Result<()> {
        io::stdout()
            .flush()
            .and(io::stderr().flush())
            .and(replace(self.stdout.as_raw_fd(), libc::STDOUT_FILENO))
            .and(replace(self.stderr.as_raw_fd(), libc::STDERR_FILENO))
            .and(self.cwd.as_deref().map_or(Ok(()), std::env::set_current_dir))
    }
}

impl Drop for Capture {
    /// Flush request-local buffers and restore both originals even when compilation unwinds.
    fn drop(&mut self) {
        if !self.restored {
            let _ = self.restore_resources();
        }
    }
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
