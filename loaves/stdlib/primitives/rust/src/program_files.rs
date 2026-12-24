//! Publishing a program file under a name that may be running.

use std::io;
use std::path::Path;

/// Rename `staged` over the program `destination`, also while that program runs. Both paths must be on one volume.
///
/// On Unix this is one rename. On Windows it is one rename too wherever Windows allows it, but Windows refuses to
/// replace a program that runs, a read-only file and a file that another program holds. Then the old file is renamed to
/// `.<name>.old-<process>-<number>` in the same folder and `staged` takes its name. Between those two renames, and only
/// then, a reader finds no file at `destination`. A read-only program is replaced this way, as Unix replaces it.
///
/// The old program runs to its end from its new name. Each call first deletes the old files of this program that are
/// free; one that still runs, or that belongs to another process that still runs, stays for a later call. To find them,
/// each call on Windows lists the folder of `destination`.
///
/// 1. A failure of the first rename for any other reason is returned as it is, and so is a refusal when `destination`
///    is not a regular file or cannot be renamed. Nothing has changed then.
/// 2. When `staged` cannot take the name, the old file gets it back, and the error of `staged` is returned. Where
///    another process has published a program there meanwhile, that program stays.
/// 3. When the old file cannot be put back either, the error names both failures, where the old file is, and that
///    `destination` is missing.
pub fn replace_running_program(staged: &Path, destination: &Path) -> io::Result<()> {
    host::replace_running_program(staged, destination)
}

#[cfg(not(windows))]
mod host {
    //! A rename replaces a running program: the process keeps the old file.

    use std::io;
    use std::path::Path;

    /// Rename over the destination.
    pub(super) fn replace_running_program(staged: &Path, destination: &Path) -> io::Result<()> {
        std::fs::rename(staged, destination)
    }
}

#[cfg(windows)]
pub(crate) mod host {
    //! Move the old file aside where Windows refuses to replace it.

    use crate::file_status::FileStatus;
    use std::ffi::{OsStr, OsString, c_void};
    use std::fs;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Mutex, PoisonError};

    /// `ERROR_ACCESS_DENIED`, `ERROR_SHARING_VIOLATION` and `ERROR_USER_MAPPED_FILE`: the file runs, is read-only, is
    /// held or is mapped.
    const HELD: [i32; 3] = [5, 32, 1224];
    const ERROR_INVALID_PARAMETER: i32 = 87;
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const WAIT_OBJECT_0: u32 = 0;
    /// The wait succeeded, and the process that held the mutex ended without releasing it.
    const WAIT_ABANDONED: u32 = 0x80;
    /// How long to wait for another process that moves a program of the same folder, which takes milliseconds.
    const TURN_MILLISECONDS: u32 = 10_000;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        /// Rename a file or folder; without flags an existing target and another volume are refused.
        fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
        /// Open the process `id` with the rights `access`; null on failure.
        fn OpenProcess(access: u32, inherit: i32, id: u32) -> *mut c_void;
        /// Create or open the mutex `name`; null on failure.
        fn CreateMutexW(attributes: *const c_void, owned: i32, name: *const u16) -> *mut c_void;
        /// Give up a mutex this thread holds.
        fn ReleaseMutex(mutex: *mut c_void) -> i32;
        /// Wait up to `milliseconds` for a process to have ended or for a mutex to be free.
        fn WaitForSingleObject(object: *mut c_void, milliseconds: u32) -> u32;
    }

    /// One replacement at a time in this process, so that none deletes the file another has moved aside.
    static REPLACING: Mutex<()> = Mutex::new(());

    /// The turn to move programs of one folder aside, given up when it is dropped, or by Windows when the process ends.
    struct Turn(OwnedHandle);

    impl Turn {
        /// Wait for the turn in the folder of `path`. The mutex is named by the folder's identity, so every spelling of
        /// the folder has one, for all processes of the user's session.
        fn take(path: &Path) -> io::Result<Self> {
            let folder = FileStatus::of_path(folder(path), true)?;
            let name = format!(
                r"Local\incan-replace-program-{:x}-{:x}-{:x}",
                folder.volume, folder.file_id_high, folder.file_id
            );
            let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
            // SAFETY: the name ends in a zero and lives for the call; null attributes are the default ones.
            let mutex = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
            if mutex.is_null() {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: the call above returned this handle, and nothing else owns it.
            let mutex = unsafe { OwnedHandle::from_raw_handle(mutex) };
            // SAFETY: the handle is open with the right to wait.
            match unsafe { WaitForSingleObject(mutex.as_raw_handle(), TURN_MILLISECONDS) } {
                WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(Self(mutex)),
                _ => Err(io::Error::from(io::ErrorKind::TimedOut)),
            }
        }
    }

    impl Drop for Turn {
        /// Let the next one move.
        fn drop(&mut self) {
            // SAFETY: the handle is open, and the thread that took the turn still holds it: `Turn` never leaves it.
            unsafe { ReleaseMutex(self.0.as_raw_handle()) };
        }
    }

    /// Try the plain rename, then the two steps.
    pub(super) fn replace_running_program(staged: &Path, destination: &Path) -> io::Result<()> {
        let _turn = REPLACING.lock().unwrap_or_else(PoisonError::into_inner);
        // Without a program at the name, an old file may be the only copy that a killed process left.
        if destination.exists() {
            for (old, process) in leftovers(destination) {
                if process == std::process::id() || !is_running(process) {
                    let _ = fs::remove_file(old);
                }
            }
        }
        let Err(refused) = fs::rename(staged, destination) else {
            return Ok(());
        };
        let regular = |path: &Path| fs::symlink_metadata(path).is_ok_and(|found| found.is_file());
        if !is_held(&refused) || !regular(staged) {
            return Err(refused);
        }
        // With two processes in the steps below, one could move the other's new program aside as the old one.
        let Ok(_steps) = Turn::take(destination) else {
            return Err(refused);
        };
        if !regular(destination) {
            return match fs::symlink_metadata(destination) {
                // Another process is between its two renames: the name is free.
                Err(error) if error.kind() == io::ErrorKind::NotFound => fs::rename(staged, destination),
                _ => Err(refused),
            };
        }
        let old = match move_aside(destination) {
            Ok(old) => old,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return fs::rename(staged, destination),
            Err(_) => return Err(refused),
        };
        match fs::rename(staged, destination) {
            Ok(()) => {
                let _ = fs::remove_file(old);
                Ok(())
            }
            Err(error) => Err(put_back(&old, destination, error)),
        }
    }

    /// Give the old file its name back after `error`, and return the error to report.
    pub(super) fn put_back(old: &Path, destination: &Path, error: io::Error) -> io::Error {
        let Err(stuck) = rename_new(old, destination) else {
            return error;
        };
        if destination.exists() {
            // Another process published there meanwhile, so nobody needs the old file.
            let _ = fs::remove_file(old);
            return error;
        }
        io::Error::new(
            error.kind(),
            format!(
                "{} is now missing: the new file could not take its name ({error}), and the old file, now {}, could not \
                 be put back ({stuck})",
                destination.display(),
                old.display()
            ),
        )
    }

    /// Whether Windows refused because of how the file is used or marked.
    pub(crate) fn is_held(error: &io::Error) -> bool {
        error.raw_os_error().is_some_and(|code| HELD.contains(&code))
    }

    /// Rename `path` to a free hidden name in its own folder and return that name.
    pub(crate) fn move_aside(path: &Path) -> io::Result<PathBuf> {
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        let prefix = old_prefix(path)?;
        loop {
            let mut name = prefix.clone();
            let number = NUMBER.fetch_add(1, Ordering::Relaxed);
            name.push(format!("{}-{number}", std::process::id()));
            let old = path.with_file_name(name);
            match rename_new(path, &old) {
                Ok(()) => return Ok(old),
                // An earlier process with this number left it.
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
    }

    /// What is left of earlier moves of `path`, each with the process that made it.
    pub(crate) fn leftovers(path: &Path) -> Vec<(PathBuf, u32)> {
        let (Ok(prefix), Ok(entries)) = (old_prefix(path), fs::read_dir(folder(path))) else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name();
                let rest = name.as_encoded_bytes().strip_prefix(prefix.as_encoded_bytes())?;
                let (process, number) = std::str::from_utf8(rest).ok()?.split_once('-')?;
                number.parse::<u32>().ok()?;
                Some((entry.path(), process.parse().ok()?))
            })
            .collect()
    }

    /// The start of the names that `path` is moved aside to: `.<name>.old-`.
    fn old_prefix(path: &Path) -> io::Result<OsString> {
        let name = path
            .file_name()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, format!("{} has no name", path.display())))?;
        let mut prefix = OsString::from(".");
        prefix.push(name);
        prefix.push(".old-");
        Ok(prefix)
    }

    /// The folder that holds `path`.
    fn folder(path: &Path) -> &Path {
        match path.parent() {
            Some(folder) if folder != Path::new("") => folder,
            _ => Path::new("."),
        }
    }

    /// Rename within one volume, and never over something that exists.
    fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
        let wide = |path: &Path| -> io::Result<Vec<u16>> {
            // The canonical folder also serves a path over 260 characters; the entry itself is not followed.
            let physical = fs::canonicalize(folder(path))?.join(path.file_name().unwrap_or(OsStr::new("")));
            Ok(physical.as_os_str().encode_wide().chain([0]).collect())
        };
        let (from, to) = (wide(from)?, wide(to)?);
        // SAFETY: both names end in a zero and live for the call.
        if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Whether the process `id` runs. One that may not be asked counts as running.
    fn is_running(id: u32) -> bool {
        // SAFETY: the call takes plain numbers.
        let process = unsafe { OpenProcess(SYNCHRONIZE, 0, id) };
        if process.is_null() {
            return io::Error::last_os_error().raw_os_error() != Some(ERROR_INVALID_PARAMETER);
        }
        // SAFETY: the call above returned this handle, and nothing else owns it.
        let process = unsafe { OwnedHandle::from_raw_handle(process) };
        // SAFETY: the handle is open with the right to wait.
        unsafe { WaitForSingleObject(process.as_raw_handle(), 0) != WAIT_OBJECT_0 }
    }
}

#[cfg(test)]
mod tests {
    use super::replace_running_program;
    use incan_stdlib_tempfile::tempdir;
    use std::fs;
    use std::io::Read;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    /// What a fallible test returns.
    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Tells a child process of this file what to do.
    const TASK: &str = "INCAN_TEST_PROGRAM_TASK";

    /// The name of a program on this host.
    fn program_name(name: &str) -> String {
        format!("{name}{}", std::env::consts::EXE_SUFFIX)
    }

    /// Write a copy of this test program that ends in `mark`, one byte.
    fn write_program(path: &Path, mark: u8) -> TestResult {
        fs::copy(std::env::current_exe()?, path)?;
        let mut file = fs::OpenOptions::new().append(true).open(path)?;
        std::io::Write::write_all(&mut file, &[mark])?;
        Ok(())
    }

    /// The last byte of a file.
    fn mark_of(path: &Path) -> Result<u8, Box<dyn std::error::Error>> {
        Ok(*fs::read(path)?.last().ok_or("empty")?)
    }

    /// Start one of the child tests of `program` with its task.
    fn start(program: &Path, test: &str, task: &str) -> std::io::Result<Child> {
        let started = Instant::now();
        loop {
            let child = Command::new(program)
                .args([
                    &format!("program_files::tests::{test}"),
                    "--exact",
                    "--ignored",
                    "--nocapture",
                ])
                .env(TASK, task)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn();
            match child {
                // On Linux a child that another test is starting still holds the file this test wrote.
                Err(error)
                    if error.kind() == std::io::ErrorKind::ExecutableFileBusy
                        && started.elapsed() < Duration::from_secs(5) =>
                {
                    std::thread::yield_now();
                }
                started => return started,
            }
        }
    }

    /// Start the program so that it runs until its input is closed, and wait until it runs.
    fn start_waiting(program: &Path) -> Result<Child, Box<dyn std::error::Error>> {
        let mut child = start(program, "a_program_that_waits", "wait")?;
        let output = child.stdout.as_mut().ok_or("no output")?;
        let mut seen = Vec::new();
        while !seen.ends_with(b"program runs") {
            let mut byte = [0];
            output.read_exact(&mut byte)?;
            seen.push(byte[0]);
        }
        Ok(child)
    }

    /// Let a waiting program end, and say whether it ended well.
    fn finish(mut child: Child) -> std::io::Result<bool> {
        drop(child.stdin.take());
        Ok(child.wait_with_output()?.status.success())
    }

    /// The names in a folder that start with a dot.
    fn hidden(folder: &Path) -> std::io::Result<Vec<PathBuf>> {
        let entries = fs::read_dir(folder)?.collect::<Result<Vec<_>, _>>()?;
        let hidden = |path: &PathBuf| path.file_name().is_some_and(|name| name.as_encoded_bytes()[0] == b'.');
        Ok(entries.iter().map(fs::DirEntry::path).filter(hidden).collect())
    }

    /// Started by the tests below: say that it runs, then wait for the end of its input.
    #[test]
    #[ignore = "started as a child process by the tests of this file"]
    fn a_program_that_waits() -> TestResult {
        if std::env::var(TASK).is_ok_and(|task| task == "wait") {
            print!("program runs");
            std::io::Write::flush(&mut std::io::stdout())?;
            std::io::stdin().read_to_end(&mut Vec::new())?;
        }
        Ok(())
    }

    /// A program is replaced twice while its earlier versions run; each version runs to its end, the new one starts by
    /// the same name, and the old files are gone once their programs have ended.
    #[test]
    fn a_running_program_is_replaced() -> TestResult {
        let directory = tempdir()?;
        let (program, staged) = (
            directory.path().join(program_name("tool")),
            directory.path().join("staged"),
        );
        let mut running = Vec::new();
        write_program(&program, b'1')?;
        for mark in *b"23" {
            running.push(start_waiting(&program)?);
            write_program(&staged, mark)?;
            replace_running_program(&staged, &program)?;
            assert_eq!(mark_of(&program)?, mark);
            assert!(!staged.exists());
        }
        assert_eq!(hidden(directory.path())?.len(), if cfg!(windows) { 2 } else { 0 });
        // Another program's old file is not this program's to delete.
        let other = directory.path().join(format!(".{}.old-1-1", program_name("tool2")));
        fs::write(&other, "x")?;
        running.push(start_waiting(&program)?);
        for child in running {
            assert!(finish(child)?);
        }
        write_program(&staged, b'4')?;
        replace_running_program(&staged, &program)?;
        assert_eq!(hidden(directory.path())?, [other]);
        assert_eq!(mark_of(&program)?, b'4');
        Ok(())
    }

    /// A name without a program is published plainly; a missing staged file and a folder at the name change nothing.
    #[test]
    fn an_ordinary_failure_changes_nothing() -> TestResult {
        let directory = tempdir()?;
        let at = |name: &str| directory.path().join(name);
        fs::write(at("staged"), "new")?;
        replace_running_program(&at("staged"), &at("tool"))?;
        assert_eq!(fs::read(at("tool"))?, b"new");
        let missing = replace_running_program(&at("absent"), &at("tool"))
            .err()
            .ok_or("replaced")?;
        assert_eq!(missing.kind(), std::io::ErrorKind::NotFound);
        assert_eq!(fs::read(at("tool"))?, b"new");
        fs::create_dir(at("folder"))?;
        fs::write(at("staged"), "new")?;
        assert!(replace_running_program(&at("staged"), &at("folder")).is_err());
        assert!(at("folder").is_dir() && at("staged").is_file());
        assert!(hidden(directory.path())?.is_empty());
        Ok(())
    }

    /// A read-only program is replaced on every host, running or not, and its old file does not stay.
    #[test]
    fn a_read_only_program_is_replaced() -> TestResult {
        let directory = tempdir()?;
        let (program, staged) = (directory.path().join("tool"), directory.path().join("staged"));
        fs::write(&program, "old")?;
        let mut permissions = fs::metadata(&program)?.permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&program, permissions)?;
        fs::write(&staged, "new")?;
        replace_running_program(&staged, &program)?;
        assert_eq!(fs::read(&program)?, b"new");
        assert!(!fs::metadata(&program)?.permissions().readonly());
        assert!(hidden(directory.path())?.is_empty());
        Ok(())
    }

    /// When the new file cannot take the name, the old program has it again and nothing is left aside.
    #[cfg(windows)]
    #[test]
    fn a_failed_replacement_restores_the_program() -> TestResult {
        use std::os::windows::fs::OpenOptionsExt;

        let directory = tempdir()?;
        let (program, staged) = (directory.path().join("tool.exe"), directory.path().join("staged"));
        write_program(&program, b'1')?;
        write_program(&staged, b'2')?;
        let running = start_waiting(&program)?;
        // A file that is open without sharing cannot be renamed.
        let held = fs::OpenOptions::new().read(true).share_mode(0).open(&staged)?;
        let error = replace_running_program(&staged, &program).err().ok_or("replaced")?;
        assert_eq!(error.raw_os_error(), Some(32));
        assert_eq!(mark_of(&program)?, b'1');
        assert!(hidden(directory.path())?.is_empty());
        drop(held);
        assert!(finish(running)?);
        assert!(finish(start_waiting(&program)?)?);
        Ok(())
    }

    /// A program that cannot be put back is reported with both failures; one that another process published stays.
    #[cfg(windows)]
    #[test]
    fn a_program_that_cannot_be_put_back_is_named_missing() -> TestResult {
        let directory = tempdir()?;
        let (program, old) = (directory.path().join("tool"), directory.path().join("old"));
        let error = super::host::put_back(&old, &program, std::io::Error::from_raw_os_error(32));
        let text = error.to_string();
        for part in ["tool is now missing", "(os error 32)", "(os error 2)"] {
            assert!(text.contains(part), "{part}: {text}");
        }
        fs::write(&old, "old")?;
        fs::write(&program, "another")?;
        let error = super::host::put_back(&old, &program, std::io::Error::from_raw_os_error(32));
        assert_eq!(error.raw_os_error(), Some(32));
        assert_eq!(fs::read(&program)?, b"another");
        assert!(!old.exists());
        Ok(())
    }

    /// A process that still runs may be between its two renames, so its old file stays; so does the only copy.
    #[cfg(windows)]
    #[test]
    fn an_old_file_that_may_be_needed_stays() -> TestResult {
        let directory = tempdir()?;
        let (program, staged) = (directory.path().join("tool"), directory.path().join("staged"));
        let publisher = start_waiting(&std::env::current_exe()?)?;
        let theirs = directory.path().join(format!(".tool.old-{}-0", publisher.id()));
        fs::write(&theirs, "x")?;
        fs::write(&program, "old")?;
        fs::write(&staged, "new")?;
        replace_running_program(&staged, &program)?;
        assert!(theirs.exists());
        assert!(finish(publisher)?);
        fs::remove_file(&program)?;
        assert!(replace_running_program(&staged, &program).is_err());
        assert!(theirs.exists());
        fs::write(&program, "old")?;
        assert!(replace_running_program(&staged, &program).is_err());
        assert!(!theirs.exists());
        Ok(())
    }

    /// Started by the test below: publish a program many times while it runs.
    #[test]
    #[ignore = "started as a child process by two_processes_replace_one_running_program"]
    fn a_process_that_publishes() -> TestResult {
        let task = std::env::var(TASK)?;
        let (mark, folder) = task.split_at(1);
        let folder = Path::new(folder);
        let (program, staged) = (folder.join(program_name("tool")), folder.join(format!("staged-{mark}")));
        let started = Instant::now();
        while !folder.join("go").exists() && started.elapsed() < Duration::from_secs(20) {
            std::thread::yield_now();
        }
        let (mut published, mut refused, mut running) = (0, 0, Vec::new());
        for _ in 0..8 {
            write_program(&staged, mark.as_bytes()[0])?;
            match replace_running_program(&staged, &program) {
                Ok(()) => published += 1,
                Err(error) => {
                    // The plain refusal: access denied, or the file is in use. Nothing else, and never a lost program.
                    assert!(
                        cfg!(windows) && matches!(error.raw_os_error(), Some(5 | 32 | 1224)),
                        "{error}"
                    );
                    refused += 1;
                }
            }
            // The other process may have the name empty at this moment.
            if let Ok(child) = start(&program, "a_program_that_waits", "wait") {
                running.push(child);
            }
        }
        for child in running {
            assert!(finish(child)?);
        }
        println!("published {published}, refused {refused}");
        assert!(published > 0);
        Ok(())
    }

    /// Two processes publish the same running program at once: each replacement succeeds or is refused cleanly, and a
    /// complete program is there at the end.
    #[test]
    fn two_processes_replace_one_running_program() -> TestResult {
        let directory = tempdir()?;
        let program = directory.path().join(program_name("tool"));
        write_program(&program, b'0')?;
        let first = start_waiting(&program)?;
        let folder = directory.path().to_str().ok_or("not Unicode")?;
        let publishers = ["a", "b"].map(|mark| {
            std::env::current_exe().and_then(|own| start(&own, "a_process_that_publishes", &format!("{mark}{folder}")))
        });
        fs::write(directory.path().join("go"), "")?;
        for publisher in publishers {
            let output = publisher?.wait_with_output()?;
            let text = String::from_utf8_lossy(&output.stdout);
            println!("{text}");
            assert!(output.status.success() && text.contains("published"), "{text}");
        }
        assert!(finish(first)?);
        assert!(matches!(mark_of(&program)?, b'a' | b'b'));
        assert!(finish(start_waiting(&program)?)?);
        Ok(())
    }
}
