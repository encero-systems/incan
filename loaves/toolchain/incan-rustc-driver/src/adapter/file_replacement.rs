//! Naming a compiled program the way its target names programs, and moving finished files to where they are read.
//!
//! A program that may be running is replaced through the platform layer's one route for it
//! (`incan_platform_clock::replace_running_program`): one rename on Unix, and on Windows, which refuses to replace a
//! running program, the old file is moved aside first.

use std::io;
use std::path::Path;

use incan_std_primitives::held_files::when_free;

pub(crate) use super::stable_link::whole_file::{publish_staged, rename_staged};

/// The file name rustc is given for a program `stem` of `target`: with the target's executable suffix (`.exe` on
/// Windows), since rustc writes exactly the name it is given and derives the program's debug file from it.
pub(crate) fn program_file_name(stem: &str, target: &str) -> String {
    match super::development_link::described(target) {
        Some(target) => format!("{stem}{}", target.options.exe_suffix),
        None => stem.to_owned(),
    }
}

/// Move the finished file `new` to `output`, also while `output` is a program that runs, through
/// `incan_platform_clock::replace_running_program`. A file that another process holds open for a moment, which Windows
/// lets nobody move aside either, is waited for ([`when_free`]).
pub(crate) fn replace(new: &Path, output: &Path) -> io::Result<()> {
    when_free(&[new, output], || {
        incan_platform_clock::replace_running_program(new, output)
    })
}

/// Publish the staged temporary file `staged` at `destination`, where no file may be yet: one that is there stays, and
/// the staged file is removed. The staged file is closed first, and one that another process holds open for a moment is
/// waited for ([`when_free`]).
pub(crate) fn publish_new(staged: tempfile::NamedTempFile, destination: &Path) -> io::Result<()> {
    let staged = staged.into_temp_path();
    let from = staged.to_path_buf();
    let mut staged = Some(staged);
    when_free(&[&from], || {
        let Some(path) = staged.take() else {
            return Ok(());
        };
        path.persist_noclobber(destination).map_err(|refused| {
            staged = Some(refused.path);
            refused.error
        })
    })
}

#[cfg(test)]
mod tests {
    #[cfg(windows)]
    use super::publish_staged;
    use super::{program_file_name, publish_new};
    use std::fs;

    /// A new file takes a free name and never one that is taken, whose file stays; neither leaves a staged file.
    #[test]
    fn a_new_file_never_replaces_one() -> Result<(), Box<dyn std::error::Error>> {
        use std::io::Write;

        let folder = tempfile::tempdir()?;
        let output = folder.path().join("packet");
        for (text, published) in [("first", true), ("second", false)] {
            let mut staged = tempfile::NamedTempFile::new_in(folder.path())?;
            staged.write_all(text.as_bytes())?;
            match publish_new(staged, &output) {
                Ok(()) => assert!(published),
                Err(error) => assert_eq!((published, error.kind()), (false, std::io::ErrorKind::AlreadyExists)),
            }
        }
        assert_eq!(fs::read_to_string(&output)?, "first");
        assert_eq!(fs::read_dir(folder.path())?.count(), 1);
        Ok(())
    }

    /// A staged file that another process opens before it has its name, as a scanner does, is waited for.
    #[cfg(windows)]
    #[test]
    fn a_new_file_held_for_a_moment_is_published() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::windows::fs::OpenOptionsExt;

        /// Read and write sharing: the holder lets others use the file and nobody rename it.
        const SHARE_READ_WRITE: u32 = 3;

        let folder = tempfile::tempdir()?;
        let output = folder.path().join("packet");
        let staged = tempfile::NamedTempFile::new_in(folder.path())?;
        let holder = fs::OpenOptions::new()
            .read(true)
            .share_mode(SHARE_READ_WRITE)
            .open(staged.path())?;
        let holder = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(150));
            drop(holder);
        });
        publish_new(staged, &output)?;
        holder.join().map_err(|_| "the holder failed")?;
        assert_eq!(fs::read_dir(folder.path())?.count(), 1);
        assert!(output.is_file());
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

    /// A file published under a free name has the attributes of any new file: Windows no longer treats it as a
    /// temporary one.
    #[cfg(windows)]
    #[test]
    fn a_new_file_is_no_longer_temporary() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::windows::fs::MetadataExt;

        let folder = tempfile::tempdir()?;
        let (plain, published) = (folder.path().join("plain"), folder.path().join("published"));
        fs::write(&plain, "plain")?;
        publish_new(tempfile::NamedTempFile::new_in(folder.path())?, &published)?;
        let attributes = |path| fs::metadata(path).map(|found| found.file_attributes());
        assert_eq!(attributes(&published)?, attributes(&plain)?);
        Ok(())
    }
}
