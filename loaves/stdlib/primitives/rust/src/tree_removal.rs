//! Removing a folder whose files another program may hold for a moment.

use std::io;
use std::path::Path;

/// Remove the folder `path` and everything in it, and return success only when nothing is left at `path`.
///
/// On Unix this is one removal, since an open file does not stop it. Windows refuses to delete a file that another
/// program holds or runs:
///
/// 1. Each attempt removes what it can, so after a failure the folder may be partly empty.
/// 2. After a refusal the rest is renamed to `.<name>.old-<process>-<number>` in the same folder. Windows allows that
///    when a program in the folder runs, but not while a file in it is open or it is a working directory. What cannot
///    be deleted under that name stays until a later call for the same `path`.
/// 3. Else the removal is tried again for two seconds, then the last refusal is returned. That is meant for a virus
///    scanner, an indexer or a process that is ending, which let go by themselves; a program that keeps a file open
///    longer is not waited for. A folder this user may not remove is refused after the same time, since Windows gives
///    both the same error.
///
/// A missing `path` is [`io::ErrorKind::NotFound`] on every host.
pub fn remove_tree_when_free(path: &Path) -> io::Result<()> {
    host::remove_tree_when_free(path)
}

#[cfg(not(windows))]
mod host {
    //! An open file does not stop a removal.

    use std::io;
    use std::path::Path;

    /// Remove the tree once.
    pub(super) fn remove_tree_when_free(path: &Path) -> io::Result<()> {
        std::fs::remove_dir_all(path)
    }
}

#[cfg(windows)]
mod host {
    //! Remove, else move aside, else wait and try again.

    use crate::program_files::host::{is_held, leftovers, move_aside};
    use std::fs;
    use std::io;
    use std::path::Path;
    use std::time::{Duration, Instant};

    /// How long a refusal is waited for in all.
    const BOUND: Duration = Duration::from_secs(2);
    /// The first pause, which doubles up to the longest.
    const FIRST_PAUSE: Duration = Duration::from_millis(5);
    const LONGEST_PAUSE: Duration = Duration::from_millis(200);
    /// `ERROR_DIR_NOT_EMPTY`: a deleted file is still there because someone has it open, or a new one came.
    const ERROR_DIR_NOT_EMPTY: i32 = 145;

    /// Follow the steps that the public function states.
    pub(super) fn remove_tree_when_free(path: &Path) -> io::Result<()> {
        for (old, _) in leftovers(path) {
            let _ = fs::remove_dir_all(old);
        }
        let started = Instant::now();
        let mut pause = FIRST_PAUSE;
        let mut refused = match remove(path) {
            Ok(()) => return Ok(()),
            Err(error) => error,
        };
        loop {
            if !is_held(&refused) && refused.raw_os_error() != Some(ERROR_DIR_NOT_EMPTY) {
                return Err(refused);
            }
            if let Ok(old) = move_aside(path) {
                let _ = fs::remove_dir_all(old);
                return Ok(());
            }
            if started.elapsed() >= BOUND {
                return Err(refused);
            }
            std::thread::sleep(pause);
            pause = (pause * 2).min(LONGEST_PAUSE);
            refused = match remove(path) {
                Ok(()) => return Ok(()),
                // Another process removed the rest.
                Err(error) if error.kind() == io::ErrorKind::NotFound && is_gone(path) => return Ok(()),
                Err(error) => error,
            };
        }
    }

    /// Remove the tree once, and refuse to call it removed while its name is still there.
    fn remove(path: &Path) -> io::Result<()> {
        fs::remove_dir_all(path)?;
        if is_gone(path) {
            return Ok(());
        }
        Err(io::Error::from_raw_os_error(ERROR_DIR_NOT_EMPTY))
    }

    /// Whether nothing is at `path`.
    fn is_gone(path: &Path) -> bool {
        fs::symlink_metadata(path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
    }
}

#[cfg(test)]
mod tests {
    //! The tests that hold the tree from another process start a copy of the test program, which a contained run
    //! refuses; they are the Platform's, in `primitive_children::tree_removal`.

    use super::remove_tree_when_free;
    use incan_stdlib_tempfile::tempdir;
    use std::fs;
    use std::path::Path;

    /// What a fallible test returns.
    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A folder with files in it and below it.
    fn tree(path: &Path) -> std::io::Result<()> {
        fs::create_dir_all(path.join("sub"))?;
        fs::write(path.join("file"), "x")?;
        fs::write(path.join("sub").join("file"), "x")
    }

    /// The number of entries in a folder.
    fn entries(path: &Path) -> std::io::Result<usize> {
        Ok(fs::read_dir(path)?.count())
    }

    /// A free tree goes at once, and a missing one is not found.
    #[test]
    fn a_free_tree_is_removed() -> TestResult {
        let directory = tempdir()?;
        let path = directory.path().join("tree");
        tree(&path)?;
        remove_tree_when_free(&path)?;
        assert_eq!(entries(directory.path())?, 0);
        let missing = remove_tree_when_free(&path).err().ok_or("removed nothing")?;
        assert_eq!(missing.kind(), std::io::ErrorKind::NotFound);
        Ok(())
    }

    /// Read-only files and folders go with their tree, a link goes without what it names, and a file is no folder.
    #[cfg(windows)]
    #[test]
    fn marks_and_links_do_not_stop_a_removal() -> TestResult {
        let directory = tempdir()?;
        let at = |name: &str| directory.path().join(name);
        tree(&at("tree"))?;
        tree(&at("kept"))?;
        crate::file_mode::set_file_mode(&at("tree/sub/file"), 0o444)?;
        crate::file_mode::set_file_mode(&at("tree/sub"), 0o555)?;
        crate::links::create_junction(at("kept"), at("tree/link"))?;
        crate::links::create_junction(at("kept"), at("link"))?;
        remove_tree_when_free(&at("tree"))?;
        remove_tree_when_free(&at("link"))?;
        assert_eq!(entries(directory.path())?, 1);
        assert_eq!(entries(&at("kept"))?, 2);
        assert!(remove_tree_when_free(&at("kept/file")).is_err());
        assert!(at("kept/file").exists());
        Ok(())
    }

    /// What an earlier removal left aside goes with a later one, also where that spells the folder in other case.
    #[cfg(windows)]
    #[test]
    fn what_was_left_aside_goes_with_a_later_call() -> TestResult {
        let directory = tempdir()?;
        for name in ["Tree", ".Tree.old-1-0", ".Tree.old-kept"] {
            tree(&directory.path().join(name))?;
        }
        remove_tree_when_free(&directory.path().join("tREE"))?;
        assert_eq!(entries(directory.path())?, 1);
        assert!(directory.path().join(".Tree.old-kept").exists());
        Ok(())
    }
}
