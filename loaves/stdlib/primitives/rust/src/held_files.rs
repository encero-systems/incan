//! Replacing and removing a file that another program may hold for a moment.
//!
//! On Unix an open file stops neither. Windows refuses both while a program holds the file without letting others
//! delete it, as some scanners and backup programs do, and while a program runs from it. A holder that shares deletion,
//! as the standard library's files and a mapping without an open handle do, refuses neither. For a program that may be
//! running use [`crate::program_files::replace_running_program`], for a folder
//! [`crate::tree_removal::remove_tree_when_free`].

use std::io;
use std::path::Path;

/// Rename the closed file `staged` over `destination` in one step, so a reader finds the old file or the new one.
///
/// On Windows a refusal because either file is held is tried again for two seconds, and then returned; nothing has
/// changed then. Windows gives the same refusal for a file that this user may not replace and for a read-only
/// `destination`, so these are refused after the same time. Every other error is returned at once.
pub fn replace_file_when_free(staged: &Path, destination: &Path) -> io::Result<()> {
    host::when_free(|| std::fs::rename(staged, destination))
}

/// Remove the file `path`. On Windows a refusal because the file is held is tried again as
/// [`replace_file_when_free`] does. A missing file is [`io::ErrorKind::NotFound`] on every host.
pub fn remove_file_when_free(path: &Path) -> io::Result<()> {
    host::when_free(|| std::fs::remove_file(path))
}

#[cfg(not(windows))]
mod host {
    //! No holder stops the step.

    use std::io;

    /// Take the step once.
    pub(super) fn when_free(step: impl Fn() -> io::Result<()>) -> io::Result<()> {
        step()
    }
}

#[cfg(windows)]
mod host {
    //! Take the step, else wait and take it again.

    use crate::program_files::host::is_held;
    use std::io;
    use std::time::{Duration, Instant};

    /// How long a refusal is waited for in all.
    const BOUND: Duration = Duration::from_secs(2);
    /// The first pause, which doubles up to the longest.
    const FIRST_PAUSE: Duration = Duration::from_millis(5);
    const LONGEST_PAUSE: Duration = Duration::from_millis(200);

    /// Take `step` until it is not refused for a holder, or the time is over.
    pub(super) fn when_free(step: impl Fn() -> io::Result<()>) -> io::Result<()> {
        let started = Instant::now();
        let mut pause = FIRST_PAUSE;
        loop {
            match step() {
                Err(refused) if is_held(&refused) && started.elapsed() < BOUND => std::thread::sleep(pause),
                result => return result,
            }
            pause = (pause * 2).min(LONGEST_PAUSE);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{remove_file_when_free, replace_file_when_free};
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
}
