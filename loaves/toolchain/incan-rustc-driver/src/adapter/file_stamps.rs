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

/// The device and file object by which the driver names an issued note to the linker, `<device>:<object>`.
pub(crate) fn file_name(status: &FileStatus) -> String {
    format!("{}:{}", status.volume, file_object(status))
}

/// The file id with the creation time where the host records one, `<id>@<created>`, for an identity text that does not
/// hold the status change time: a new file can have the id of a deleted one. It holds no `:`.
pub(crate) fn file_object(status: &FileStatus) -> String {
    let id = match status.file_id_high {
        0 => status.file_id.to_string(),
        high => format!("{}+{high}", status.file_id),
    };
    match status.created {
        0 => id,
        created => format!("{id}@{created}"),
    }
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

#[cfg(all(test, unix))]
mod tests {
    use super::{file_identity, file_name, newest_change};
    use internal_models_bindings::FileStatus;
    use std::os::unix::fs::MetadataExt;

    /// On Unix a stamp spells a file as the driver spelled it from its metadata before stamps read a `FileStatus`: the
    /// device, the inode, the length and both times, so stamps and records an earlier driver wrote still match.
    #[test]
    fn a_unix_stamp_spells_the_file_as_its_metadata_did() -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("object.o");
        std::fs::write(&path, "object")?;
        let metadata = std::fs::metadata(&path)?;
        let status = FileStatus::of_path(&path, false)?;
        let spelled = format!(
            "{} {} {} {}.{} {}.{}",
            metadata.dev(),
            metadata.ino(),
            metadata.len(),
            metadata.mtime(),
            metadata.mtime_nsec(),
            metadata.ctime(),
            metadata.ctime_nsec()
        );
        assert_eq!(file_identity(&status), spelled);
        let suffix = if status.created == 0 {
            String::new()
        } else {
            format!("@{}", status.created)
        };
        assert_eq!(
            file_name(&status),
            format!("{}:{}{suffix}", status.volume, status.file_id)
        );
        assert_eq!(
            newest_change(&status),
            (metadata.mtime(), metadata.mtime_nsec()).max((metadata.ctime(), metadata.ctime_nsec()))
        );
        Ok(())
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::{file_identity, file_name, newest_change, open_unfollowed};
    use internal_models_bindings::FileStatus;
    use std::fs::OpenOptions;

    /// A file keeps its identity while nothing writes to it, under another name too, and loses it with a write of the
    /// same length whose time was set back. The name it is issued under stays the same throughout, and another file has
    /// another one.
    #[test]
    fn a_write_changes_the_identity_and_not_the_name() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let (path, moved) = (folder.path().join("object.o"), folder.path().join("moved.o"));
        std::fs::write(&path, "object")?;
        let first = FileStatus::of_path(&path, false)?;
        let read = FileStatus::of_file(&open_unfollowed(OpenOptions::new().read(true), &path)?)?;
        assert_eq!(file_identity(&first), file_identity(&read));
        let modified = std::fs::metadata(&path)?.modified()?;
        // The file clock moves on before the write.
        while !incan_platform_clock::settled_change(newest_change(&first), incan_platform_clock::stamp_clock()) {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        std::fs::write(&path, "edited")?;
        std::fs::File::options()
            .write(true)
            .open(&path)?
            .set_modified(modified)?;
        let written = FileStatus::of_path(&path, false)?;
        assert_eq!(
            (first.size, first.modified_nanos),
            (written.size, written.modified_nanos)
        );
        assert_ne!(file_identity(&first), file_identity(&written));
        assert_eq!(file_name(&first), file_name(&written));
        std::fs::rename(&path, &moved)?;
        std::fs::write(&path, "object")?;
        assert_eq!(file_name(&first), file_name(&FileStatus::of_path(&moved, false)?));
        assert_ne!(file_name(&first), file_name(&FileStatus::of_path(&path, false)?));
        Ok(())
    }

    /// A link in the place of a file never opens what it leads to. A junction is the link that every user may make.
    #[test]
    fn a_link_is_not_opened_as_its_target() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let (target, link) = (folder.path().join("target"), folder.path().join("link"));
        std::fs::create_dir(&target)?;
        incan_std_primitives::links::create_junction(&target, &link)?;
        let regular = open_unfollowed(OpenOptions::new().read(true), &link)
            .and_then(|opened| FileStatus::of_file(&opened))
            .is_ok_and(|status| status.regular);
        incan_std_primitives::links::remove_junction(&link)?;
        assert!(!regular);
        Ok(())
    }
}
