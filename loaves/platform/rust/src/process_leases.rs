//! Lease files that the operating system holds for a process, and that its children can keep holding.
//!
//! On Unix a lease is a shared `flock`, which belongs to the open file and follows it into children. A Windows lock
//! belongs to one process, so there the hold is the open file itself: it denies every other open the right to write,
//! and the system ends that with the last handle, also when a process is killed.

use std::fs::File;
use std::io;

/// Create the lease file at `path`, or open it, already held. The hold lasts until the last copy of the file closes.
///
/// Windows refuses a name that it would silently turn into another one, or into a device that no process can hold.
///
/// A caller of [`open_free_lease`] that has just found the lease free is waited for, on Windows for at most two
/// seconds.
///
/// With `inherit`, each process this one starts, and what those start, holds the lease too.
pub fn hold_lease(path: &str, inherit: bool) -> io::Result<File> {
    host::hold_lease(path, inherit)
}

/// Open the lease file at `path` if no process holds it; none when one does. A missing file is an error.
///
/// The caller removes the file while this one is open. Two callers can both find a lease free on Windows.
pub fn open_free_lease(path: &str) -> io::Result<Option<File>> {
    host::open_free_lease(path)
}

/// The Unix side: a shared lock of the open file.
#[cfg(unix)]
mod host {
    use std::fs::{File, OpenOptions, TryLockError};
    use std::io;
    use std::os::fd::AsRawFd;

    /// Lock before clearing close-on-exec, so no child can inherit a file that is not held.
    ///
    /// Between the open and the lock a reader can find the file free and remove it, or a rename can put another file
    /// at `path`. The lock then holds a file without the name, which every reader finds missing, so the open starts
    /// again until the locked file is the one `path` names.
    pub(super) fn hold_lease(path: &str, inherit: bool) -> io::Result<File> {
        let file = loop {
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(path)?;
            file.lock_shared()?;
            if names_file(path, &file)? {
                break file;
            }
        };
        // SAFETY: `file` keeps its descriptor open for the call, which takes a plain integer.
        if inherit && unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETFD, 0) } == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(file)
    }

    /// Whether `path` names the open `file` now, compared by device and inode; a missing path names nothing. Both the
    /// open and this lookup follow a final link.
    fn names_file(path: &str, file: &File) -> io::Result<bool> {
        use std::os::unix::fs::MetadataExt;

        let held = file.metadata()?;
        match std::fs::metadata(path) {
            Ok(named) => Ok(named.dev() == held.dev() && named.ino() == held.ino()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// An exclusive lock is granted only when no process holds a shared one.
    pub(super) fn open_free_lease(path: &str) -> io::Result<Option<File>> {
        let file = OpenOptions::new().read(true).write(true).open(path)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(file)),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(error),
        }
    }
}

/// The Windows side: an open file that denies writing.
#[cfg(windows)]
mod host {
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::{AsRawHandle, RawHandle};

    use incan_std_primitives::held_files::when_free;

    /// Let others read, rename and remove the file, but not write to it.
    const SHARE_READ_AND_DELETE: u32 = 0x1 | 0x4;
    /// The right to write contents, which a held lease denies.
    const FILE_WRITE_DATA: u32 = 0x2;
    /// The right to read contents. The holder asks for no more, so another program's open cannot refuse it.
    const GENERIC_READ: u32 = 0x8000_0000;
    /// `HANDLE_FLAG_INHERIT`.
    const HANDLE_FLAG_INHERIT: u32 = 0x1;
    /// Another open denies what this one asks for.
    const ERROR_SHARING_VIOLATION: i32 = 32;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        /// Set whether a child process inherits the lease's handle.
        fn SetHandleInformation(object: RawHandle, mask: u32, flags: u32) -> i32;
    }

    /// The open is the hold, so there is no moment in which the file exists and is free. A caller that has just found
    /// the lease free has it open to write, which refuses the hold until that caller lets go.
    pub(super) fn hold_lease(path: &str, inherit: bool) -> io::Result<File> {
        incan_std_primitives::path_spelling::check_new_name(path.as_ref())?;
        let mut options = OpenOptions::new();
        options
            .write(true)
            .create(true)
            .truncate(false)
            .access_mode(GENERIC_READ)
            .share_mode(SHARE_READ_AND_DELETE);
        let mut opened = None;
        when_free(&[], || match options.open(path) {
            Err(error) if error.raw_os_error() == Some(ERROR_SHARING_VIOLATION) => Err(error),
            result => {
                opened = Some(result);
                Ok(())
            }
        })?;
        let file = opened.ok_or_else(|| io::Error::other("the lease was not opened"))??;
        // SAFETY: `file` keeps its handle open for the call, which takes plain integers.
        if inherit
            && unsafe { SetHandleInformation(file.as_raw_handle(), HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(file)
    }

    /// Asking to write fails while a holder denies it.
    pub(super) fn open_free_lease(path: &str) -> io::Result<Option<File>> {
        match OpenOptions::new().access_mode(FILE_WRITE_DATA).open(path) {
            Ok(file) => Ok(Some(file)),
            Err(error) if error.raw_os_error() == Some(ERROR_SHARING_VIOLATION) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{hold_lease, open_free_lease};
    use std::io::{self, Read, Write};
    use std::path::PathBuf;
    use std::process::{Child, Command, Stdio};

    /// The variable that makes the helper test wait, and says whether it starts a second waiter and ends.
    const ROLE: &str = "INCAN_LEASE_TEST_ROLE";

    /// A lease path of one test, removed with its value.
    struct Lease(PathBuf);

    impl Lease {
        /// Name a file that does not exist.
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("incan-lease-{name}-{}", std::process::id()));
            let _ = std::fs::remove_file(&path);
            Self(path)
        }

        /// The path as text.
        fn text(&self) -> io::Result<&str> {
            self.0.to_str().ok_or_else(|| io::Error::other("not Unicode"))
        }

        /// Whether no process holds the lease.
        fn free(&self) -> io::Result<bool> {
            Ok(open_free_lease(self.text()?)?.is_some())
        }
    }

    impl Drop for Lease {
        /// Remove the file.
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    /// Start this test program as a child that says it runs and waits for its input to close.
    fn child(role: &str) -> io::Result<Child> {
        let mut child = Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "process_leases::tests::waiting_child",
                "--ignored",
                "--nocapture",
            ])
            .env(ROLE, role)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let output = child.stdout.as_mut().ok_or_else(|| io::Error::other("no output"))?;
        let mut seen = Vec::new();
        let mut byte = [0];
        while !seen.ends_with(b"READY") {
            output.read_exact(&mut byte)?;
            seen.push(byte[0]);
        }
        Ok(child)
    }

    /// A name that Windows would turn into another one, or into a device, holds nothing and leaves nothing behind.
    #[cfg(windows)]
    #[test]
    fn a_lease_has_the_name_it_was_given() -> io::Result<()> {
        let folder = std::env::temp_dir().join(format!("incan-lease-names-{}", std::process::id()));
        std::fs::create_dir(&folder)?;
        let refused = ["end.", "end ", "NUL"].map(|name| {
            let path = folder.join(name);
            let path = path.to_string_lossy();
            hold_lease(&path, false).is_err() && crate::LocalListener::bind(&path).is_err()
        });
        let left = std::fs::read_dir(&folder)?.count();
        std::fs::remove_dir_all(&folder)?;
        assert_eq!((refused, left), ([true; 3], 0));
        Ok(())
    }

    /// The child of the tests below. As `parent` it starts a waiter that shares its input, and ends at once.
    #[test]
    #[ignore = "started by the lease tests"]
    fn waiting_child() -> io::Result<()> {
        let role = std::env::var(ROLE).unwrap_or_default();
        if role == "parent" {
            Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "process_leases::tests::waiting_child",
                    "--ignored",
                    "--nocapture",
                ])
                .env(ROLE, "waiter")
                .spawn()?;
            return Ok(());
        }
        if role == "waiter" {
            print!("READY");
            io::stdout().flush()?;
            io::stdin().read_to_end(&mut Vec::new())?;
        }
        Ok(())
    }

    /// Wait until the lease is free and return it open; none when it stays held. A system can release a lease a
    /// moment after its process ended, and a child that another test starts holds a copy of every open file of this
    /// process until it runs its program.
    fn becomes_free(lease: &Lease) -> io::Result<Option<std::fs::File>> {
        for _ in 0..200 {
            if let Some(free) = open_free_lease(lease.text()?)? {
                return Ok(Some(free));
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        Ok(None)
    }

    /// A held lease is seen as held, keeps its hold when it is renamed, and is free once its file closes.
    #[test]
    fn a_lease_is_held_until_its_file_closes() -> io::Result<()> {
        let (staged, lease) = (Lease::new("staged"), Lease::new("published"));
        let file = hold_lease(staged.text()?, false)?;
        assert!(!staged.free()?);
        std::fs::rename(&staged.0, &lease.0)?;
        assert!(!lease.free()?);
        let copy = file.try_clone()?;
        drop(file);
        assert!(!lease.free()?);
        drop(copy);
        assert!(becomes_free(&lease)?.is_some());
        Ok(())
    }

    /// A free lease can be removed while it is open, and a missing one is an error of its own. On Unix a hold that
    /// opened the file before its reader removed it still ends up holding a file under the lease's name.
    #[test]
    fn a_free_lease_is_removed_while_open() -> io::Result<()> {
        let lease = Lease::new("removed");
        drop(hold_lease(lease.text()?, false)?);
        let free = becomes_free(&lease)?;
        assert!(free.is_some());
        // The holder opens the file the reader found free and waits for the reader's lock.
        #[cfg(unix)]
        let holder = {
            let path = lease.text()?.to_owned();
            let holder = std::thread::spawn(move || hold_lease(&path, false));
            std::thread::sleep(std::time::Duration::from_millis(200));
            holder
        };
        std::fs::remove_file(&lease.0)?;
        assert_eq!(
            open_free_lease(lease.text()?).map_err(|error| error.kind()).err(),
            Some(io::ErrorKind::NotFound)
        );
        drop(free);
        #[cfg(unix)]
        {
            let held = holder.join().map_err(|_| io::Error::other("the holder panicked"))??;
            let seen = open_free_lease(lease.text()?).map(|free| free.is_some());
            drop(held);
            assert_eq!(seen.map_err(|error| error.kind()), Ok(false), "the hold has no name");
        }
        Ok(())
    }

    /// An owner's lease ends with the owner although its child lives; an inheritable one ends with the child.
    #[test]
    fn only_an_inheritable_lease_follows_a_child() -> io::Result<()> {
        let (owned, shared) = (Lease::new("owned"), Lease::new("shared"));
        let owned_file = hold_lease(owned.text()?, false)?;
        let shared_file = hold_lease(shared.text()?, true)?;
        let mut waiter = child("waiter")?;
        drop(owned_file);
        drop(shared_file);
        let seen = (becomes_free(&owned)?.is_some(), shared.free()?);
        waiter.kill()?;
        waiter.wait()?;
        assert_eq!(seen, (true, false));
        assert!(becomes_free(&shared)?.is_some());
        Ok(())
    }

    /// A grandchild keeps the lease after the process between has ended.
    #[test]
    fn an_inheritable_lease_follows_a_grandchild() -> io::Result<()> {
        let lease = Lease::new("grandchild");
        let file = hold_lease(lease.text()?, true)?;
        let mut parent = child("parent")?;
        drop(file);
        // The parent has ended; its waiter holds the lease until the shared input closes.
        let input = parent.stdin.take();
        parent.wait()?;
        assert!(!lease.free()?);
        drop(input);
        assert!(becomes_free(&lease)?.is_some());
        Ok(())
    }

    /// A caller that has just found the lease free does not stop another from taking it: the take waits until that
    /// caller lets go, on every host.
    #[test]
    fn a_lease_that_was_just_found_free_can_be_taken() -> Result<(), Box<dyn std::error::Error>> {
        let lease = Lease::new("probed");
        drop(hold_lease(lease.text()?, false)?);
        let found = open_free_lease(lease.text()?)?.ok_or("the lease is held")?;
        let taken = std::thread::scope(|scope| {
            scope.spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(100));
                drop(found);
            });
            hold_lease(lease.text()?, false)
        });
        let held = !lease.free()?;
        drop(taken?);
        assert!(held);
        Ok(())
    }
}
