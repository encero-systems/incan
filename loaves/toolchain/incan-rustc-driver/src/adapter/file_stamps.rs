//! How the driver and its linker name one exact file: its volume, file id, size and times, on every host.
//!
//! Also compiled into the development linker, so it uses only what both programs link.

use internal_models_bindings::FileStatus;
use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;

/// The identity a file's content is recorded under; a write changes its size, modification time or change time.
pub(crate) fn file_identity(status: &FileStatus) -> String {
    format!(
        "{} {} {} {}.{} {}.{}",
        status.volume.cast_unsigned(),
        file_id(status),
        status.size,
        status.modified_seconds,
        status.modified_nanos,
        status.changed_seconds,
        status.changed_nanos
    )
}

/// The device and file id by which the driver names an issued note to the linker, `<device>:<id>`.
pub(crate) fn file_name(status: &FileStatus) -> String {
    format!("{}:{}", status.volume.cast_unsigned(), file_id(status))
}

/// The file id as the driver's stamps spell it: the id alone, and `<id>+<high>` only where a Windows id has a high
/// half.
pub(crate) fn file_id(status: &FileStatus) -> String {
    let low = status.file_id.cast_unsigned();
    match status.file_id_high.cast_unsigned() {
        0 => low.to_string(),
        high => format!("{low}+{high}"),
    }
}

/// Whether only the owner may open the file by its mode. Windows keeps no mode: there a private file is as private as
/// the folder that holds it, which this does not judge.
pub(super) fn owner_only(status: &FileStatus) -> bool {
    cfg!(windows) || status.mode & 0o777 == 0o600
}

/// Open the object a name holds, never one a link leads to. On Unix a link fails the open and a pipe does not wait; on
/// Windows a link is opened itself, so the caller must still find a regular file in the open handle's status.
pub(crate) fn open_unfollowed(options: &mut OpenOptions, path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;

        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;

        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    options.open(path)
}

/// The later of a file's modification and status change times, as seconds and nanoseconds.
pub(super) fn newest_change(status: &FileStatus) -> (i64, i64) {
    (status.modified_seconds, status.modified_nanos).max((status.changed_seconds, status.changed_nanos))
}
