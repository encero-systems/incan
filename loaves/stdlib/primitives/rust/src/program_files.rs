//! Publishing a program file under a name that may be running.

use std::io;
use std::path::{Path, PathBuf};

/// Rename `staged` over the program `destination`, also while that program runs. Both paths must be on one volume.
///
/// On Unix this is one rename. On Windows it is one rename too wherever Windows allows it, but Windows refuses to
/// replace a program that runs, a read-only file and a file that another program holds. Then the old file is renamed to
/// `.<name>.old-<process>-<number>` in the same folder and `staged` takes its name. Between those two renames, and only
/// then, a reader finds no file at `destination`. A read-only program is replaced this way, as Unix replaces it.
///
/// The old program runs to its end from its new name. Each call first deletes the old files of this program that are
/// free; one that still runs, or that belongs to another process that still runs, stays for a later call. To find them,
/// each call on Windows lists the folder of `destination`. A name of more than about 230 characters leaves no room for
/// that ending, so such a program is replaced only while it does not run and is not read-only.
///
/// 1. A failure of the first rename for any other reason is returned as it is, and so is a refusal when `destination`
///    is not a regular file or cannot be renamed. Nothing has changed then.
/// 2. When `staged` cannot take the name, the old file gets it back, and the error of `staged` is returned. Where
///    another process has published a program there meanwhile, that program stays.
/// 3. When the old file cannot be put back either, the error names both failures, where the old file is, and that
///    `destination` is missing.
pub fn replace_running_program(staged: &Path, destination: &Path) -> io::Result<()> {
    crate::path_spelling::check_new_name(destination)?;
    host::replace_running_program(staged, destination)
}

/// The spelling of `program` that `std::process::Command` can start.
///
/// Windows starts no program by a plain path of 260 or more characters, and Rust hands it such a path unchanged: the
/// start fails with "cannot find the path" although the file is there. The verbatim spelling starts, so a path of that
/// length gets it, and the program then sees itself under it. A program given without `.exe` counts with it. A shorter
/// path, a bare name that is searched for, and a batch file, which `cmd` opens and which takes no verbatim path of that
/// length, stay as they are; so does every path on Unix.
pub fn startable_program(program: &Path) -> PathBuf {
    host::startable_program(program)
}

#[cfg(not(windows))]
mod host {
    //! A rename replaces a running program: the process keeps the old file.

    use std::io;
    use std::path::{Path, PathBuf};

    /// A Unix path starts as it is, up to the limit of the system.
    pub(super) fn startable_program(program: &Path) -> PathBuf {
        program.to_owned()
    }

    /// Rename over the destination.
    pub(super) fn replace_running_program(staged: &Path, destination: &Path) -> io::Result<()> {
        std::fs::rename(staged, destination)
    }
}

#[cfg(windows)]
pub(crate) mod host {
    //! Move the old file aside where Windows refuses to replace it.

    use crate::environment_names::environment_name_key;
    use crate::file_status::FileStatus;
    use std::ffi::{OsStr, OsString, c_void};
    use std::fs;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::{Component, Path, PathBuf, Prefix};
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
            let id = match folder.file_id_high {
                0 => folder.file_id.to_string(),
                high => format!("{}+{high}", folder.file_id),
            };
            let object = match folder.created {
                0 => id,
                created => format!("{id}@{created}"),
            };
            let name = format!(r"Local\incan-replace-program-{}:{object}", folder.volume);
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

    /// The first length, in UTF-16 units, at which Windows starts no program by its plain path.
    const UNSTARTABLE_UNITS: usize = 260;

    /// Put the verbatim prefix before the absolute form of a path that is too long without it.
    pub(super) fn startable_program(program: &Path) -> PathBuf {
        let batch = program
            .extension()
            .is_some_and(|kind| kind.eq_ignore_ascii_case("bat") || kind.eq_ignore_ascii_case("cmd"));
        if batch || program.components().count() < 2 {
            return program.to_owned();
        }
        let Ok(absolute) = std::path::absolute(program) else {
            return program.to_owned();
        };
        // Rust appends `.exe` to a program that is given without it, and the start gets that longer path.
        let ending = if absolute
            .extension()
            .is_some_and(|kind| kind.eq_ignore_ascii_case("exe"))
        {
            0
        } else {
            ".exe".len()
        };
        if absolute.as_os_str().encode_wide().count() + ending < UNSTARTABLE_UNITS {
            return program.to_owned();
        }
        let prefix = match absolute.components().next() {
            Some(Component::Prefix(prefix)) => prefix.kind(),
            _ => return program.to_owned(),
        };
        let mut spelled = OsString::from(r"\\?\");
        match prefix {
            Prefix::Disk(_) => spelled.push(&absolute),
            Prefix::UNC(server, share) => {
                spelled.push(r"UNC\");
                spelled.push(server);
                spelled.push(r"\");
                spelled.push(share);
                spelled.push(absolute.components().skip(1).collect::<PathBuf>());
            }
            _ => return program.to_owned(),
        }
        PathBuf::from(spelled)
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
        // Windows compares names without case, so an old file is found under every spelling of its program.
        let key = |name: &OsStr| environment_name_key(&name.to_string_lossy());
        let prefix = key(&prefix);
        entries
            .flatten()
            .filter_map(|entry| {
                let name = key(&entry.file_name());
                let (process, number) = name.strip_prefix(&prefix)?.split_once('-')?;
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
    pub(crate) fn folder(path: &Path) -> &Path {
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
    //! The tests that start a copy of this test program live with the Platform's pass-on of this function
    //! (`loaves/platform/rust/src/program_replacement/tests.rs`): a contained test run refuses to start a program from
    //! a folder that it may write, and the Platform's tests run uncontained.

    use super::replace_running_program;
    use incan_stdlib_tempfile::tempdir;
    use std::fs;
    use std::path::{Path, PathBuf};

    /// What a fallible test returns.
    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// The names in a folder that start with a dot.
    fn hidden(folder: &Path) -> std::io::Result<Vec<PathBuf>> {
        let entries = fs::read_dir(folder)?.collect::<Result<Vec<_>, _>>()?;
        let hidden = |path: &PathBuf| path.file_name().is_some_and(|name| name.as_encoded_bytes()[0] == b'.');
        Ok(entries.iter().map(fs::DirEntry::path).filter(hidden).collect())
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

    /// Only a path that Windows cannot start is spelled another way, on a disk and on a network share.
    #[cfg(windows)]
    #[test]
    fn a_long_program_path_is_spelled_verbatim() {
        use super::startable_program;
        use std::path::Path;

        let tail = [r"\x".repeat(130), r"\tool.exe".to_owned()].concat();
        for (given, expected) in [
            (format!(r"C:\a{tail}"), format!(r"\\?\C:\a{tail}")),
            (format!(r"C:/a/./b/..{tail}"), format!(r"\\?\C:\a{tail}")),
            (format!(r"\\server\share{tail}"), format!(r"\\?\UNC\server\share{tail}")),
        ] {
            assert_eq!(
                startable_program(Path::new(&given)).as_os_str(),
                expected.as_str(),
                "{given}"
            );
        }
        for kept in [
            r"C:\a\tool.exe".to_owned(),
            "tool.exe".to_owned(),
            format!(r"C:\{}\tool.exe", "x".repeat(247)),
            format!(r"\\?\C:\a{tail}"),
            format!(r"C:\a{}\tool.cmd", r"\x".repeat(150)),
        ] {
            assert_eq!(startable_program(Path::new(&kept)).as_os_str(), kept.as_str(), "{kept}");
        }
    }

    /// The old file of a program goes with the next call, also where that spells the program with other letter case,
    /// which names the same program on Windows; what belongs to another name stays.
    #[cfg(windows)]
    #[test]
    fn an_old_file_goes_whatever_the_case_of_the_name() -> TestResult {
        let directory = tempdir()?;
        let at = |name: &str| directory.path().join(name);
        let gone = format!(".Tool.exe.old-{}-7", std::process::id());
        let other = format!(".Tool2.exe.old-{}-7", std::process::id());
        for name in ["Tool.exe", &gone, &other] {
            fs::write(at(name), "old")?;
        }
        fs::write(at("staged"), "new")?;
        replace_running_program(&at("staged"), &at("tOOL.EXE"))?;
        assert!(!at(&gone).exists() && at(&other).exists());
        assert_eq!(fs::read(at("Tool.exe"))?, b"new");
        Ok(())
    }

    /// A program given without `.exe`, which the start appends, gets the spelling by its whole length, and starts.
    #[cfg(windows)]
    #[test]
    fn a_program_without_its_ending_starts_from_a_long_path() -> TestResult {
        use super::startable_program;
        use std::os::windows::ffi::OsStrExt;

        let directory = tempdir()?;
        let source = std::path::PathBuf::from(std::env::var_os("SystemRoot").ok_or("no Windows folder")?)
            .join(r"System32\where.exe");
        let units = |path: &std::path::Path| path.as_os_str().encode_wide().count();
        let mut folder = directory.path().canonicalize()?;
        folder = folder.to_str().ok_or("not Unicode")?.trim_start_matches(r"\\?\").into();
        while units(&folder) < 200 {
            folder.push("d".repeat(20));
        }
        fs::create_dir_all(&folder)?;
        for length in [255, 256, 259, 260] {
            let program = folder.join("p".repeat(length - units(&folder) - 1));
            assert_eq!(units(&program), length);
            fs::copy(&source, program.with_extension("exe"))?;
            let ended = std::process::Command::new(startable_program(&program))
                .arg("/?")
                .output();
            assert!(
                ended.is_ok_and(|output| output.status.success()),
                "{length} characters without the ending"
            );
        }
        Ok(())
    }
}
