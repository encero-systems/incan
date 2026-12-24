//! Pointing this process's stderr at a file for a while.

use std::fs::File;
use std::io;

#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
#[cfg(windows)]
use std::os::windows::io::AsRawHandle;

/// A stderr that was pointed elsewhere, with what it was before.
pub(super) struct Redirected {
    /// The original stream, under a descriptor of its own.
    #[cfg(unix)]
    original: OwnedFd,
    /// The original standard handle's value, which stays open and may be absent.
    #[cfg(windows)]
    original: usize,
}

impl Redirected {
    /// Point stderr at `file`, which must stay open until [`Redirected::restore`].
    #[cfg(unix)]
    pub(super) fn to(file: &File) -> io::Result<Self> {
        // SAFETY: dup borrows the live stderr descriptor and returns a new descriptor that OwnedFd closes once.
        let copied = unsafe { libc::dup(libc::STDERR_FILENO) };
        if copied < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the successful dup above returned this unique descriptor.
        let original = unsafe { OwnedFd::from_raw_fd(copied) };
        // SAFETY: both descriptors are open: the file and the process's stderr.
        if unsafe { libc::dup2(file.as_raw_fd(), libc::STDERR_FILENO) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { original })
    }

    /// Point stderr at `file`, which must stay open until [`Redirected::restore`].
    ///
    /// Every copy of the Rust standard library asks for the process's standard handle at each write, so changing it
    /// redirects rustc's output too. C++ code keeps the handle it started with: LLVM's own messages go straight to the
    /// original stderr, which is where they belong, only without their place among the other lines.
    #[cfg(windows)]
    pub(super) fn to(file: &File) -> io::Result<Self> {
        let original = std::io::stderr().as_raw_handle().addr();
        set_standard_error(file.as_raw_handle().addr())?;
        Ok(Self { original })
    }

    /// Point stderr back at what it was.
    pub(super) fn restore(&self) {
        #[cfg(unix)]
        // SAFETY: both descriptors are open: the saved original stderr and the process's stderr slot.
        unsafe {
            libc::dup2(self.original.as_raw_fd(), libc::STDERR_FILENO)
        };
        #[cfg(windows)]
        let _ = set_standard_error(self.original);
    }
}

/// Make a handle value the process's standard error handle; 0 is a process without one.
#[cfg(windows)]
fn set_standard_error(handle: usize) -> io::Result<()> {
    /// `STD_ERROR_HANDLE`, the slot for standard error.
    const STANDARD_ERROR: u32 = 0xFFFF_FFF4;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        /// Replace one standard handle of this process; 0 on failure. The previous handle stays open.
        fn SetStdHandle(slot: u32, handle: *mut std::ffi::c_void) -> i32;
    }
    // SAFETY: the call only stores the value. The caller keeps the file open while the value is in use.
    if unsafe { SetStdHandle(STANDARD_ERROR, std::ptr::with_exposed_provenance_mut(handle)) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::Redirected;
    use std::io::{Read, Seek, SeekFrom};
    use std::process::Command;

    /// The variable that makes the test below the redirecting child.
    const CHILD: &str = "INCAN_TEST_REDIRECTED_STDERR";

    /// Lines written while stderr is redirected reach the file, and later ones reach the original stderr. It runs in a
    /// process of its own because stderr belongs to the whole process.
    #[test]
    fn stderr_returns_to_what_it_was() -> Result<(), Box<dyn std::error::Error>> {
        if std::env::var_os(CHILD).is_some() {
            let mut file = tempfile::tempfile()?;
            let redirected = Redirected::to(&file)?;
            eprintln!("held line");
            redirected.restore();
            let mut held = String::new();
            file.seek(SeekFrom::Start(0))?;
            file.read_to_string(&mut held)?;
            eprintln!("restored after [{}]", held.trim_end());
            return Ok(());
        }
        let output = Command::new(std::env::current_exe()?)
            .args(["stderr_returns_to_what_it_was", "--nocapture"])
            .env(CHILD, "1")
            .output()?;
        let stderr = String::from_utf8(output.stderr)?;
        assert!(output.status.success(), "{stderr}");
        assert!(stderr.contains("restored after [held line]"), "{stderr}");
        assert_eq!(stderr.matches("held line").count(), 1);
        Ok(())
    }
}
