//! File system calls that Rust's standard library offers only per host, or that need other rights on Windows.
//!
//! The Incan path modules call these on every host. On Unix each one is the call those modules always made.

use std::fs::File;
use std::io;
use std::path::Path;

pub use crate::file_mode::set_file_mode;
use crate::path_spelling::check_new_name;

/// The size of a volume in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VolumeSpace {
    /// All bytes of the volume. On Windows a disk quota counts as the volume's size.
    pub total: u64,
    /// The bytes in use.
    pub used: u64,
    /// The bytes this user can still write, which can be fewer than are free.
    pub free: u64,
}

/// The size of the volume that holds the file or folder at `path`.
pub fn volume_space(path: &str) -> io::Result<VolumeSpace> {
    host::volume_space(path)
}

/// Create a symbolic link at `link` that holds `target`. The target need not exist.
///
/// Windows has separate links for files and for folders: the link is a folder link when the target is a folder at this
/// moment, else a file link. It stores the target with `\` separators, since Windows does not follow a link that holds
/// `/`. An ordinary Windows account may not create symbolic links; the call then fails with
/// [`io::ErrorKind::PermissionDenied`] and makes no copy or junction instead.
pub fn create_symlink<T: AsRef<Path>, L: AsRef<Path>>(target: T, link: L) -> io::Result<()> {
    check_new_name(link.as_ref())?;
    host::create_symlink(target.as_ref(), link.as_ref())
}

/// Write a file, or the entries of a folder, through to its device.
///
/// Windows flushes only through a handle that may write, so a file must be flushed before it is made read-only: later
/// the call fails with [`io::ErrorKind::PermissionDenied`].
pub fn sync_entry(path: &str) -> io::Result<()> {
    host::open_to_sync(path)?.sync_all()
}

/// Open the file or folder at `path` to set its times, which Windows allows only through a handle opened for that.
pub fn open_to_set_times(path: &str) -> io::Result<File> {
    host::open_to_set_times(path)
}

/// Remove the file or link at `path`; never what a link points to.
///
/// A Windows link to a folder, a junction among them, is removed as a folder: removing it as a file fails there with
/// error 5. The folder at which a volume is mounted looks like such a link; it is refused as busy, as Unix refuses a
/// mount, because removing it would take the volume away from there.
pub fn remove_entry(path: &str) -> io::Result<()> {
    host::remove_entry(path)
}

/// Remove a directory tree without following links and without clearing any file's read-only attribute. Unix keeps
/// its ordinary recursive removal. Windows deletes each file name with the same primitive as `remove_entry`, so a
/// hard-linked sealed payload keeps its protection through every other name. Open programs and access errors are
/// returned; the caller decides when an unselected generation may be retried.
pub fn remove_directory_tree(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        std::fs::remove_dir_all(path)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        let kind = std::fs::symlink_metadata(path)?.file_type();
        if kind.is_symlink_dir() {
            return host::remove_entry_path(path);
        }
        if !kind.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                "tree root is not a directory",
            ));
        }
        for entry in std::fs::read_dir(path)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() && !kind.is_symlink() {
                remove_directory_tree(&entry.path())?;
            } else {
                host::remove_entry_path(&entry.path())?;
            }
        }
        std::fs::remove_dir(path)
    }
}

/// The stable kind name of a failed file system call, from its error text.
///
/// Unix texts are recognized by their words. Windows texts follow the language of the system, so there the error number
/// that Rust appends decides, and the words only where there is none.
pub fn error_kind(message: &str) -> String {
    let kind = match host::numbered_kind(message) {
        Some(kind) => kind,
        None => worded_kind(message),
    };
    kind.to_owned()
}

/// The kind name that the words of an error text give.
fn worded_kind(message: &str) -> &'static str {
    let holds = |words: &[&str]| words.iter().any(|word| message.contains(word));
    if holds(&["No such file", "not found"]) {
        "not_found"
    } else if holds(&["Resource busy", "resource busy", "Text file busy"]) {
        "busy"
    } else if holds(&["unsupported", "Unsupported"]) {
        "unsupported"
    } else if holds(&["cross-device", "Cross-device", "EXDEV"]) {
        "cross_device"
    } else if holds(&["Permission"]) {
        "permission_denied"
    } else if holds(&["exists"]) {
        "already_exists"
    } else {
        "other"
    }
}

/// The Unix side: the calls the Incan modules made themselves.
#[cfg(unix)]
mod host {
    use std::fs::File;
    use std::io;
    use std::path::Path;

    use super::VolumeSpace;

    /// Count in the volume's fundamental block size, the unit of its block counts.
    pub(super) fn volume_space(path: &str) -> io::Result<VolumeSpace> {
        let status = rustix::fs::statvfs(path)?;
        let bytes = |blocks: u64| blocks.saturating_mul(status.f_frsize);
        Ok(VolumeSpace {
            total: bytes(status.f_blocks),
            used: bytes(status.f_blocks.saturating_sub(status.f_bfree)),
            free: bytes(status.f_bavail),
        })
    }

    /// Store the target as it is given.
    pub(super) fn create_symlink(target: &Path, link: &Path) -> io::Result<()> {
        std::os::unix::fs::symlink(target, link)
    }

    /// Any handle can be flushed. It is opened without waiting, so a FIFO is refused by the flush instead of holding
    /// the call until a writer comes.
    pub(super) fn open_to_sync(path: &str) -> io::Result<File> {
        open_without_waiting(path)
    }

    /// Any handle of the owner can set times. It is opened without waiting, so a FIFO takes its times at once.
    pub(super) fn open_to_set_times(path: &str) -> io::Result<File> {
        open_without_waiting(path)
    }

    /// Open `path` for reading without waiting for a peer: a plain open of a FIFO waits until a writer opens it,
    /// forever when none does, and a device may wait for its line. The flag changes nothing for a file or a folder.
    fn open_without_waiting(path: &str) -> io::Result<File> {
        use std::os::unix::fs::OpenOptionsExt;

        let nonblocking = rustix::fs::OFlags::NONBLOCK.bits().cast_signed();
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(nonblocking)
            .open(path)
    }

    /// Every link is removed as a file.
    pub(super) fn remove_entry(path: &str) -> io::Result<()> {
        std::fs::remove_file(path)
    }

    /// Unix errors are named by their words alone, as they always were.
    pub(super) fn numbered_kind(_message: &str) -> Option<&'static str> {
        None
    }
}

/// The Windows side.
#[cfg(windows)]
mod host {
    use std::ffi::OsString;
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::fs::OpenOptionsExt;
    use std::path::Path;

    use super::VolumeSpace;

    /// Open a folder like a file.
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    /// The right to change contents, or the entries of a folder.
    const FILE_WRITE_DATA: u32 = 0x2;
    /// The right to change times and attributes.
    const FILE_WRITE_ATTRIBUTES: u32 = 0x100;
    /// The refusal of a symbolic link to an account that may not create one.
    const ERROR_PRIVILEGE_NOT_HELD: i32 = 1314;
    /// `ERROR_INVALID_FUNCTION` and `ERROR_NOT_SUPPORTED`: the file system has no such operation.
    const NOT_OFFERED: [i32; 2] = [1, 50];
    /// `ERROR_SHARING_VIOLATION`, `ERROR_LOCK_VIOLATION` and `ERROR_USER_MAPPED_FILE`: another program holds the file
    /// or a range of it, or has it mapped into its memory.
    const HELD: [i32; 3] = [32, 33, 1224];

    #[link(name = "kernel32")]
    unsafe extern "system" {
        /// The space of the volume that holds `folder`: free for this account, total, and free on the volume.
        fn GetDiskFreeSpaceExW(folder: *const u16, available: *mut u64, total: *mut u64, free: *mut u64) -> i32;
    }

    /// Ask for the folder's volume, or for a file's folder, since Windows takes no file here.
    pub(super) fn volume_space(path: &str) -> io::Result<VolumeSpace> {
        // The canonical form also serves a relative path, a link and a path over 260 characters.
        let physical = std::fs::canonicalize(path)?;
        let folder = if physical.is_dir() {
            physical.as_path()
        } else {
            physical.parent().unwrap_or(&physical)
        };
        // Without its last separator the root of a mounted volume would name the folder that holds the mount.
        let name = folder.join("").as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
        let (mut available, mut total, mut unused) = (0, 0, 0);
        // SAFETY: the name is zero-ended and lives for the call, which writes three 64-bit counts.
        if unsafe { GetDiskFreeSpaceExW(name.as_ptr(), &raw mut available, &raw mut total, &raw mut unused) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(VolumeSpace {
            total,
            used: total.saturating_sub(unused),
            free: available,
        })
    }

    /// Pick the link's kind by what the target is now, seen from the link's own folder.
    pub(super) fn create_symlink(target: &Path, link: &Path) -> io::Result<()> {
        // Unit by unit, so a name that is not Unicode is stored unchanged.
        let units = target.as_os_str().encode_wide();
        let stored = OsString::from_wide(
            &units
                .map(|unit| {
                    if unit == u16::from(b'/') {
                        u16::from(b'\\')
                    } else {
                        unit
                    }
                })
                .collect::<Vec<_>>(),
        );
        let seen = link.parent().unwrap_or(Path::new("")).join(&stored);
        let created = if seen.is_dir() {
            std::os::windows::fs::symlink_dir(&stored, link)
        } else {
            std::os::windows::fs::symlink_file(&stored, link)
        };
        created.map_err(|error| {
            if error.raw_os_error() == Some(ERROR_PRIVILEGE_NOT_HELD) {
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("Windows does not permit this account to create symbolic links: {error}"),
                )
            } else {
                error
            }
        })
    }

    /// Flushing needs the right to write.
    pub(super) fn open_to_sync(path: &str) -> io::Result<File> {
        open_with(path, FILE_WRITE_DATA)
    }

    /// Setting times needs the right to write attributes, which a read-only file still gives.
    pub(super) fn open_to_set_times(path: &str) -> io::Result<File> {
        open_with(path, FILE_WRITE_ATTRIBUTES)
    }

    /// Remove one name by the shared path operation.
    pub(super) fn remove_entry(path: &str) -> io::Result<()> {
        remove_entry_path(Path::new(path))
    }

    /// A folder link is removed as a folder, with mounted volumes refused. A read-only file name is deleted through
    /// its own handle without ever clearing the shared file's attribute; all other files keep ordinary removal.
    pub(super) fn remove_entry_path(path: &Path) -> io::Result<()> {
        use std::os::windows::fs::FileTypeExt;
        let metadata = std::fs::symlink_metadata(path)?;
        if metadata.file_type().is_symlink_dir() {
            if crate::links::host::holds_volume(path)? {
                return Err(io::Error::new(
                    io::ErrorKind::ResourceBusy,
                    format!("resource busy: a volume is mounted at {}", path.display()),
                ));
            }
            std::fs::remove_dir(path)
        } else if metadata.is_file() && metadata.permissions().readonly() {
            remove_sealed_name(path)
        } else {
            std::fs::remove_file(path)
        }
    }

    /// Delete one read-only name with POSIX semantics and the read-only-attribute override. FORCE_IMAGE_SECTION_CHECK
    /// keeps a running executable in place. Unsupported volumes are refused; changing shared permissions is never a
    /// fallback. The handle opens the name itself and shares deletion with other readers.
    fn remove_sealed_name(path: &Path) -> io::Result<()> {
        use std::os::windows::io::AsRawHandle;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            /// Set a handle's documented file information record; zero reports the thread's last OS error.
            fn SetFileInformationByHandle(file: *mut std::ffi::c_void, class: i32, data: *const u32, bytes: u32)
            -> i32;
        }
        // DELETE access, OPEN_REPARSE_POINT: deleting a name never opens its referent.
        let file = OpenOptions::new()
            .access_mode(0x0001_0000)
            .custom_flags(0x0020_0000)
            .open(path)?;
        // FileDispositionInfoEx; DELETE | POSIX_SEMANTICS | FORCE_IMAGE_SECTION_CHECK | IGNORE_READONLY_ATTRIBUTE.
        let flags: u32 = 0x1 | 0x2 | 0x4 | 0x10;
        // SAFETY: the initialized flags have the layout and size of FILE_DISPOSITION_INFO_EX, and the handle is held.
        if unsafe { SetFileInformationByHandle(file.as_raw_handle(), 21, &raw const flags, 4) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Open an existing file or folder with one right.
    fn open_with(path: &str, right: u32) -> io::Result<File> {
        OpenOptions::new()
            .access_mode(right)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
    }

    /// The kind of the last `(os error N)` in the text.
    pub(super) fn numbered_kind(message: &str) -> Option<&'static str> {
        let (_, tail) = message.rsplit_once("(os error ")?;
        let code = tail.split_once(')')?.0.parse::<i32>().ok()?;
        if code == ERROR_PRIVILEGE_NOT_HELD {
            return Some("permission_denied");
        }
        if NOT_OFFERED.contains(&code) {
            return Some("unsupported");
        }
        if HELD.contains(&code) {
            return Some("busy");
        }
        Some(match io::Error::from_raw_os_error(code).kind() {
            io::ErrorKind::NotFound => "not_found",
            io::ErrorKind::PermissionDenied => "permission_denied",
            io::ErrorKind::AlreadyExists => "already_exists",
            io::ErrorKind::CrossesDevices => "cross_device",
            io::ErrorKind::Unsupported => "unsupported",
            _ => "other",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{create_symlink, error_kind, open_to_set_times, remove_entry, sync_entry, volume_space};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, SystemTime};

    /// What a fallible test returns.
    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// An empty folder of one test, removed with its value.
    struct Folder(PathBuf);

    impl Folder {
        /// Create the folder.
        fn new(name: &str) -> std::io::Result<Self> {
            let path = std::env::temp_dir().join(format!("incan-filesystem-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path)?;
            Ok(Self(path))
        }

        /// The text of a path in the folder.
        fn text(&self, name: &str) -> Result<String, &'static str> {
            self.0.join(name).to_str().map(str::to_owned).ok_or("not Unicode")
        }
    }

    impl Drop for Folder {
        /// Remove the folder.
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// The kind name of a failure as the Incan modules see it: from its text.
    fn kind<T>(result: std::io::Result<T>) -> Option<String> {
        result.err().map(|error| error_kind(&error.to_string()))
    }

    /// Run `call` on its own thread and return its result if it ends within five seconds, so a call that waits for a
    /// peer fails the test instead of holding it.
    #[cfg(target_os = "linux")]
    fn at_once<T: Send + 'static>(call: impl FnOnce() -> T + Send + 'static) -> Result<T, &'static str> {
        let (sent, received) = std::sync::mpsc::channel();
        std::thread::spawn(move || sent.send(call()));
        received
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| "the call waited for a peer")
    }

    /// A new FIFO named `name` in `folder`, which nobody writes to.
    #[cfg(target_os = "linux")]
    fn fifo(folder: &Folder, name: &str) -> TestResult {
        let made = std::process::Command::new("mkfifo").arg(folder.0.join(name)).status()?;
        if !made.success() {
            return Err(format!("mkfifo {name}: {made}").into());
        }
        Ok(())
    }

    /// A folder and a file in it are on one volume, whose parts add up; a missing path is not found.
    #[test]
    fn a_volume_reports_its_space() -> TestResult {
        let folder = Folder::new("space")?;
        fs::write(folder.0.join("file"), "x")?;
        for name in ["", "file"] {
            let space = volume_space(&folder.text(name)?)?;
            assert!(space.total > 0 && space.free > 0);
            assert!(space.used <= space.total && space.free <= space.total);
        }
        assert_eq!(
            volume_space(&folder.text("")?)?.total,
            volume_space(&folder.text("file")?)?.total
        );
        assert_eq!(
            kind(volume_space(&folder.text("missing")?)).as_deref(),
            Some("not_found")
        );
        Ok(())
    }

    /// Every failure a file operation meets keeps its kind through its text.
    #[test]
    fn a_failure_keeps_its_kind_through_its_text() -> TestResult {
        let folder = Folder::new("kinds")?;
        let missing = folder.0.join("missing");
        assert_eq!(kind(fs::read(&missing)).as_deref(), Some("not_found"));
        assert_eq!(kind(fs::write(missing.join("file"), "x")).as_deref(), Some("not_found"));
        assert_eq!(kind(fs::create_dir(&folder.0)).as_deref(), Some("already_exists"));
        fs::write(folder.0.join("file"), "x")?;
        assert_eq!(
            kind(fs::File::create_new(folder.0.join("file"))).as_deref(),
            Some("already_exists")
        );
        assert_eq!(kind(fs::remove_dir(&folder.0)).as_deref(), Some("other"));
        Ok(())
    }

    /// Texts without an error number are read by their words on every host.
    #[test]
    fn a_text_without_a_number_is_read_by_its_words() {
        for (text, expected) in [
            ("No such file or directory", "not_found"),
            ("Permission denied", "permission_denied"),
            ("Invalid cross-device link", "cross_device"),
            ("rename failed: EXDEV", "cross_device"),
            ("Cross-device link", "cross_device"),
            ("File exists", "already_exists"),
            ("Resource busy", "busy"),
            ("Device or resource busy", "busy"),
            ("Text file busy", "busy"),
            ("unsupported operation", "unsupported"),
            ("something else (os error x)", "other"),
        ] {
            assert_eq!(error_kind(text), expected, "{text}");
        }
    }

    /// macOS words a move to another volume so; `move` then copies and removes the source. The number is not read
    /// there, and on Windows the same number is another failure.
    #[cfg(unix)]
    #[test]
    fn a_unix_failure_is_read_by_its_words_beside_a_number() {
        assert_eq!(error_kind("Cross-device link (os error 18)"), "cross_device");
    }

    /// A file in use as a mount or by the system, and a program file that is running, read as busy from the host's own
    /// text for those numbers.
    #[cfg(unix)]
    #[test]
    fn a_busy_unix_file_is_read_as_busy() {
        for number in [rustix::io::Errno::BUSY, rustix::io::Errno::TXTBSY] {
            let text = std::io::Error::from_raw_os_error(number.raw_os_error()).to_string();
            assert_eq!(error_kind(&text), "busy", "{text}");
        }
    }

    /// Windows reports in the system's language, so the number decides whatever the words are.
    #[cfg(windows)]
    #[test]
    fn a_windows_failure_is_read_by_its_number() {
        for (number, expected) in [
            (2, "not_found"),
            (3, "not_found"),
            (5, "permission_denied"),
            (1314, "permission_denied"),
            (80, "already_exists"),
            (183, "already_exists"),
            (17, "cross_device"),
            (50, "unsupported"),
            (32, "busy"),
            (33, "busy"),
            (1224, "busy"),
        ] {
            let text = format!("Das System kann nicht (os error {number})");
            assert_eq!(error_kind(&text), expected, "{number}");
        }
    }

    /// A file that is mapped into memory cannot be cut or written anew, reads as busy then, and can be once it is not
    /// mapped any more.
    #[cfg(windows)]
    #[test]
    fn a_mapped_windows_file_is_read_as_busy() -> TestResult {
        let folder = Folder::new("mapped")?;
        let path = folder.text("file")?;
        fs::write(&path, "held")?;
        let mapped = crate::mapping::MappedFile::open(&path)?;
        let refused = fs::write(&path, "new").err().ok_or("a mapped file was written anew")?;
        assert_eq!(refused.raw_os_error(), Some(1224));
        assert_eq!(error_kind(&refused.to_string()), "busy");
        assert_eq!(fs::read(&path)?, b"held");
        drop(mapped);
        fs::write(&path, "new")?;
        assert_eq!(fs::read(&path)?, b"new");
        Ok(())
    }

    /// A link names a file, a folder and a missing target, and is removed without what it names; where the account may
    /// not create links, the refusal is clear, reads as a missing permission, and leaves nothing behind.
    #[test]
    fn a_link_is_created_or_clearly_refused() -> TestResult {
        let folder = Folder::new("link")?;
        fs::create_dir(folder.0.join("sub"))?;
        fs::write(folder.0.join("sub").join("file"), "x")?;
        for (index, target) in ["sub/file", "sub", "missing"].into_iter().enumerate() {
            let link = folder.text(&format!("link{index}"))?;
            match create_symlink(target, &link) {
                Ok(()) => {
                    assert!(fs::symlink_metadata(&link)?.is_symlink());
                    assert_eq!(fs::metadata(&link).is_ok(), target != "missing", "{target}");
                    // The link goes, whatever it names, and what it names stays.
                    remove_entry(&link)?;
                    assert!(fs::symlink_metadata(&link).is_err(), "{target}");
                }
                Err(error) if cfg!(windows) => {
                    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
                    assert!(error.to_string().contains("symbolic links"), "{error}");
                    assert_eq!(error_kind(&error.to_string()), "permission_denied");
                    assert!(fs::symlink_metadata(&link).is_err(), "a refused link left an entry");
                }
                Err(error) => return Err(error.into()),
            }
        }
        assert!(folder.0.join("sub").join("file").is_file());
        Ok(())
    }

    /// A junction is removed without its folder, also when that is gone, and the place of a mounted volume stays.
    #[cfg(windows)]
    #[test]
    fn a_junction_is_removed_and_a_mounted_volume_is_not() -> TestResult {
        let folder = Folder::new("junction")?;
        let (sub, link) = (folder.0.join("sub"), folder.0.join("link"));
        fs::create_dir(&sub)?;
        fs::write(sub.join("file"), "x")?;
        crate::links::create_junction(&sub, &link)?;
        remove_entry(&folder.text("link")?)?;
        assert!(fs::symlink_metadata(&link).is_err());
        assert_eq!(fs::read(sub.join("file"))?, b"x");
        crate::links::create_junction(&sub, &link)?;
        fs::remove_dir_all(&sub)?;
        remove_entry(&folder.text("link")?)?;
        assert!(fs::symlink_metadata(&link).is_err());

        crate::links::host::mount_no_volume(&link)?;
        assert_eq!(kind(remove_entry(&folder.text("link")?)).as_deref(), Some("busy"));
        assert!(fs::symlink_metadata(&link).is_ok());
        Ok(())
    }

    /// A file and a folder are flushed by name; a missing one is not found.
    #[test]
    fn a_file_and_a_folder_are_flushed_by_name() -> TestResult {
        let folder = Folder::new("sync")?;
        fs::write(folder.0.join("file"), "x")?;
        sync_entry(&folder.text("file")?)?;
        sync_entry(&folder.text("")?)?;
        assert_eq!(kind(sync_entry(&folder.text("missing")?)).as_deref(), Some("not_found"));
        assert_eq!(fs::read(folder.0.join("file"))?, b"x");
        // A FIFO nobody writes to answers at once, whatever the answer, instead of waiting for a writer.
        // A contained test cannot start `mkfifo`, and the crate features here give no other way to make a FIFO
        // on macOS, so this part runs on Linux.
        #[cfg(target_os = "linux")]
        {
            fifo(&folder, "fifo")?;
            let name = folder.text("fifo")?;
            let _answer = at_once(move || sync_entry(&name).map_err(|error| error.to_string()))?;
        }
        Ok(())
    }

    /// The times of a file, a read-only file and a folder can be set by name, and the contents stay.
    #[test]
    fn times_are_set_by_name() -> TestResult {
        let folder = Folder::new("times")?;
        fs::write(folder.0.join("file"), "x")?;
        fs::create_dir(folder.0.join("sub"))?;
        let past = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        let times = fs::FileTimes::new().set_modified(past).set_accessed(past);
        let set = |path: &Path, name: &str| -> TestResult {
            open_to_set_times(&folder.text(name)?)?.set_times(times)?;
            assert_eq!(fs::metadata(path)?.modified()?, past);
            Ok(())
        };
        set(&folder.0.join("file"), "file")?;
        set(&folder.0.join("sub"), "sub")?;
        let sealed = folder.0.join("sealed");
        fs::write(&sealed, "x")?;
        let writable = fs::metadata(&sealed)?.permissions();
        let mut readonly = writable.clone();
        readonly.set_readonly(true);
        fs::set_permissions(&sealed, readonly)?;
        let result = set(&sealed, "sealed");
        fs::set_permissions(&sealed, writable)?;
        result?;
        assert_eq!(fs::read(&sealed)?, b"x");
        // A FIFO nobody writes to takes its times without waiting for a writer.
        // A contained test cannot start `mkfifo`, and the crate features here give no other way to make a FIFO
        // on macOS, so this part runs on Linux.
        #[cfg(target_os = "linux")]
        {
            fifo(&folder, "fifo")?;
            let name = folder.text("fifo")?;
            at_once(move || open_to_set_times(&name).and_then(|file| file.set_times(times)))??;
            assert_eq!(fs::metadata(folder.0.join("fifo"))?.modified()?, past);
        }
        Ok(())
    }

    /// A read-only file is refused where Windows flushes only through a handle that may write, and is flushed on Unix.
    #[test]
    fn a_read_only_file_is_flushed_before_its_mark() -> Result<(), Box<dyn std::error::Error>> {
        let directory = incan_stdlib_tempfile::tempdir()?;
        let path = directory.path().join("file");
        std::fs::write(&path, "x")?;
        super::set_file_mode(&path, 0o444)?;
        let name = path.to_str().ok_or("not Unicode")?;
        let flushed = super::sync_entry(name).map_err(|error| error.kind());
        if cfg!(windows) {
            assert_eq!(flushed, Err(std::io::ErrorKind::PermissionDenied));
        } else {
            assert_eq!(flushed, Ok(()));
        }
        super::remove_entry(name)?;
        assert!(!path.exists());
        Ok(())
    }
}
