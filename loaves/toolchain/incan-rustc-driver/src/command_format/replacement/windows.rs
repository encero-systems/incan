//! Exchanging a source file for its formatted text on Windows, which carries the original's properties over.

use std::ffi::c_void;
use std::fs::{File, FileTimes, Metadata};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use incan_platform_clock::path_owner;
use incan_std_primitives::held_files::{remove_file_when_free, replace_file_when_free, when_free};
use tempfile::NamedTempFile;

/// The new file is in place under its own name, but the original already has another one.
const ERROR_UNABLE_TO_MOVE_REPLACEMENT_2: i32 = 1177;

/// The Administrators group, which owns what a program started as administrator creates.
const ADMINISTRATORS: &str = "S-1-5-32-544";

#[link(name = "kernel32")]
unsafe extern "system" {
    /// Exchange a file for another one in the same volume and keep the first under a third name; 0 on failure.
    fn ReplaceFileW(
        replaced: *const u16,
        replacement: *const u16,
        backup: *const u16,
        flags: u32,
        exclude: *mut c_void,
        reserved: *mut c_void,
    ) -> i32;
}

/// Sync the staged file and exchange the original for it.
///
/// `ReplaceFileW` gives the new contents the original's access list, attributes, creation time and named streams, and
/// fails where it cannot. It does not carry the owner over, so a file of another owner is refused, as Unix refuses one
/// whose owner it may not set.
///
/// Windows refuses the exchange, and changes nothing, while another program has the new file open at all or the source
/// open without letting others delete it. A scanner does the first for a moment, so the exchange is tried again
/// ([`when_free`]), each time only after `still_current` found the source unchanged. An access that Windows denies is
/// no holder's doing, and is returned at once.
pub(super) fn publish(
    _source: &File,
    original: &Metadata,
    staged: NamedTempFile,
    path: &Path,
    still_current: impl Fn() -> io::Result<()>,
) -> io::Result<()> {
    require_same_owner(staged.path(), path)?;
    staged
        .as_file()
        .set_times(FileTimes::new().set_accessed(original.accessed()?))?;
    staged.as_file().sync_all()?;
    let staged = staged.into_temp_path();
    let mut backup = staged.to_path_buf().into_os_string();
    backup.push(".original");
    let backup = Path::new(&backup);
    let [replaced, replacement, kept] = [path, &staged, backup].map(wide);
    let mut denied = None;
    let exchanged = when_free(&[path, &staged], || {
        still_current()?;
        // SAFETY: the three names are live, NUL-terminated UTF-16 strings, and both reserved pointers are null.
        let exchanged = unsafe {
            ReplaceFileW(
                replaced.as_ptr(),
                replacement.as_ptr(),
                kept.as_ptr(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if exchanged == 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::PermissionDenied {
                denied = Some(error);
                return Ok(());
            }
            return Err(error);
        }
        Ok(())
    });
    if let Some(error) = denied {
        return Err(error);
    }
    if let Err(error) = exchanged {
        if error.raw_os_error() == Some(ERROR_UNABLE_TO_MOVE_REPLACEMENT_2) {
            replace_file_when_free(backup, path).map_err(|failed| {
                io::Error::other(format!("{error}; the original is now {}: {failed}", backup.display()))
            })?;
        }
        return Err(error);
    }
    remove_file_when_free(backup).map_err(|error| {
        io::Error::other(format!(
            "formatted, but the original remains as {}: {error}",
            backup.display()
        ))
    })
}

/// Refuse a source that belongs to another owner than the staged file, and say whose it is and what to do about it.
fn require_same_owner(staged: &Path, path: &Path) -> io::Result<()> {
    let found = owner(path)?;
    if owner(staged)? == found {
        return Ok(());
    }
    let (whose, remedy) = if found == ADMINISTRATORS {
        (
            "the Administrators group".to_owned(),
            "take ownership of the file, or format it from a terminal started as administrator",
        )
    } else {
        (format!("another account ({found})"), "take ownership of the file")
    };
    Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("the file belongs to {whose}, and formatting would change its owner; {remedy}"),
    ))
}

/// The owner of a path, which must be Unicode.
fn owner(path: &Path) -> io::Result<String> {
    path_owner(
        path.to_str()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the source path is not Unicode"))?,
    )
}

/// A path as Windows reads it, with its terminating NUL.
fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

#[cfg(test)]
mod tests {
    use super::super::AuthoredSource;
    use super::{owner, require_same_owner};
    use std::fs;
    use std::os::windows::fs::MetadataExt;
    use std::process::Command;

    /// Hidden, one of the attributes a replaced file must keep.
    const HIDDEN: u32 = 0x2;
    /// Archive, which Windows sets on every file it writes.
    const ARCHIVE: u32 = 0x20;

    /// The access list of a path as `icacls` prints it, without the path itself.
    fn access(path: &std::path::Path) -> Result<String, Box<dyn std::error::Error>> {
        let output = Command::new("icacls").arg(path).output()?;
        let text = String::from_utf8_lossy(&output.stdout).replace(&*path.to_string_lossy(), "");
        Ok(text.split_whitespace().collect::<Vec<_>>().join(" "))
    }

    /// A file that Windows itself owns is refused, with its owner and a way out in the message.
    #[test]
    fn a_file_of_another_owner_is_refused_by_name() -> Result<(), Box<dyn std::error::Error>> {
        let own = tempfile::NamedTempFile::new()?;
        require_same_owner(own.path(), own.path())?;
        let system = std::path::Path::new(&std::env::var("SystemRoot")?).join("System32\\kernel32.dll");
        let refused = require_same_owner(own.path(), &system)
            .err()
            .ok_or("the owner was not checked")?;
        assert_eq!(refused.kind(), std::io::ErrorKind::PermissionDenied);
        let message = refused.to_string();
        assert!(message.contains(&owner(&system)?), "{message}");
        assert!(message.contains("take ownership"), "{message}");
        Ok(())
    }

    /// Everything but the contents survives, nothing else is left in the folder, and a changed, shared or read-only
    /// source is left as it is.
    #[test]
    fn replaces_whole_source_and_keeps_its_properties() -> Result<(), Box<dyn std::error::Error>> {
        let work = tempfile::tempdir()?;
        let authored = work.path().join("source é.incn");
        fs::write(&authored, "before")?;
        fs::write(work.path().join("source é.incn:note"), "stream")?;
        let everyone_reads = ["*S-1-1-0:(R)"];
        assert!(
            Command::new("icacls")
                .arg(&authored)
                .arg("/grant")
                .args(everyone_reads)
                .output()?
                .status
                .success()
        );
        assert!(Command::new("attrib").arg("+H").arg(&authored).status()?.success());
        let (list, before) = (access(&authored)?, fs::metadata(&authored)?);

        AuthoredSource::read(&authored)?.replace("after")?;
        let after = fs::metadata(&authored)?;
        assert_eq!(fs::read_to_string(&authored)?, "after");
        assert_eq!(fs::read_to_string(work.path().join("source é.incn:note"))?, "stream");
        assert_eq!(access(&authored)?, list);
        assert_eq!(after.file_attributes() & !ARCHIVE, HIDDEN);
        assert_eq!(after.creation_time(), before.creation_time());
        assert_eq!(fs::read_dir(work.path())?.count(), 1);

        let observed = AuthoredSource::read(&authored)?;
        assert!(Command::new("attrib").arg("-H").arg(&authored).status()?.success());
        fs::write(&authored, "newer edit")?;
        assert!(observed.replace("stale format output").is_err());
        assert_eq!(fs::read_to_string(&authored)?, "newer edit");

        let shared = work.path().join("shared.incn");
        fs::hard_link(&authored, &shared)?;
        assert!(
            AuthoredSource::read(&authored)?
                .replace("would break hard link")
                .is_err()
        );
        fs::remove_file(&shared)?;

        let mut permissions = fs::metadata(&authored)?.permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&authored, permissions)?;
        assert!(
            AuthoredSource::read(&authored)?
                .replace("would change a read-only file")
                .is_err()
        );
        assert_eq!(fs::read_to_string(&authored)?, "newer edit");
        assert_eq!(fs::read_dir(work.path())?.count(), 1);
        Ok(())
    }

    /// A source that another program holds for a moment is formatted once it is free. One that is changed meanwhile, or
    /// held for longer, is left as it is; nothing else is left in the folder.
    #[test]
    fn a_source_held_for_a_moment_is_replaced() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::windows::fs::OpenOptionsExt;
        use std::time::Duration;

        /// `FILE_SHARE_READ | FILE_SHARE_WRITE`: others may read and write, and not delete.
        const SHARE_READ_WRITE: u32 = 3;
        let work = tempfile::tempdir()?;
        let authored = work.path().join("source.incn");
        for changed in [false, true] {
            fs::write(&authored, "before")?;
            let observed = AuthoredSource::read(&authored)?;
            let holder = fs::OpenOptions::new()
                .read(true)
                .share_mode(SHARE_READ_WRITE)
                .open(&authored)?;
            let source = &authored;
            let replaced = std::thread::scope(|scope| {
                let holding = scope.spawn(move || -> std::io::Result<()> {
                    std::thread::sleep(Duration::from_millis(100));
                    if changed {
                        fs::write(source, "newer edit")?;
                    }
                    drop(holder);
                    Ok(())
                });
                let replaced = observed.replace("after");
                holding
                    .join()
                    .map_err(|_| "the holder panicked")
                    .map(|held| (replaced, held))
            })?;
            replaced.1?;
            assert_eq!(replaced.0.is_ok(), !changed);
            let expected = if changed { "newer edit" } else { "after" };
            assert_eq!(fs::read_to_string(&authored)?, expected);
            assert_eq!(fs::read_dir(work.path())?.count(), 1);
        }

        let observed = AuthoredSource::read(&authored)?;
        let _holder = fs::OpenOptions::new()
            .read(true)
            .share_mode(SHARE_READ_WRITE)
            .open(&authored)?;
        assert!(observed.replace("after").is_err());
        assert_eq!(fs::read_to_string(&authored)?, "newer edit");
        assert_eq!(fs::read_dir(work.path())?.count(), 1);
        Ok(())
    }

    /// A source that is named through a linked folder is replaced at its real place, and the link stays.
    #[test]
    fn replaces_a_source_behind_a_linked_folder() -> Result<(), Box<dyn std::error::Error>> {
        let work = tempfile::tempdir()?;
        let (folder, link) = (work.path().join("sources"), work.path().join("linked"));
        fs::create_dir(&folder)?;
        crate::test_junction::make_junction(&link, &folder)?;
        fs::write(folder.join("source.incn"), "before")?;
        AuthoredSource::read(&link.join("source.incn"))?.replace("after")?;
        assert_eq!(fs::read_to_string(folder.join("source.incn"))?, "after");
        assert_eq!(fs::read_dir(&folder)?.count(), 1);
        assert_eq!(fs::read_link(&link)?, folder);

        let observed = AuthoredSource::read(&link.join("source.incn"))?;
        fs::write(folder.join("source.incn"), "newer edit")?;
        assert!(observed.replace("stale format output").is_err());
        assert_eq!(fs::read_to_string(folder.join("source.incn"))?, "newer edit");
        Ok(())
    }
}
