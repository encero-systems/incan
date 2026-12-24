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
    use super::remove_tree_when_free;
    use incan_stdlib_tempfile::tempdir;
    use std::fs;
    use std::path::Path;
    use std::process::{Child, Command, Stdio};
    use std::time::Duration;

    /// What a fallible test returns.
    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Gives the child process below a time in milliseconds and the file to hold.
    const TASK: &str = "INCAN_TEST_TREE_TASK";

    /// Started by the tests below: hold a file open for a time.
    #[test]
    #[ignore = "started as a child process by the tests of this file"]
    fn a_process_that_holds_a_file() -> TestResult {
        let task = std::env::var(TASK)?;
        let (time, path) = task.split_once(' ').ok_or("no task")?;
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, 1);
        let held = options.open(path)?;
        fs::write(format!("{path}.held"), "")?;
        std::thread::sleep(Duration::from_millis(time.parse()?));
        drop(held);
        Ok(())
    }

    /// Start `program`, a copy of this test program, holding `file` for `time` milliseconds, and wait until it does.
    fn hold(program: &Path, file: &Path, time: u32) -> Result<Child, Box<dyn std::error::Error>> {
        let mut child = Command::new(program)
            .args([
                "tree_removal::tests::a_process_that_holds_a_file",
                "--exact",
                "--ignored",
            ])
            .env(TASK, format!("{time} {}", file.to_str().ok_or("not Unicode")?))
            .stdout(Stdio::null())
            .spawn()?;
        let mut mark = file.as_os_str().to_owned();
        mark.push(".held");
        while !Path::new(&mark).exists() {
            if child.try_wait()?.is_some() {
                return Err("the child ended".into());
            }
            std::thread::yield_now();
        }
        Ok(child)
    }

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

    /// A file that another process holds for a short while delays the removal, and nothing stays.
    #[test]
    fn a_tree_held_for_a_short_while_is_removed() -> TestResult {
        let directory = tempdir()?;
        let path = directory.path().join("tree");
        tree(&path)?;
        let mut child = hold(&std::env::current_exe()?, &path.join("sub").join("file"), 400)?;
        remove_tree_when_free(&path)?;
        assert_eq!(entries(directory.path())?, 0);
        child.wait()?;
        Ok(())
    }

    /// A file held for longer is an error while the folder is there, and the next call removes it.
    #[test]
    fn a_tree_held_for_longer_is_reported() -> TestResult {
        let directory = tempdir()?;
        let path = directory.path().join("tree");
        tree(&path)?;
        let mut child = hold(&std::env::current_exe()?, &path.join("sub").join("file"), 60_000)?;
        let removed = remove_tree_when_free(&path);
        assert_eq!(removed.is_ok(), !path.exists());
        assert_eq!(removed.is_err(), cfg!(windows));
        child.kill()?;
        child.wait()?;
        if cfg!(windows) {
            remove_tree_when_free(&path)?;
        }
        assert_eq!(entries(directory.path())?, 0);
        Ok(())
    }

    /// A tree whose program runs leaves its name at once; what stays aside goes with a later call.
    #[test]
    fn a_tree_with_a_running_program_leaves_its_name() -> TestResult {
        let directory = tempdir()?;
        let (path, other) = (directory.path().join("tree"), directory.path().join("other"));
        tree(&path)?;
        fs::write(&other, "x")?;
        let program = path.join("sub").join(format!("tool{}", std::env::consts::EXE_SUFFIX));
        fs::copy(std::env::current_exe()?, &program)?;
        let mut child = hold(&program, &other, 60_000)?;
        remove_tree_when_free(&path)?;
        assert!(!path.exists());
        child.kill()?;
        child.wait()?;
        tree(&path)?;
        remove_tree_when_free(&path)?;
        // The other file and its mark.
        assert_eq!(entries(directory.path())?, 2);
        Ok(())
    }
}
