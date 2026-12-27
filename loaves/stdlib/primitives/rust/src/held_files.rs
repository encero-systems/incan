//! Replacing and removing a file that another program may hold for a moment.
//!
//! On Unix an open file stops neither. Windows refuses both while a program holds the file without letting others
//! delete it, as some scanners and backup programs do, and while a program runs from it. A holder that shares deletion,
//! as the standard library's files and a mapping without an open handle do, refuses neither. For a program that may be
//! running use [`crate::program_files::replace_running_program`], for a folder
//! [`crate::tree_removal::remove_tree_when_free`].

use std::io;
use std::path::Path;

/// Rename the closed file or complete folder `staged` to `destination` in one step, replacing an existing file.
/// A folder replaces only an empty folder, where the host permits it. A reader finds the old entry or the new one.
///
/// On Windows a refusal because either file is held is tried again for two seconds, and then returned; nothing has
/// changed then. A read-only `destination`, a folder in its place, a file that this user may not remove and a folder
/// that this user may not add to are refused at once, as is every other error. A program that runs counts as held.
/// The bound preserves the error kind and reports that a program still holds a file.
///
/// A name that Windows would silently turn into another one is refused there
/// ([`crate::path_spelling::check_new_name`]).
pub fn replace_file_when_free(staged: &Path, destination: &Path) -> io::Result<()> {
    crate::path_spelling::check_new_name(destination)?;
    host::replace(staged, destination)
}

/// Remove the file `path`. On Windows a refusal because the file is held is tried again as
/// [`replace_file_when_free`] does, and one because this user may not remove it is returned at once. A missing file is
/// [`io::ErrorKind::NotFound`] on every host. A link is removed itself, one to a folder included. A folder, and the
/// place of a mounted volume, is refused at once.
pub fn remove_file_when_free(path: &Path) -> io::Result<()> {
    host::remove(path)
}

/// Take `step`, one call that renames, exchanges or removes the entries `moved`. On Windows a refusal because a program
/// holds one of them, or a file in one that is a folder, is tried again as [`replace_file_when_free`] does; one because
/// this user may not remove an entry of `moved` is returned at once. A held-file refusal after the bound says that a
/// program still holds a file, with the original error kind. Elsewhere the step is taken once.
///
/// For a step that neither [`replace_file_when_free`] nor [`remove_file_when_free`] is.
pub fn when_free(moved: &[&Path], step: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    host::take(moved, step)
}

#[cfg(not(windows))]
mod host {
    //! No holder stops the step.

    use std::io;
    use std::path::Path;

    /// Rename once.
    pub(super) fn replace(staged: &Path, destination: &Path) -> io::Result<()> {
        std::fs::rename(staged, destination)
    }

    /// Remove once.
    pub(super) fn remove(path: &Path) -> io::Result<()> {
        std::fs::remove_file(path)
    }

    /// Take the step once.
    pub(super) fn take(_: &[&Path], mut step: impl FnMut() -> io::Result<()>) -> io::Result<()> {
        step()
    }
}

#[cfg(windows)]
mod host {
    //! Take the step, else wait and take it again.

    use crate::links::host::holds_volume;
    use crate::program_files::host::{folder, is_held};
    use std::fs::{self, OpenOptions};
    use std::io;
    use std::os::windows::fs::{FileTypeExt, OpenOptionsExt};
    use std::path::Path;
    use std::time::{Duration, Instant};

    /// How long a refusal is waited for in all.
    const BOUND: Duration = Duration::from_secs(2);
    /// The first pause, which doubles up to the longest.
    const FIRST_PAUSE: Duration = Duration::from_millis(5);
    const LONGEST_PAUSE: Duration = Duration::from_millis(200);
    /// `ERROR_ACCESS_DENIED`: held, running, read-only, being deleted or not permitted.
    const ERROR_ACCESS_DENIED: i32 = 5;
    /// `STATUS_DELETE_PENDING`: the file is gone once its last holder closes it.
    const STATUS_DELETE_PENDING: i32 = 0xC000_0056_u32.cast_signed();
    /// The right to remove a file or folder.
    const DELETE: u32 = 0x1_0000;
    /// The right to add a file to a folder.
    const FILE_ADD_FILE: u32 = 0x2;
    /// `FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT`: open a folder too, and a link itself.
    const ENTRY_ITSELF: u32 = 0x0220_0000;

    #[link(name = "ntdll")]
    unsafe extern "system" {
        /// The system's own code for this thread's last failed call, finer than the error number.
        fn RtlGetLastNtStatus() -> i32;
    }

    /// Rename until neither file is held.
    pub(super) fn replace(staged: &Path, destination: &Path) -> io::Result<()> {
        when_free(
            || fs::rename(staged, destination),
            || {
                fs::symlink_metadata(destination)
                    .is_ok_and(|found| found.permissions().readonly() || (found.is_dir() && !staged.is_dir()))
                    || is_denied(destination, DELETE)
                    || is_denied(staged, DELETE)
                    || is_denied(folder(destination), FILE_ADD_FILE)
            },
        )
    }

    /// Remove until the file is not held.
    pub(super) fn remove(path: &Path) -> io::Result<()> {
        // The kind of the entry is asked only after a refusal, so the usual removal stays one call.
        let kind = || fs::symlink_metadata(path).map(|found| found.file_type());
        let is_link = || kind().is_ok_and(|kind| kind.is_symlink_dir()) && !holds_volume(path).unwrap_or(true);
        when_free(
            || match fs::remove_file(path) {
                Err(refused) if refused.raw_os_error() == Some(ERROR_ACCESS_DENIED) && is_link() => {
                    fs::remove_dir(path)
                }
                result => result,
            },
            || {
                let folder = kind().is_ok_and(|kind| kind.is_dir() || kind.is_symlink_dir());
                (folder && !is_link()) || is_denied(path, DELETE)
            },
        )
    }

    /// Take the step until no entry of `moved` is held.
    pub(super) fn take(moved: &[&Path], step: impl FnMut() -> io::Result<()>) -> io::Result<()> {
        when_free(step, || moved.iter().any(|entry| is_denied(entry, DELETE)))
    }

    /// Whether this user may not have `right` on the entry `path`. The access list is asked before the holders are, so
    /// opening a held file that this user may remove fails with another error, and a running program opens.
    fn is_denied(path: &Path, right: u32) -> bool {
        let opened = OpenOptions::new()
            .access_mode(right)
            .custom_flags(ENTRY_ITSELF)
            .open(path);
        // SAFETY: the call reads one value of this thread.
        let status = unsafe { RtlGetLastNtStatus() };
        opened.is_err_and(|error| error.raw_os_error() == Some(ERROR_ACCESS_DENIED)) && status != STATUS_DELETE_PENDING
    }

    /// Take `step` until it is not refused for a holder, or the time is over. An access that Windows denies may also be
    /// refused for good, which `is_final` tells.
    fn when_free(mut step: impl FnMut() -> io::Result<()>, is_final: impl Fn() -> bool) -> io::Result<()> {
        let started = Instant::now();
        let mut pause = FIRST_PAUSE;
        loop {
            match step() {
                Err(refused)
                    if is_held(&refused) && !(refused.raw_os_error() == Some(ERROR_ACCESS_DENIED) && is_final()) =>
                {
                    if started.elapsed() >= BOUND {
                        return Err(io::Error::new(
                            refused.kind(),
                            format!("a program still holds a file after the held-file wait: {refused}"),
                        ));
                    }
                    std::thread::sleep(pause);
                }
                result => return result,
            }
            pause = (pause * 2).min(LONGEST_PAUSE);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{remove_file_when_free, replace_file_when_free, when_free};
    use incan_stdlib_tempfile::tempdir;
    use std::fs;
    use std::io::ErrorKind;

    /// What a fallible test returns.
    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A free file is replaced and removed, and a missing one is not found, at once.
    #[test]
    fn a_free_file_is_replaced_and_removed() -> TestResult {
        let folder = tempdir()?;
        let (staged, file) = (folder.path().join("staged"), folder.path().join("file"));
        fs::write(&file, "old")?;
        fs::write(&staged, "new")?;
        replace_file_when_free(&staged, &file)?;
        assert_eq!(fs::read_to_string(&file)?, "new");
        assert!(!staged.exists());
        remove_file_when_free(&file)?;
        assert_eq!(
            remove_file_when_free(&file).map_err(|error| error.kind()),
            Err(ErrorKind::NotFound)
        );
        let missing = replace_file_when_free(&staged, &file).map_err(|error| error.kind());
        assert_eq!(missing, Err(ErrorKind::NotFound));
        Ok(())
    }

    /// An open file and a mapped one stop neither step on any host, and the holder keeps reading the old bytes.
    #[test]
    fn a_reader_and_a_mapping_stop_nothing() -> TestResult {
        use std::io::Read;

        let folder = tempdir()?;
        let (staged, file) = (folder.path().join("staged"), folder.path().join("file"));
        for replaced in [true, false] {
            fs::write(&file, "old")?;
            let mut open = fs::File::open(&file)?;
            let mapped = crate::mapping::MappedFile::open(file.to_str().ok_or("the folder is not Unicode")?)?;
            if replaced {
                fs::write(&staged, "new")?;
                replace_file_when_free(&staged, &file)?;
                assert_eq!(fs::read_to_string(&file)?, "new");
            } else {
                remove_file_when_free(&file)?;
                assert!(!file.exists());
            }
            let mut read = String::new();
            open.read_to_string(&mut read)?;
            assert_eq!((read.as_str(), mapped.len()), ("old", 3));
        }
        Ok(())
    }

    /// A holder that does not share deletion is waited for, whether it holds the old file or the new one. One that
    /// stays makes the step fail with nothing changed.
    #[cfg(windows)]
    #[test]
    fn a_holder_is_waited_for_and_one_that_stays_changes_nothing() -> TestResult {
        use std::os::windows::fs::OpenOptionsExt;
        use std::time::Duration;

        /// `FILE_SHARE_READ`: others may read, and neither write nor delete.
        const SHARE_READ: u32 = 1;
        let folder = tempdir()?;
        let (staged, file) = (folder.path().join("staged"), folder.path().join("file"));
        let hold = |path| fs::OpenOptions::new().read(true).share_mode(SHARE_READ).open(path);
        for held in [&file, &staged] {
            fs::write(&file, "old")?;
            fs::write(&staged, "new")?;
            let holder = hold(held)?;
            assert!(fs::rename(&staged, &file).is_err(), "the holder does not hold");
            std::thread::scope(|scope| {
                scope.spawn(move || {
                    std::thread::sleep(Duration::from_millis(100));
                    drop(holder);
                });
                replace_file_when_free(&staged, &file)
            })?;
            assert_eq!(fs::read_to_string(&file)?, "new");
        }

        fs::write(&staged, "newer")?;
        let holder = hold(&file)?;
        assert!(replace_file_when_free(&staged, &file).is_err());
        assert!(remove_file_when_free(&file).is_err());
        assert_eq!(
            (fs::read_to_string(&file)?, fs::read_to_string(&staged)?),
            ("new".into(), "newer".into())
        );
        std::thread::scope(|scope| {
            scope.spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                drop(holder);
            });
            remove_file_when_free(&file)
        })?;
        assert!(!file.exists());
        Ok(())
    }

    /// Run `icacls` on `path`.
    #[cfg(windows)]
    fn access(path: &std::path::Path, arguments: &[&str]) -> TestResult {
        let output = std::process::Command::new("icacls")
            .arg(path)
            .args(arguments)
            .output()?;
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        Ok(())
    }

    /// A refusal for good is not waited for: a read-only file, one that its access list keeps from everyone, and a
    /// folder that takes no new file.
    #[cfg(windows)]
    #[test]
    fn a_denied_file_is_refused_at_once() -> TestResult {
        use std::time::{Duration, Instant};

        /// Nobody may remove the file, which the right to remove what is in its folder would allow as well.
        const KEEPS_FILE: [&str; 2] = ["/deny", "*S-1-1-0:(DE)"];
        const KEEPS_ITS_FILES: [&str; 2] = ["/deny", "*S-1-1-0:(DC)"];
        /// Nobody may add a file to the folder.
        const TAKES_NO_FILE: [&str; 2] = ["/deny", "*S-1-1-0:(WD)"];
        /// Less than the time a holder is waited for.
        const AT_ONCE: Duration = Duration::from_secs(1);
        for case in ["read-only", "file", "folder"] {
            let folder = tempdir()?;
            let (staged, file) = (folder.path().join("staged"), folder.path().join("file"));
            fs::write(&file, "old")?;
            fs::write(&staged, "new")?;
            let mut permissions = fs::metadata(&file)?.permissions();
            match case {
                "read-only" => {
                    permissions.set_readonly(true);
                    fs::set_permissions(&file, permissions.clone())?;
                }
                "file" => {
                    access(&file, &KEEPS_FILE)?;
                    access(folder.path(), &KEEPS_ITS_FILES)?;
                }
                _ => access(folder.path(), &TAKES_NO_FILE)?,
            }
            let started = Instant::now();
            let replaced = replace_file_when_free(&staged, &file).map_err(|error| error.kind());
            let removed = (case == "file").then(|| remove_file_when_free(&file).map_err(|error| error.kind()));
            let took = started.elapsed();
            access(folder.path(), &["/reset", "/t", "/q"])?;
            permissions.set_readonly(false);
            fs::set_permissions(&file, permissions)?;
            assert_eq!(replaced, Err(ErrorKind::PermissionDenied), "{case}");
            assert!(removed.is_none_or(|removed| removed == Err(ErrorKind::PermissionDenied)));
            assert!(took < AT_ONCE, "{case} took {took:?}");
            assert_eq!(fs::read_to_string(&file)?, "old", "{case}");
        }
        Ok(())
    }

    /// A file never takes the name of a folder. Windows gives that the error of a held file, and it is refused at once.
    #[test]
    fn a_folder_is_not_replaced_by_a_file() -> TestResult {
        let folder = tempdir()?;
        let (staged, taken) = (folder.path().join("staged"), folder.path().join("taken"));
        fs::write(&staged, "new")?;
        fs::create_dir(&taken)?;
        let started = std::time::Instant::now();
        assert!(replace_file_when_free(&staged, &taken).is_err());
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
        assert!(staged.exists() && taken.is_dir());
        Ok(())
    }

    /// A name with a final dot, which Windows drops, never takes the place of its neighbor.
    #[test]
    fn a_name_never_replaces_its_neighbor() -> TestResult {
        let folder = tempdir()?;
        let (staged, neighbor) = (folder.path().join("staged"), folder.path().join("end"));
        fs::write(&staged, "new")?;
        fs::write(&neighbor, "old")?;
        let replaced = replace_file_when_free(&staged, &folder.path().join("end."));
        assert_eq!(replaced.is_ok(), cfg!(unix), "{replaced:?}");
        assert_eq!(staged.exists(), cfg!(windows));
        assert_eq!(fs::read_to_string(&neighbor)?, "old");
        Ok(())
    }

    /// A step on a folder is tried again while a file in it is held, and once where this user may not remove the
    /// folder.
    #[cfg(windows)]
    #[test]
    fn a_step_of_the_caller_is_taken_until_it_is_free() -> TestResult {
        use std::os::windows::fs::OpenOptionsExt;
        use std::time::Duration;

        let outer = tempdir()?;
        let (tree, moved) = (outer.path().join("tree"), outer.path().join("moved"));
        fs::create_dir(&tree)?;
        fs::write(tree.join("file"), "text")?;
        let holder = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(tree.join("file"))?;
        let mut taken = 0_u32;
        std::thread::scope(|scope| {
            scope.spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                drop(holder);
            });
            when_free(&[&tree], || {
                taken += 1;
                fs::rename(&tree, &moved)
            })
        })?;
        assert!(taken > 1 && moved.join("file").exists());
        access(&moved, &["/deny", "*S-1-1-0:(DE)"])?;
        access(outer.path(), &["/deny", "*S-1-1-0:(DC)"])?;
        taken = 0;
        let refused = when_free(&[&moved], || {
            taken += 1;
            fs::rename(&moved, &tree)
        });
        access(outer.path(), &["/reset", "/t", "/q"])?;
        assert_eq!(
            (refused.map_err(|error| error.kind()), taken),
            (Err(ErrorKind::PermissionDenied), 1)
        );
        Ok(())
    }

    /// A file that is being deleted, which Windows refuses with the error of a denied one, is waited for.
    #[cfg(windows)]
    #[test]
    fn a_file_that_is_being_deleted_is_waited_for() -> TestResult {
        use std::os::windows::fs::OpenOptionsExt;
        use std::os::windows::io::{AsRawHandle, RawHandle};
        use std::time::Duration;

        #[link(name = "kernel32")]
        unsafe extern "system" {
            /// Change one property of an open file; 0 on failure.
            fn SetFileInformationByHandle(file: RawHandle, class: i32, information: *const u8, bytes: u32) -> i32;
        }
        /// `FileDispositionInfo`: the file goes when its last handle is closed, and until then its name stays.
        const DISPOSITION: i32 = 4;
        /// `DELETE | GENERIC_READ`.
        const READ_AND_DELETE: u32 = 0x8001_0000;
        static GOES: u8 = 1;
        let folder = tempdir()?;
        let (staged, file) = (folder.path().join("staged"), folder.path().join("file"));
        fs::write(&file, "old")?;
        fs::write(&staged, "new")?;
        let holder = fs::OpenOptions::new().access_mode(READ_AND_DELETE).open(&file)?;
        // SAFETY: the handle is open, and the property is one byte that is read during the call.
        let set = unsafe { SetFileInformationByHandle(holder.as_raw_handle(), DISPOSITION, &raw const GOES, 1) };
        assert_ne!(set, 0);
        let refused = fs::rename(&staged, &file).map_err(|error| error.kind());
        assert_eq!(refused, Err(ErrorKind::PermissionDenied));
        std::thread::scope(|scope| {
            scope.spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                drop(holder);
            });
            replace_file_when_free(&staged, &file)
        })?;
        assert_eq!(fs::read_to_string(&file)?, "new");
        Ok(())
    }

    /// A folder is no file and is held by nobody, so removing it as a file is refused at once and leaves it.
    #[test]
    fn a_folder_is_not_removed_as_a_file() -> TestResult {
        let directory = tempdir()?;
        let folder = directory.path().join("folder");
        fs::create_dir(&folder)?;
        let started = std::time::Instant::now();
        assert!(remove_file_when_free(&folder).is_err());
        assert!(
            started.elapsed() < std::time::Duration::from_secs(1),
            "a folder was waited for"
        );
        assert!(folder.is_dir());
        Ok(())
    }

    /// A link to a folder is removed itself, as on Unix, and its folder stays; the place of a mounted volume is refused
    /// at once.
    #[cfg(windows)]
    #[test]
    fn a_link_to_a_folder_is_removed_as_a_file() -> TestResult {
        let directory = tempdir()?;
        let (folder, link) = (directory.path().join("folder"), directory.path().join("link"));
        fs::create_dir(&folder)?;
        fs::write(folder.join("file"), "kept")?;
        crate::links::create_junction(&folder, &link)?;
        remove_file_when_free(&link)?;
        assert!(fs::symlink_metadata(&link).is_err());
        assert_eq!(fs::read(folder.join("file"))?, b"kept");
        crate::links::host::mount_no_volume(&link)?;
        let started = std::time::Instant::now();
        assert!(remove_file_when_free(&link).is_err());
        assert!(
            started.elapsed() < std::time::Duration::from_secs(1),
            "a volume was waited for"
        );
        assert!(fs::symlink_metadata(&link).is_ok());
        Ok(())
    }
}
