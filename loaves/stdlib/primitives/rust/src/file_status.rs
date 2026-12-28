//! One status observation of a file: which file it is and whether it changed, on every host.
//!
//! Stable Rust gives no file identity from a `Metadata` value on Windows, so a status is read from an open file or a
//! path, never from a metadata value. On Unix the fields are the `stat` fields that stamps have always recorded; on
//! Windows they come from the handle's own information.

use std::fs::File;
use std::io;
use std::path::Path;

/// One observation of a file's identity, size, mode, link count and change times.
///
/// `volume`, `file_id`, `file_id_high` and `created` together name the file. Modification and change times are seconds
/// since the Unix epoch with their nanoseconds. At most one of `regular`, `directory` and `link` is true; a socket or a
/// device has none of them.
///
/// A limit on Windows: a write through a mapped view (`CreateFileMapping`, `MapViewOfFile`) need not update the
/// last-write time, as Microsoft documents, and was measured to keep the size, both times and the file id. There an
/// equal status does not prove equal content for a file another program may rewrite in place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileStatus {
    /// The device number on Unix; the volume serial number on Windows.
    pub volume: i64,
    /// The inode number on Unix; on Windows the low eight bytes of the 128-bit file id.
    pub file_id: i64,
    /// Always 0 on Unix; on Windows the high eight bytes of the 128-bit file id, which only ReFS fills.
    pub file_id_high: i64,
    /// The creation time: Unix nanoseconds since 1970, Windows ticks of 100 nanoseconds since 1601, or 0 where the
    /// filesystem records none. A Unix time outside the signed nanosecond range refuses the observation. Writes,
    /// renames, hard links and attribute changes preserve it.
    pub created: i64,
    /// The length in bytes.
    pub size: i64,
    /// The mode bits on Unix; the file attributes on Windows.
    pub mode: i64,
    /// The number of names the file has.
    pub links: i64,
    /// The last write of the contents, whole seconds.
    pub modified_seconds: i64,
    /// The nanoseconds within `modified_seconds`.
    pub modified_nanos: i64,
    /// The last status change (`ctime` on Unix, `ChangeTime` on Windows), whole seconds. Where a Windows file system
    /// records no change time (it reports zero), this is the modified time.
    pub changed_seconds: i64,
    /// The nanoseconds within `changed_seconds`.
    pub changed_nanos: i64,
    /// The object is a regular file (after following a link, when the observation followed it).
    pub regular: bool,
    /// The object is a directory. A link to a directory, a Windows junction included, is not one.
    pub directory: bool,
    /// The object is a link (Unix: a symbolic link; Windows: a name surrogate such as a symbolic link or a junction).
    /// Only an observation that did not follow can see one.
    pub link: bool,
    /// The object has no write permission (Unix: no write bit; Windows: the read-only attribute). On Windows the
    /// attribute does not stop anyone from creating, renaming or deleting entries in a directory, so for a directory
    /// it is not a promise that nothing changes there.
    pub readonly: bool,
}

impl FileStatus {
    /// Observe the file an open handle refers to, even if its name has since been replaced.
    ///
    /// On Windows only a handle of a disk file or directory has a file identity: a pipe, a console or a device such
    /// as `NUL` is refused with [`io::ErrorKind::Unsupported`], whose text names what the handle is.
    pub fn of_file(file: &File) -> io::Result<Self> {
        host::of_file(file)
    }

    /// Observe the object a path names. With `follow`, a symbolic link is observed through to its target; without
    /// it, the link itself is observed.
    pub fn of_path(path: &Path, follow: bool) -> io::Result<Self> {
        host::of_path(path, follow)
    }

    /// Reuse a caller's path metadata when the host can project identity from it. Windows Metadata carries no stable
    /// file identity, so Windows observes the named path with `follow` instead; Unix performs no additional query.
    /// `info` must describe `path` with the same link-following policy as `follow`.
    pub fn of_path_metadata(path: &Path, follow: bool, info: &std::fs::Metadata) -> io::Result<Self> {
        #[cfg(unix)]
        {
            let _ = (path, follow);
            host::project(info)
        }
        #[cfg(windows)]
        {
            let _ = info;
            Self::of_path(path, follow)
        }
    }

    /// Project the same metadata a caller already read, without another status query. Unsupported birth time is zero;
    /// an unrepresentable birth time or another metadata error refuses the observation.
    #[cfg(unix)]
    pub fn of_metadata(info: &std::fs::Metadata) -> io::Result<Self> {
        host::project(info)
    }

    /// Whether two observations name the same file: volume, both file id halves and creation time must agree. Where the
    /// filesystem records no creation time, zero preserves the id-only comparison.
    ///
    /// Windows can preserve a deleted file's creation time when the same name is recreated without a pause, so repeated
    /// id reuse under that name can still match an earlier observation.
    pub fn same_file(&self, other: &Self) -> bool {
        self.volume == other.volume
            && self.file_id == other.file_id
            && self.file_id_high == other.file_id_high
            && self.created == other.created
    }
}

#[cfg(unix)]
mod host {
    //! Project the `stat` fields, exactly as stamps recorded them through `MetadataExt`.

    use super::FileStatus;
    use std::fs::{self, File, Metadata};
    use std::io;
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;

    /// The write bits of a Unix mode.
    const WRITE_BITS: u32 = 0o222;

    /// The status of the open `file`.
    pub(super) fn of_file(file: &File) -> io::Result<FileStatus> {
        project(&file.metadata()?)
    }

    /// The status of `path`, of the final link's target when `follow` is set, else of the link itself.
    pub(super) fn of_path(path: &Path, follow: bool) -> io::Result<FileStatus> {
        let info = if follow {
            fs::metadata(path)?
        } else {
            fs::symlink_metadata(path)?
        };
        project(&info)
    }

    /// Project the observed stat fields, refusing a recorded birth time that cannot be represented exactly.
    pub(super) fn project(info: &Metadata) -> io::Result<FileStatus> {
        Ok(FileStatus {
            volume: info.dev().cast_signed(),
            file_id: info.ino().cast_signed(),
            file_id_high: 0,
            created: creation_time(info)?,
            size: info.size().cast_signed(),
            mode: i64::from(info.mode()),
            links: info.nlink().cast_signed(),
            modified_seconds: info.mtime(),
            modified_nanos: info.mtime_nsec(),
            changed_seconds: info.ctime(),
            changed_nanos: info.ctime_nsec(),
            regular: info.is_file(),
            directory: info.is_dir(),
            link: info.file_type().is_symlink(),
            readonly: info.mode() & WRITE_BITS == 0,
        })
    }

    /// Read birth time from this metadata observation without another status query. Only an unsupported creation time
    /// becomes zero; other errors and unrepresentable times refuse the observation.
    fn creation_time(info: &Metadata) -> io::Result<i64> {
        match info.created() {
            Ok(created) => creation_nanos(created),
            Err(error) if error.kind() == io::ErrorKind::Unsupported => Ok(0),
            Err(error) => Err(error),
        }
    }

    /// Encode a recorded Unix birth time exactly; an out-of-range time must not masquerade as an absent birth time and
    /// permit an id-only match.
    pub(super) fn creation_nanos(created: std::time::SystemTime) -> io::Result<i64> {
        let invalid = || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "file creation time is outside the signed nanosecond range",
            )
        };
        let nanos = match created.duration_since(std::time::UNIX_EPOCH) {
            Ok(since) => i128::try_from(since.as_nanos()).map_err(|_| invalid())?,
            Err(before) => -i128::try_from(before.duration().as_nanos()).map_err(|_| invalid())?,
        };
        i64::try_from(nanos).map_err(|_| invalid())
    }
}

#[cfg(windows)]
mod host {
    //! Read the handle's documented information: its type, its by-handle information (size, links, attributes), its
    //! basic information (times), its reparse tag and its 128-bit file id. A path is opened without access rights and
    //! with backup semantics, as `std::fs::metadata` does.

    use super::{FILE_ATTRIBUTE_REPARSE_POINT, FileStatus, file_index, unsupported_handle, windows_kind, windows_time};
    use std::ffi::c_void;
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;

    const FILE_ATTRIBUTE_READONLY: u32 = 0x1;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    /// `FILE_TYPE_DISK` from `GetFileType`.
    const FILE_TYPE_DISK: u32 = 1;
    /// `FILE_INFO_BY_HANDLE_CLASS` members: `FileBasicInfo`, `FileAttributeTagInfo` and `FileIdInfo`.
    const FILE_BASIC_INFO_CLASS: i32 = 0;
    const FILE_ATTRIBUTE_TAG_INFO_CLASS: i32 = 9;
    const FILE_ID_INFO_CLASS: i32 = 18;
    /// `ERROR_CANT_ACCESS_FILE`: a followed open refused by the object's own reparse tag, as for a Unix-domain socket.
    const ERROR_CANT_ACCESS_FILE: i32 = 1920;
    /// The errors with which a file system says it does not implement `FileIdInfo`: `ERROR_INVALID_FUNCTION` (1, the
    /// file system has no handler for the class), `ERROR_NOT_SUPPORTED` (50, a redirector refuses it) and
    /// `ERROR_INVALID_PARAMETER` (87, a driver that does not know the class number). Only these fall back to the
    /// 64-bit index; any other error is a real failure of the handle and is returned.
    const NO_FILE_ID_INFO: [i32; 3] = [1, 50, 87];

    /// `FILETIME`: 100-nanosecond ticks since 1601, in two halves.
    #[repr(C)]
    #[derive(Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    /// `BY_HANDLE_FILE_INFORMATION`.
    #[repr(C)]
    #[derive(Default)]
    struct HandleInformation {
        attributes: u32,
        creation: FileTime,
        last_access: FileTime,
        last_write: FileTime,
        volume_serial_number: u32,
        size_high: u32,
        size_low: u32,
        links: u32,
        index_high: u32,
        index_low: u32,
    }

    /// `FILE_BASIC_INFO`: times as signed 100-nanosecond ticks since 1601.
    #[repr(C)]
    #[derive(Default)]
    struct BasicInformation {
        creation: i64,
        last_access: i64,
        last_write: i64,
        change: i64,
        attributes: u32,
    }

    /// `FILE_ATTRIBUTE_TAG_INFO`.
    #[repr(C)]
    #[derive(Default)]
    struct AttributeTagInformation {
        attributes: u32,
        reparse_tag: u32,
    }

    /// `FILE_ID_INFO`: a 64-bit volume serial number and a 16-byte file id, little-endian.
    #[repr(C)]
    #[derive(Default)]
    struct FileIdInformation {
        volume_serial_number: u64,
        file_id: [u8; 16],
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        /// The kind of object the handle `file` is open on, such as a disk file.
        fn GetFileType(file: *mut c_void) -> u32;
        /// Fill `information` with the handle's by-handle file information; returns zero on failure.
        fn GetFileInformationByHandle(file: *mut c_void, information: *mut HandleInformation) -> i32;
        /// Fill `information`, of `size` bytes, with the handle's information of `class`; returns zero on failure.
        fn GetFileInformationByHandleEx(file: *mut c_void, class: i32, information: *mut c_void, size: u32) -> i32;
    }

    /// Fill one information class of an open handle.
    fn information<T: Default>(handle: *mut c_void, class: i32) -> io::Result<T> {
        let mut value = T::default();
        let size = u32::try_from(size_of::<T>()).map_err(io::Error::other)?;
        // SAFETY: the handle is open for the caller's borrow of its file, and the call writes at most `size` bytes,
        // the size of the structure the class names.
        if unsafe { GetFileInformationByHandleEx(handle, class, (&raw mut value).cast(), size) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(value)
    }

    /// The volume and the two halves of the file id: `FileIdInfo` where the file system has it, else the by-handle
    /// serial and index with a zero high half.
    fn identity(handle: *mut c_void, by_handle: &HandleInformation) -> io::Result<(i64, i64, i64)> {
        match information::<FileIdInformation>(handle, FILE_ID_INFO_CLASS) {
            Ok(id) => {
                let (low, high) = id.file_id.split_at(8);
                Ok((
                    id.volume_serial_number.cast_signed(),
                    i64::from_le_bytes(low.try_into().map_err(io::Error::other)?),
                    i64::from_le_bytes(high.try_into().map_err(io::Error::other)?),
                ))
            }
            Err(error) if error.raw_os_error().is_some_and(|code| NO_FILE_ID_INFO.contains(&code)) => Ok((
                i64::from(by_handle.volume_serial_number),
                file_index(by_handle.index_high, by_handle.index_low),
                0,
            )),
            Err(error) => Err(error),
        }
    }

    /// The status of the open `file`; refuses a handle that is not on a disk file.
    pub(super) fn of_file(file: &File) -> io::Result<FileStatus> {
        let handle = file.as_raw_handle();
        // SAFETY: the handle is open for the borrow of `file`.
        let kind = unsafe { GetFileType(handle) };
        if kind != FILE_TYPE_DISK {
            return Err(io::Error::new(io::ErrorKind::Unsupported, unsupported_handle(kind)));
        }
        let mut by_handle = HandleInformation::default();
        // SAFETY: as above; the call writes one structure of the declared type.
        if unsafe { GetFileInformationByHandle(handle, &raw mut by_handle) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let basic: BasicInformation = information(handle, FILE_BASIC_INFO_CLASS)?;
        let attributes = by_handle.attributes;
        let mut tag = 0;
        if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            tag = information::<AttributeTagInformation>(handle, FILE_ATTRIBUTE_TAG_INFO_CLASS)?.reparse_tag;
        }
        let (volume, file_id, file_id_high) = identity(handle, &by_handle)?;
        let change = if basic.change == 0 {
            basic.last_write
        } else {
            basic.change
        };
        let (modified_seconds, modified_nanos) = windows_time(basic.last_write);
        let (changed_seconds, changed_nanos) = windows_time(change);
        let object = windows_kind(attributes, tag);
        Ok(FileStatus {
            volume,
            file_id,
            file_id_high,
            created: basic.creation,
            size: file_index(by_handle.size_high, by_handle.size_low),
            mode: i64::from(attributes),
            links: i64::from(by_handle.links),
            modified_seconds,
            modified_nanos,
            changed_seconds,
            changed_nanos,
            regular: object.regular,
            directory: object.directory,
            link: object.link,
            readonly: attributes & FILE_ATTRIBUTE_READONLY != 0,
        })
    }

    /// The status of `path`, of the final link's target when `follow` is set, else of the link itself.
    pub(super) fn of_path(path: &Path, follow: bool) -> io::Result<FileStatus> {
        match observe(path, follow) {
            // A followed open that the object itself refuses is observed without following when the object is not a
            // link, as `std::fs::metadata` does for a socket file; a link that cannot be followed stays the error.
            Err(first) if follow && first.raw_os_error() == Some(ERROR_CANT_ACCESS_FILE) => {
                match observe(path, false) {
                    Ok(status) if !status.link => Ok(status),
                    _ => Err(first),
                }
            }
            observed => observed,
        }
    }

    /// Open the path without access rights, through a final link or of the link itself, and observe the handle.
    fn observe(path: &Path, follow: bool) -> io::Result<FileStatus> {
        let mut flags = FILE_FLAG_BACKUP_SEMANTICS;
        if !follow {
            flags |= FILE_FLAG_OPEN_REPARSE_POINT;
        }
        let file = OpenOptions::new().access_mode(0).custom_flags(flags).open(path)?;
        of_file(&file)
    }
}

/// `FILE_ATTRIBUTE_DIRECTORY`.
#[cfg_attr(not(windows), allow(dead_code))]
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;

/// `FILE_ATTRIBUTE_REPARSE_POINT`.
#[cfg_attr(not(windows), allow(dead_code))]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

/// The reparse-tag bit of a name surrogate: a tag that names another object, as a symbolic link or a junction does.
#[cfg_attr(not(windows), allow(dead_code))]
const NAME_SURROGATE: u32 = 0x2000_0000;

/// `IO_REPARSE_TAG_AF_UNIX`: a Unix-domain socket file.
#[cfg_attr(not(windows), allow(dead_code))]
const SOCKET_TAG: u32 = 0x8000_0023;

/// What a Windows object is, by its attributes and its reparse tag.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, PartialEq, Eq)]
struct WindowsKind {
    regular: bool,
    directory: bool,
    link: bool,
}

/// Classify a Windows object. The tag counts only with the reparse attribute. A name surrogate is a link and neither
/// a file nor a directory; a socket file is none of the three; any other tag (a cloud placeholder, a deduplicated
/// file) leaves the object what its attributes say.
#[cfg_attr(not(windows), allow(dead_code))]
fn windows_kind(attributes: u32, tag: u32) -> WindowsKind {
    let tagged = attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0;
    let link = tagged && tag & NAME_SURROGATE != 0;
    let socket = tagged && tag == SOCKET_TAG;
    let directory = attributes & FILE_ATTRIBUTE_DIRECTORY != 0;
    WindowsKind {
        regular: !directory && !link && !socket,
        directory: directory && !link,
        link,
    }
}

/// The refusal text for a handle whose `GetFileType` is not a disk file.
#[cfg_attr(not(windows), allow(dead_code))]
fn unsupported_handle(kind: u32) -> String {
    let what = match kind {
        2 => "a character device or console",
        3 => "a pipe or socket",
        0x8000 => "a remote handle",
        _ => "of an unknown type",
    };
    format!("the handle is {what} (file type {kind}), which has no file identity on Windows")
}

/// Join the two 32-bit halves Windows reports for a file index or size into one value.
#[cfg_attr(not(windows), allow(dead_code))]
fn file_index(high: u32, low: u32) -> i64 {
    ((u64::from(high) << 32) | u64::from(low)).cast_signed()
}

/// Seconds between 1601-01-01, the Windows epoch, and 1970-01-01, the Unix epoch.
#[cfg_attr(not(windows), allow(dead_code))]
const WINDOWS_EPOCH_OFFSET: i64 = 11_644_473_600;

/// Windows ticks are 100 nanoseconds.
#[cfg_attr(not(windows), allow(dead_code))]
const TICKS_PER_SECOND: i64 = 10_000_000;

/// Convert Windows ticks since 1601 into Unix seconds and nanoseconds, with the nanoseconds always in `0..10^9`.
#[cfg_attr(not(windows), allow(dead_code))]
fn windows_time(ticks: i64) -> (i64, i64) {
    (
        ticks.div_euclid(TICKS_PER_SECOND) - WINDOWS_EPOCH_OFFSET,
        ticks.rem_euclid(TICKS_PER_SECOND) * 100,
    )
}

#[cfg(test)]
mod tests {
    use super::{FileStatus, WindowsKind, file_index, unsupported_handle, windows_kind, windows_time};
    use incan_stdlib_tempfile::tempdir;
    use std::fs::{self, File};

    /// Windows ticks convert to Unix seconds and nanoseconds, before and after the Unix epoch.
    #[test]
    fn windows_ticks_become_unix_times() {
        assert_eq!(windows_time(116_444_736_000_000_000), (0, 0));
        assert_eq!(windows_time(116_444_736_000_000_001), (0, 100));
        assert_eq!(windows_time(133_801_632_001_234_567), (1_735_689_600, 123_456_700));
        assert_eq!(windows_time(116_444_735_999_999_999), (-1, 999_999_900));
        assert_eq!(windows_time(0), (-11_644_473_600, 0));
    }

    /// The two halves of a Windows file index or size join high to low.
    #[test]
    fn windows_halves_join() {
        assert_eq!(file_index(0, 7), 7);
        assert_eq!(file_index(1, 0), 1 << 32);
        assert_eq!(file_index(0x0001_0002, 0x0003_0004), 0x0001_0002_0003_0004);
        assert_eq!(file_index(u32::MAX, u32::MAX), -1);
    }

    /// Attributes and reparse tags classify an object as a regular file, a directory, a link or none of them.
    #[test]
    fn windows_objects_classify_by_attributes_and_tag() {
        const DIRECTORY: u32 = 0x10;
        const ARCHIVE: u32 = 0x20;
        const REPARSE: u32 = 0x400;
        let kind = |regular, directory, link| WindowsKind {
            regular,
            directory,
            link,
        };
        let cases = [
            ("no tag, file", ARCHIVE, 0, kind(true, false, false)),
            ("no tag, directory", DIRECTORY, 0, kind(false, true, false)),
            (
                "a tag without the reparse attribute",
                ARCHIVE,
                0xA000_0003,
                kind(true, false, false),
            ),
            ("junction", DIRECTORY | REPARSE, 0xA000_0003, kind(false, false, true)),
            (
                "symbolic link to a file",
                ARCHIVE | REPARSE,
                0xA000_000C,
                kind(false, false, true),
            ),
            (
                "symbolic link to a directory",
                DIRECTORY | REPARSE,
                0xA000_000C,
                kind(false, false, true),
            ),
            ("socket", ARCHIVE | REPARSE, 0x8000_0023, kind(false, false, false)),
            (
                "cloud placeholder, file",
                ARCHIVE | REPARSE,
                0x9000_001A,
                kind(true, false, false),
            ),
            (
                "cloud placeholder, directory",
                DIRECTORY | REPARSE,
                0x9000_001A,
                kind(false, true, false),
            ),
            (
                "deduplicated file",
                ARCHIVE | REPARSE,
                0x8000_0013,
                kind(true, false, false),
            ),
        ];
        for (name, attributes, tag, expected) in cases {
            assert_eq!(windows_kind(attributes, tag), expected, "{name}");
        }
    }

    /// The refusal of a handle that is not a disk file names what the handle is.
    #[test]
    fn unsupported_handles_name_their_kind() {
        assert!(unsupported_handle(3).contains("is a pipe or socket (file type 3)"));
        assert!(unsupported_handle(2).contains("character device"));
        assert!(unsupported_handle(0).ends_with("has no file identity on Windows"));
    }

    /// An open handle and its name observe the same file; a replacement under that name is another file.
    #[test]
    fn handle_and_name_agree_until_replaced() -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempdir()?;
        let path = directory.path().join("entry");
        fs::write(&path, b"payload")?;
        let file = File::open(&path)?;
        let opened = FileStatus::of_file(&file)?;
        let named = FileStatus::of_path(&path, true)?;
        let metadata = fs::metadata(&path)?;
        assert_eq!(FileStatus::of_path_metadata(&path, true, &metadata)?, named);
        assert!(opened.same_file(&named));
        assert_eq!(opened, named);
        assert_eq!((opened.size, opened.links), (7, 1));
        assert!(opened.regular && !opened.directory && !opened.link && !opened.readonly);
        let replacement = directory.path().join("replacement");
        fs::write(&replacement, b"other")?;
        fs::rename(&replacement, &path)?;
        assert!(!opened.same_file(&FileStatus::of_path(&path, true)?));
        assert!(FileStatus::of_path(directory.path(), false)?.directory);
        Ok(())
    }

    /// A hard link raises the link count both names report.
    #[test]
    fn hard_links_count() -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempdir()?;
        let path = directory.path().join("entry");
        fs::write(&path, b"x")?;
        fs::hard_link(&path, directory.path().join("second"))?;
        assert_eq!(FileStatus::of_path(&path, true)?.links, 2);
        Ok(())
    }

    /// On Unix every field equals the `stat` field that stamps recorded before this module existed.
    #[cfg(unix)]
    #[test]
    fn unix_fields_are_the_stat_fields() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::fs::{MetadataExt, symlink};

        let directory = tempdir()?;
        let path = directory.path().join("entry");
        fs::write(&path, b"payload")?;
        let link = directory.path().join("link");
        symlink(&path, &link)?;
        let expected = |info: fs::Metadata| {
            format!(
                "{}:{}:{}:{}:{}:{}:{}:{}:{}",
                info.dev(),
                info.ino(),
                info.size(),
                info.mode(),
                info.nlink(),
                info.mtime(),
                info.mtime_nsec(),
                info.ctime(),
                info.ctime_nsec()
            )
        };
        let observed = |status: FileStatus| {
            format!(
                "{}:{}:{}:{}:{}:{}:{}:{}:{}",
                status.volume,
                status.file_id,
                status.size,
                status.mode,
                status.links,
                status.modified_seconds,
                status.modified_nanos,
                status.changed_seconds,
                status.changed_nanos
            )
        };
        assert_eq!(
            observed(FileStatus::of_path(&link, true)?),
            expected(fs::metadata(&link)?)
        );
        assert_eq!(
            observed(FileStatus::of_path(&link, false)?),
            expected(fs::symlink_metadata(&link)?)
        );
        assert_eq!(
            observed(FileStatus::of_file(&File::open(&path)?)?),
            expected(fs::metadata(&path)?)
        );
        let unfollowed = FileStatus::of_path(&link, false)?;
        assert!(unfollowed.link && !unfollowed.regular && !unfollowed.directory);
        assert_eq!(unfollowed.file_id_high, 0);
        assert!(!FileStatus::of_path(&link, true)?.link);
        Ok(())
    }

    /// On Windows every field equals what the system's older handle query and the standard library's metadata report:
    /// the 64-bit file index, the short volume number, size, links, attributes and write time.
    #[cfg(windows)]
    #[test]
    fn windows_fields_are_the_handle_fields() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::windows::{fs::MetadataExt, io::AsRawHandle};

        /// `BY_HANDLE_FILE_INFORMATION`: attributes, three times, volume number, size, links and index, each 64-bit
        /// value in two halves.
        #[repr(C)]
        #[derive(Default)]
        struct HandleInformation {
            attributes: u32,
            times: [u32; 6],
            volume: u32,
            size: [u32; 2],
            links: u32,
            index: [u32; 2],
        }
        // The record above is declared apart from the one under test, so that a wrong field there is seen here.
        #[allow(clashing_extern_declarations)]
        #[link(name = "kernel32")]
        unsafe extern "system" {
            /// Write what the system records about an open file.
            fn GetFileInformationByHandle(file: *mut std::ffi::c_void, information: *mut HandleInformation) -> i32;
        }
        /// Seconds from the start of 1601, where Windows counts from, to the start of 1970.
        const EPOCH_SECONDS: i64 = 11_644_473_600;

        let directory = tempdir()?;
        let path = directory.path().join("entry");
        fs::write(&path, b"payload")?;
        fs::hard_link(&path, directory.path().join("second"))?;
        let file = File::open(&path)?;
        let mut information = HandleInformation::default();
        // SAFETY: the handle is open and the structure has the documented layout.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &raw mut information) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let join = |halves: [u32; 2]| (u64::from(halves[0]) << 32) | u64::from(halves[1]);
        let metadata = file.metadata()?;
        for status in [
            FileStatus::of_file(&file)?,
            FileStatus::of_path(&path, true)?,
            FileStatus::of_path(&path, false)?,
        ] {
            assert_eq!(status.file_id.cast_unsigned(), join(information.index));
            assert_eq!(
                status.volume.cast_unsigned() & 0xFFFF_FFFF,
                u64::from(information.volume)
            );
            assert_eq!(status.size.cast_unsigned(), join(information.size));
            assert_eq!(status.mode, i64::from(information.attributes));
            assert_eq!(status.size.cast_unsigned(), metadata.file_size());
            assert_eq!(i64::from(information.links), i64::from(status.links));
            let ticks = i64::try_from(metadata.last_write_time())?;
            assert_eq!(status.modified_seconds, ticks / 10_000_000 - EPOCH_SECONDS);
            assert_eq!(status.modified_nanos, ticks % 10_000_000 * 100);
            assert!(status.regular && !status.link && !status.directory && !status.readonly);
        }
        Ok(())
    }

    /// A junction observed without following is a link and not a directory; followed, it is its target.
    #[cfg(windows)]
    #[test]
    fn junctions_are_links() -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempdir()?;
        let target = directory.path().join("target");
        fs::create_dir(&target)?;
        let junction = directory.path().join("junction");
        crate::links::create_junction(&target, &junction)?;
        let unfollowed = FileStatus::of_path(&junction, false)?;
        assert!(unfollowed.link && !unfollowed.directory && !unfollowed.regular);
        let followed = FileStatus::of_path(&junction, true)?;
        assert!(followed.directory && !followed.link);
        assert!(followed.same_file(&FileStatus::of_path(&target, false)?));
        Ok(())
    }

    /// A junction whose target is gone is still a link without following, and following it fails.
    #[cfg(windows)]
    #[test]
    fn dangling_junctions_are_links() -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempdir()?;
        let target = directory.path().join("target");
        fs::create_dir(&target)?;
        let junction = directory.path().join("junction");
        crate::links::create_junction(&target, &junction)?;
        fs::remove_dir(&target)?;
        assert!(FileStatus::of_path(&junction, false)?.link);
        assert!(FileStatus::of_path(&junction, true).is_err());
        Ok(())
    }

    /// A pipe handle has no file identity and is refused as unsupported.
    #[cfg(windows)]
    #[test]
    fn pipe_handles_are_refused() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::windows::io::OwnedHandle;

        let (reader, _writer) = std::io::pipe()?;
        let pipe = File::from(OwnedHandle::from(reader));
        let refused = FileStatus::of_file(&pipe).err().ok_or("a pipe handle was observed")?;
        assert_eq!(refused.kind(), std::io::ErrorKind::Unsupported);
        assert!(refused.to_string().contains("pipe"));
        Ok(())
    }

    /// A read-only file reports it and stays a regular file.
    #[cfg(windows)]
    #[test]
    fn read_only_files_report_it() -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempdir()?;
        let path = directory.path().join("entry");
        fs::write(&path, b"x")?;
        let mut permissions = fs::metadata(&path)?.permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&path, permissions.clone())?;
        let status = FileStatus::of_path(&path, true)?;
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        fs::set_permissions(&path, permissions)?;
        assert!(status.readonly && status.regular && !status.link);
        Ok(())
    }

    /// A new file is never taken for the deleted one whose place it has. While a program holds a deleted file open, no
    /// new file gets its id at all, which is what a lock that compares its open file with the file at its name needs.
    #[cfg(windows)]
    #[test]
    fn a_new_file_is_not_the_deleted_one_it_replaces() -> Result<(), Box<dyn std::error::Error>> {
        let folder = incan_stdlib_tempfile::tempdir()?;
        let path = folder.path().join("file");
        std::fs::write(&path, "content")?;
        let held = std::fs::File::open(&path)?;
        let first = FileStatus::of_file(&held)?;
        let mut seen = std::collections::BTreeSet::from([(first.file_id_high, first.file_id)]);
        for _ in 0..500 {
            std::fs::remove_file(&path)?;
            std::fs::write(&path, "content")?;
            let next = FileStatus::of_path(&path, true)?;
            assert!(!next.same_file(&first));
            assert!(seen.insert((next.file_id_high, next.file_id)), "an id was given twice");
        }
        Ok(())
    }

    /// An observation with the id of another and another creation time is of another file.
    #[test]
    fn an_id_with_another_creation_time_is_another_file() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempdir()?;
        let first = FileStatus::of_path(folder.path(), true)?;
        let later = FileStatus {
            created: first.created + 1,
            ..first
        };
        assert!(first.same_file(&first) && !later.same_file(&first));
        Ok(())
    }

    /// Recreating a removed file under another name cannot inherit identity through id reuse; simulate that reuse when
    /// the host assigns a different id.
    #[test]
    fn a_recreated_file_under_a_new_name_is_another_file() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempdir()?;
        let original = folder.path().join("original");
        let replacement = folder.path().join("replacement");
        fs::write(&original, "first")?;
        let first = FileStatus::of_path(&original, false)?;
        fs::remove_file(&original)?;
        std::thread::sleep(std::time::Duration::from_millis(40));
        fs::write(&replacement, "other")?;
        let next = FileStatus::of_path(&replacement, false)?;
        if first.created != 0 && next.created != 0 {
            assert_ne!(first.created, next.created);
            let reused = FileStatus {
                volume: first.volume,
                file_id: first.file_id,
                file_id_high: first.file_id_high,
                ..next
            };
            assert!(!first.same_file(&reused));
        }
        Ok(())
    }

    /// With no creation time, identity remains volume plus both id halves; size, write and change times are not
    /// identity.
    #[test]
    fn an_unrecorded_creation_time_keeps_the_whole_id_rule() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempdir()?;
        let first = FileStatus {
            created: 0,
            ..FileStatus::of_path(folder.path(), true)?
        };
        assert!(first.same_file(&FileStatus {
            size: first.size + 1,
            changed_seconds: first.changed_seconds + 1,
            ..first
        }));
        assert!(!first.same_file(&FileStatus {
            file_id: first.file_id ^ 1,
            ..first
        }));
        assert!(!first.same_file(&FileStatus {
            file_id_high: first.file_id_high ^ 1,
            ..first
        }));
        assert!(!first.same_file(&FileStatus {
            volume: first.volume ^ 1,
            ..first
        }));
        assert!(!first.same_file(&FileStatus { created: 1, ..first }));
        Ok(())
    }

    /// Unix creation time is projected from the metadata already read, with zero only when unavailable.
    #[cfg(unix)]
    #[test]
    fn unix_creation_time_comes_from_the_same_metadata() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempdir()?;
        let metadata = fs::metadata(folder.path())?;
        let status = FileStatus::of_metadata(&metadata)?;
        match metadata.created() {
            Ok(created) => {
                let expected = i64::try_from(created.duration_since(std::time::UNIX_EPOCH)?.as_nanos())?;
                assert_eq!(status.created, expected);
            }
            Err(_) => assert_eq!(status.created, 0),
        }
        Ok(())
    }

    /// Nanosecond encoding preserves both signed boundaries and refuses overflow instead of inventing an absent time.
    #[cfg(unix)]
    #[test]
    fn unix_creation_time_overflow_is_not_an_absent_time() -> Result<(), Box<dyn std::error::Error>> {
        use std::time::{Duration, UNIX_EPOCH};
        let maximum = UNIX_EPOCH
            .checked_add(Duration::from_nanos(i64::MAX.cast_unsigned()))
            .ok_or("cannot form maximum time")?;
        let minimum = UNIX_EPOCH
            .checked_sub(Duration::from_nanos(i64::MIN.unsigned_abs()))
            .ok_or("cannot form minimum time")?;
        assert_eq!(super::host::creation_nanos(maximum)?, i64::MAX);
        assert_eq!(super::host::creation_nanos(minimum)?, i64::MIN);
        for outside in [
            maximum.checked_add(Duration::from_nanos(1)),
            minimum.checked_sub(Duration::from_nanos(1)),
        ] {
            let error = super::host::creation_nanos(outside.ok_or("cannot form outside time")?)
                .err()
                .ok_or("overflow was accepted")?;
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        }
        Ok(())
    }

    /// A file stays the same file through a write, another name, a rename and an attribute change.
    #[test]
    fn a_changed_file_is_still_the_same_file() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempdir()?;
        let [path, link, moved] = ["file", "link", "moved"].map(|name| folder.path().join(name));
        fs::write(&path, "content")?;
        let first = FileStatus::of_path(&path, true)?;
        #[cfg(any(windows, target_os = "macos"))]
        assert_ne!(first.created, 0);
        // Longer than a tick of the clock that stamps files, so a time that followed a change would differ.
        let same = |path: &std::path::Path| {
            std::thread::sleep(std::time::Duration::from_millis(40));
            FileStatus::of_path(path, true).map(|now| now.same_file(&first))
        };
        fs::write(&path, "other content")?;
        assert!(same(&path)?);
        fs::hard_link(&path, &link)?;
        assert!(same(&link)?);
        fs::rename(&path, &moved)?;
        assert!(same(&moved)?);
        let mut permissions = fs::metadata(&moved)?.permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&moved, permissions.clone())?;
        let readonly = same(&moved)?;
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        fs::set_permissions(&moved, permissions)?;
        assert!(readonly);
        Ok(())
    }

    /// A new file is another one even when it has the whole id of a deleted one, which NTFS gives again after 65,535
    /// files of one place.
    #[cfg(windows)]
    #[test]
    #[ignore = "creates and deletes files until ids come back, 20 seconds or more"]
    fn a_new_file_with_a_reused_id_is_another_file() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempdir()?;
        let mut seen = std::collections::HashMap::new();
        let mut reused = 0;
        // One place gives its ids again after 65,535 files, and a new file can take one of several places.
        for turn in 0..1_000_000 {
            if reused == 1_000 {
                break;
            }
            let path = folder.path().join(turn.to_string());
            let status = FileStatus::of_file(&File::create_new(&path)?)?;
            fs::remove_file(&path)?;
            if let Some(earlier) = seen.insert((status.file_id_high, status.file_id), status) {
                reused += 1;
                assert!(!status.same_file(&earlier), "turn {turn}");
            }
        }
        assert!(reused > 0, "no id was given twice, so nothing was compared");
        Ok(())
    }
}
