//! Naming a compiled program the way its target names programs, and moving finished files to where they are read.
//!
//! A staged temporary file is published by one rename after it is closed: Windows refuses to rename a file over one
//! that another process holds open while the staged file itself is still open, where Unix and a plain rename of a
//! closed file succeed.
//!
//! A program that may be running is replaced through the platform layer's one route for it
//! (`incan_platform_clock::replace_running_program`): one rename on Unix, and on Windows, which refuses to replace a
//! running program, the old file is moved aside first.

use std::io;
use std::path::Path;

/// The file name rustc is given for a program `stem` of `target`: with the target's executable suffix (`.exe` on
/// Windows), since rustc writes exactly the name it is given and derives the program's debug file from it.
pub(crate) fn program_file_name(stem: &str, target: &str) -> String {
    match super::development_link::described(target) {
        Some(target) => format!("{stem}{}", target.options.exe_suffix),
        None => stem.to_owned(),
    }
}

/// Publish the staged temporary file `staged` at `destination` by [`rename_staged`], after closing it. A failed rename
/// removes the staged file. On Unix this is the rename `NamedTempFile::persist` makes. Windows is told first that the
/// file is no longer temporary ([`mark_lasting`]), which a rename alone leaves unsaid.
pub(crate) fn publish_staged(staged: tempfile::NamedTempFile, destination: &Path) -> io::Result<()> {
    #[cfg(windows)]
    mark_lasting(staged.as_file())?;
    let staged = staged.into_temp_path();
    rename_staged(&staged, destination)?;
    // The rename moved the file; only the removal on drop is given up here.
    let _ = staged.keep();
    Ok(())
}

/// Give the staged `file` the attributes of any new file. A staged file is made with the temporary attribute, for which
/// Windows puts off writing the contents to the disk and which programs that copy folders may leave out.
#[cfg(windows)]
fn mark_lasting(file: &std::fs::File) -> io::Result<()> {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;

    /// `FileBasicInfo`, the times and attributes of a file.
    const FILE_BASIC_INFO: i32 = 0;
    /// `FILE_ATTRIBUTE_ARCHIVE`, the one attribute that Windows gives a new file.
    const ARCHIVE: u32 = 0x20;

    /// `FILE_BASIC_INFO`: four times, where 0 leaves one as it is, and the attributes.
    #[repr(C)]
    struct BasicInfo {
        times: [i64; 4],
        attributes: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        /// Change one property of an open file; 0 on failure.
        fn SetFileInformationByHandle(file: *mut c_void, class: i32, information: *const c_void, bytes: u32) -> i32;
    }

    let information = BasicInfo {
        times: [0; 4],
        attributes: ARCHIVE,
    };
    let bytes = u32::try_from(size_of::<BasicInfo>()).map_err(io::Error::other)?;
    // SAFETY: the handle is open for the whole call, and the record is initialized for the length given.
    let changed = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FILE_BASIC_INFO,
            (&raw const information).cast(),
            bytes,
        )
    };
    if changed == 0 {
        return Err(io::Error::last_os_error());
    }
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
pub(super) fn while_held(mut step: impl FnMut() -> io::Result<()>) -> io::Result<()> {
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

/// Move the finished file `new` to `output`, also while `output` is a program that runs, through
/// `incan_platform_clock::replace_running_program`. A file that another process holds open for a moment, which Windows
/// lets nobody move aside either, is waited for ([`while_held`]).
pub(crate) fn replace(new: &Path, output: &Path) -> io::Result<()> {
    while_held(|| incan_platform_clock::replace_running_program(new, output))
}

#[cfg(test)]
mod tests {
    use super::{program_file_name, publish_staged};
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

    /// A published file has the attributes and the modification time of a file written in place: Windows no longer
    /// treats it as a temporary one.
    #[cfg(windows)]
    #[test]
    fn a_published_file_is_no_longer_temporary() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::windows::fs::MetadataExt;

        /// `FILE_ATTRIBUTE_TEMPORARY`.
        const TEMPORARY: u32 = 0x100;

        let folder = tempfile::tempdir()?;
        let (plain, published) = (folder.path().join("plain"), folder.path().join("published"));
        fs::write(&plain, "plain")?;
        let staged = tempfile::NamedTempFile::new_in(folder.path())?;
        assert_ne!(fs::metadata(staged.path())?.file_attributes() & TEMPORARY, 0);
        let modified = fs::metadata(staged.path())?.modified()?;
        publish_staged(staged, &published)?;
        let status = fs::metadata(&published)?;
        assert_eq!(status.file_attributes(), fs::metadata(&plain)?.file_attributes());
        assert_eq!(status.modified()?, modified);
        Ok(())
    }

    /// A finished file takes the place of the program it replaces, and a missing finished file leaves that program as
    /// it was.
    #[test]
    fn a_finished_program_takes_its_place() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let output = folder.path().join("app");
        let new = folder.path().join("new");
        fs::write(&output, "old")?;
        fs::write(&new, "new")?;
        super::replace(&new, &output)?;
        assert_eq!(fs::read_to_string(&output)?, "new");
        assert!(super::replace(&new, &output).is_err());
        assert_eq!(fs::read_to_string(&output)?, "new");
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
        super::replace(&new, &output)?;
        assert_eq!(fs::read_to_string(&output)?, "newer");
        assert_eq!(fs::read_dir(folder.path())?.count(), 1);
        Ok(())
    }
}
