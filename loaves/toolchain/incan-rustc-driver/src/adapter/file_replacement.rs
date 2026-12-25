//! Naming a compiled program the way its target names programs, and moving finished files to where they are read.
//!
//! A staged temporary file is published by one rename after it is closed: Windows refuses to rename a file over one
//! that another process holds open while the staged file itself is still open, where Unix and a plain rename of a
//! closed file succeed.
//!
//! Windows refuses to replace a program that is running, and to delete it, but lets it be renamed. So there the old
//! program is first moved aside to a name of its own beside it, the new one is moved in, and the old one is moved back
//! if that fails. An aside copy that still runs is left and removed at a later publication, once it has exited. Unix
//! replaces a running program in one rename, and keeps doing so.

use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use rustc_target::spec::{Target, TargetTuple};

/// The file name rustc is given for a program `stem` of `target`: with the target's executable suffix (`.exe` on
/// Windows), since rustc writes exactly the name it is given and derives the program's debug file from it.
pub(crate) fn program_file_name(stem: &str, target: &str) -> String {
    let target = Target::expect_builtin(&TargetTuple::from_tuple(target));
    format!("{stem}{}", target.options.exe_suffix)
}

/// Publish the staged temporary file `staged` at `destination` by [`rename_staged`], after closing it. A failed rename
/// removes the staged file. On Unix this is the rename `NamedTempFile::persist` makes.
pub(crate) fn publish_staged(staged: tempfile::NamedTempFile, destination: &Path) -> io::Result<()> {
    let staged = staged.into_temp_path();
    rename_staged(&staged, destination)?;
    // The rename moved the file; only the removal on drop is given up here.
    let _ = staged.keep();
    Ok(())
}

/// Rename the staged folder or file `from` to `to`. Windows refuses the rename while another process (a scanner, an
/// indexer) has a file in it open, and lets it once that process lets go, so there a refusal is retried for up to
/// [`RENAME_PATIENCE`], waiting twice as long each time. Elsewhere it is one rename.
pub(crate) fn rename_staged(from: &Path, to: &Path) -> io::Result<()> {
    while_held(|| std::fs::rename(from, to))
}

/// Take `step`, and on Windows take it again while another process's open file refuses it, for up to
/// [`RENAME_PATIENCE`]. Windows refuses with one of two errors: access denied when a file to be replaced, or one in a
/// folder to be renamed, is open or running, and a sharing violation when the renamed file itself is open.
fn while_held(mut step: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    /// `ERROR_SHARING_VIOLATION`, which has no error kind of its own.
    const SHARING_VIOLATION: i32 = 32;

    let mut wait = std::time::Duration::from_millis(5);
    let mut waited = std::time::Duration::ZERO;
    loop {
        match step() {
            Err(error)
                if cfg!(windows)
                    && (error.kind() == io::ErrorKind::PermissionDenied
                        || error.raw_os_error() == Some(SHARING_VIOLATION))
                    && waited < RENAME_PATIENCE =>
            {
                std::thread::sleep(wait);
                waited += wait;
                wait *= 2;
            }
            result => return result,
        }
    }
}

/// How long a Windows rename that another process's open file refuses is retried.
const RENAME_PATIENCE: std::time::Duration = std::time::Duration::from_secs(2);

/// Move the finished file `new` to `output`. Windows refuses to replace a running program by a rename
/// (`PermissionDenied`); then an existing `output` is moved aside first ([`replace_aside`]). A file that another
/// process holds open cannot be moved aside either, and is waited for ([`while_held`]). Elsewhere, and for any other
/// failure, one rename is the whole step.
pub(crate) fn replace(new: &Path, output: &Path) -> io::Result<()> {
    while_held(|| match std::fs::rename(new, output) {
        Err(error) if cfg!(windows) && error.kind() == io::ErrorKind::PermissionDenied && output.exists() => {
            replace_aside(new, output, error)
        }
        result => result,
    })
}

/// Move `new` to `output` where a rename over `output` failed with `refused` because `output` is a running program:
/// (1) try to remove the aside copies (`<output>.old-*`) earlier publications left, (2) rename `output` aside to a
/// name of its own, and return `refused` if that fails, (3) rename `new` to `output`, and if that fails rename the
/// aside copy back and return the error, (4) try to remove the aside copy, which fails while the old program still
/// runs and is then removed at a later publication. Between (2) and (3) `output` is missing for a moment.
pub(crate) fn replace_aside(new: &Path, output: &Path, refused: io::Error) -> io::Result<()> {
    let (Some(folder), Some(name)) = (output.parent(), output.file_name().and_then(|name| name.to_str())) else {
        return Err(refused);
    };
    let leftover = format!("{name}.old-");
    if let Ok(entries) = std::fs::read_dir(folder) {
        for entry in entries.flatten() {
            if entry
                .file_name()
                .to_str()
                .is_some_and(|entry| entry.starts_with(&leftover))
            {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    let aside = folder.join(format!(
        "{leftover}{}-{}",
        std::process::id(),
        NEXT_ASIDE.fetch_add(1, Ordering::Relaxed)
    ));
    if std::fs::rename(output, &aside).is_err() {
        return Err(refused);
    }
    if let Err(error) = std::fs::rename(new, output) {
        let _ = std::fs::rename(&aside, output);
        return Err(error);
    }
    let _ = std::fs::remove_file(&aside);
    Ok(())
}

/// Tells apart the aside names one process gives.
static NEXT_ASIDE: AtomicU64 = AtomicU64::new(0);

#[cfg(test)]
mod tests {
    use super::{program_file_name, publish_staged, replace_aside};
    use std::fs;

    /// A staged file is published by name while the destination is open for reading, and a refused rename leaves
    /// no staged file behind.
    #[test]
    fn a_staged_file_is_published_closed() -> Result<(), Box<dyn std::error::Error>> {
        use std::io::Write;
        let folder = tempfile::tempdir()?;
        let destination = folder.path().join("graph");
        fs::write(&destination, "old")?;
        let _reader = fs::File::open(&destination)?;
        let mut staged = tempfile::NamedTempFile::new_in(folder.path())?;
        staged.write_all(b"new")?;
        publish_staged(staged, &destination)?;
        assert_eq!(fs::read_to_string(&destination)?, "new");
        let staged = tempfile::NamedTempFile::new_in(folder.path())?;
        assert!(publish_staged(staged, &folder.path().join("missing/graph")).is_err());
        assert_eq!(fs::read_dir(folder.path())?.count(), 1);
        Ok(())
    }

    /// A Windows program is named with `.exe`, whatever dots its name holds; other targets keep the name.
    #[test]
    fn a_program_is_named_the_way_its_target_names_programs() {
        assert_eq!(
            program_file_name("hello.x.y", "x86_64-pc-windows-msvc"),
            "hello.x.y.exe"
        );
        assert_eq!(program_file_name("hello", "aarch64-pc-windows-msvc"), "hello.exe");
        assert_eq!(program_file_name("hello", "aarch64-apple-darwin"), "hello");
        assert_eq!(program_file_name("hello", "x86_64-unknown-linux-gnu"), "hello");
    }

    /// The old program goes aside and its copy is removed, earlier copies are removed first, and a failed move
    /// brings the old program back with the error.
    #[test]
    fn a_program_replaced_aside_keeps_one_program_in_place() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let output = folder.path().join("app.exe");
        let new = folder.path().join("new.exe");
        let refused = || std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        let names = |folder: &std::path::Path| -> std::io::Result<Vec<String>> {
            let mut names = fs::read_dir(folder)?
                .map(|entry| entry.map(|entry| entry.file_name().to_string_lossy().into_owned()))
                .collect::<std::io::Result<Vec<_>>>()?;
            names.sort();
            Ok(names)
        };
        fs::write(&output, "running")?;
        fs::write(folder.path().join("app.exe.old-1-0"), "exited")?;
        fs::write(folder.path().join("other.exe.old-1-0"), "another program's")?;
        fs::write(&new, "new")?;
        replace_aside(&new, &output, refused())?;
        assert_eq!(fs::read_to_string(&output)?, "new");
        assert_eq!(names(folder.path())?, ["app.exe", "other.exe.old-1-0"]);

        let missing = folder.path().join("missing.exe");
        let error = replace_aside(&missing, &output, refused())
            .err()
            .ok_or("a missing program was published")?;
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        assert_eq!(fs::read_to_string(&output)?, "new");
        assert_eq!(names(folder.path())?, ["app.exe", "other.exe.old-1-0"]);

        // With no program to move aside, the first refusal is what the caller sees.
        let absent = folder.path().join("absent.exe");
        fs::write(&new, "new")?;
        let error = replace_aside(&new, &absent, refused())
            .err()
            .ok_or("nothing was there to move aside")?;
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        Ok(())
    }

    /// A file another process holds open for a moment, as a scanner does, is waited for: as the destination of a
    /// staged file and of a program, and as the renamed file itself.
    #[cfg(windows)]
    #[test]
    fn a_file_held_for_a_moment_is_waited_for() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::windows::fs::OpenOptionsExt;

        /// Read sharing alone: the holder lets nobody rename or replace the file.
        const SHARE_READ: u32 = 1;

        let folder = tempfile::tempdir()?;
        let held = folder.path().join("held");
        let moved = folder.path().join("moved");
        let hold = || -> std::io::Result<std::thread::JoinHandle<()>> {
            fs::write(&held, "old")?;
            let holder = fs::OpenOptions::new().read(true).share_mode(SHARE_READ).open(&held)?;
            Ok(std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(150));
                drop(holder);
            }))
        };

        let holder = hold()?;
        publish_staged(tempfile::NamedTempFile::new_in(folder.path())?, &held)?;
        assert_eq!(fs::read_to_string(&held)?, "");
        holder.join().map_err(|_| "the holder failed")?;

        let holder = hold()?;
        fs::write(&moved, "new")?;
        super::replace(&moved, &held)?;
        assert_eq!(fs::read_to_string(&held)?, "new");
        holder.join().map_err(|_| "the holder failed")?;

        let holder = hold()?;
        super::rename_staged(&held, &moved)?;
        assert_eq!(fs::read_to_string(&moved)?, "old");
        holder.join().map_err(|_| "the holder failed")?;
        Ok(())
    }

    /// A running program is replaced, its old copy stays beside it while it runs, and the next publication after it
    /// has ended removes that copy.
    #[cfg(windows)]
    #[test]
    fn a_running_program_is_replaced() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let output = folder.path().join("app.exe");
        let new = folder.path().join("new.exe");
        let system = std::env::var_os("SystemRoot").ok_or("SystemRoot is not set")?;
        fs::copy(std::path::Path::new(&system).join(r"System32\PING.EXE"), &output)?;
        let mut program = std::process::Command::new(&output)
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()?;
        fs::write(&new, "new")?;
        let replaced = super::replace(&new, &output);
        let running = program.try_wait()?.is_none();
        program.kill()?;
        program.wait()?;
        replaced?;
        assert!(running);
        assert_eq!(fs::read_to_string(&output)?, "new");
        assert_eq!(fs::read_dir(folder.path())?.count(), 2);
        fs::write(&new, "newer")?;
        replace_aside(&new, &output, std::io::ErrorKind::PermissionDenied.into())?;
        assert_eq!(fs::read_to_string(&output)?, "newer");
        assert_eq!(fs::read_dir(folder.path())?.count(), 1);
        Ok(())
    }
}
