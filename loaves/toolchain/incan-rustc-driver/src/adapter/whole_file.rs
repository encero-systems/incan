//! Publishing one finished file under the name its readers use.
//!
//! A staged temporary file is published by one rename after it is closed: Windows refuses to rename a file over one
//! that another process holds open while the staged file itself is still open, where Unix and a plain rename of a
//! closed file succeed.
//!
//! Also compiled into the development linker, so it uses only what both programs link.

use std::io::{self, Write};
use std::path::Path;

/// Replace the file at `path` with `frames`, one after another, in one step.
///
/// The bytes are written under a name that no other writer has, so two compiles that publish the same file at once each
/// write a whole one, and the later takes the name. The folder must exist. A failed publication leaves the earlier
/// file.
pub(crate) fn publish(path: &Path, frames: impl IntoIterator<Item = Vec<u8>>) -> io::Result<()> {
    let folder = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "a file to publish has no folder"))?;
    let mut options = tempfile::Builder::new();
    // The published file keeps the mode of any new file, which the process's mask then narrows.
    #[cfg(unix)]
    options.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o666));
    let mut staged = options.prefix(".pending-").tempfile_in(folder)?;
    for frame in frames {
        staged.write_all(&frame)?;
    }
    publish_staged(staged, path)
}

/// Draw a name in `folder` that starts with `prefix` and that no other writer has, for a writer that must create the
/// file itself. Nothing is created. Dropping the name removes what was put there and is still there.
pub(crate) fn draw_name(folder: &Path, prefix: &str) -> io::Result<tempfile::TempPath> {
    let mut options = tempfile::Builder::new();
    let named = options.prefix(prefix).suffix(".tmp").make_in(folder, |_| Ok(()))?;
    Ok(named.into_temp_path())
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

/// Give the staged `file` the attributes of any new file, and leave it read-only where its writer made it so. A staged
/// file is made with the temporary attribute, for which Windows puts off writing the contents to the disk and which
/// programs that copy folders may leave out.
#[cfg(windows)]
fn mark_lasting(file: &std::fs::File) -> io::Result<()> {
    use std::ffi::c_void;
    use std::os::windows::fs::MetadataExt;
    use std::os::windows::io::AsRawHandle;

    /// `FileBasicInfo`, the times and attributes of a file.
    const FILE_BASIC_INFO: i32 = 0;
    /// `FILE_ATTRIBUTE_ARCHIVE`, the one attribute that Windows gives a new file.
    const ARCHIVE: u32 = 0x20;
    /// `FILE_ATTRIBUTE_READONLY`: programs may not write the file.
    const READ_ONLY: u32 = 0x1;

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
        attributes: ARCHIVE | (file.metadata()?.file_attributes() & READ_ONLY),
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
///
/// A read-only file at `to` is replaced on every host: Unix asks only the folder, and Windows, whose ordinary rename
/// refuses it for good, has a rename that replaces it.
pub(crate) fn rename_staged(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(windows)]
    if std::fs::symlink_metadata(to).is_ok_and(|found| found.is_file() && found.permissions().readonly()) {
        return super::windows_replace::replace_read_only(from, to);
    }
    while_held(|| std::fs::rename(from, to))
}

/// Take `step`, and on Windows take it again while another process's open file refuses it, for up to
/// [`RENAME_PATIENCE`]. Windows refuses with one of two errors: access denied when a file to be replaced, or one in a
/// folder to be renamed, is open or running, and a sharing violation when the renamed file itself is open.
pub(crate) fn while_held(mut step: impl FnMut() -> io::Result<()>) -> io::Result<()> {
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

#[cfg(test)]
mod tests {
    use super::{publish, publish_staged};
    use std::fs;

    /// Many publications of one name at once each succeed, a reader only ever finds one writer's whole bytes, and
    /// nothing else stays in the folder.
    #[test]
    fn publications_at_once_never_mix_their_bytes() -> Result<(), Box<dyn std::error::Error>> {
        const LENGTH: usize = 64 * 1024;
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("module.incnitems");
        publish(&path, [vec![b'a'; LENGTH]])?;
        std::thread::scope(|scope| -> Result<(), Box<dyn std::error::Error>> {
            let writers = [b'b', b'c', b'd', b'e'].map(|byte| {
                let path = &path;
                scope.spawn(move || {
                    (0..20).try_for_each(|_| publish(path, [vec![byte; LENGTH / 2], vec![byte; LENGTH / 2]]))
                })
            });
            for _ in 0..100 {
                let read = fs::read(&path)?;
                assert_eq!(read.len(), LENGTH);
                assert!(
                    read.iter().all(|byte| *byte == read[0]),
                    "two writers' bytes were mixed"
                );
            }
            for writer in writers {
                writer.join().map_err(|_| "a writer panicked")??;
            }
            Ok(())
        })?;
        assert_eq!(fs::read_dir(folder.path())?.count(), 1);
        Ok(())
    }

    /// A publication into a missing folder is refused, and the published file has the mode of any new file.
    #[test]
    fn a_published_file_is_an_ordinary_new_file() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        assert!(publish(&folder.path().join("missing/file"), [Vec::new()]).is_err());
        let (published, plain) = (folder.path().join("published"), folder.path().join("plain"));
        publish(&published, [b"one ".to_vec(), b"two".to_vec()])?;
        fs::write(&plain, "one two")?;
        assert_eq!(fs::read(&published)?, b"one two");
        assert_eq!(
            fs::metadata(&published)?.permissions(),
            fs::metadata(&plain)?.permissions()
        );
        Ok(())
    }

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

    /// A read-only file is replaced, at once and also in a folder with a long or awkward path, as Unix replaces it. The
    /// new file is writable like any other.
    #[test]
    fn a_read_only_file_is_replaced_wherever_it_lies() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let long = root.path().join("x".repeat(150)).join("y".repeat(150));
        for folder in [
            root.path().join("a b"),
            root.path().join("\u{e9} \u{65e5}"),
            root.path().join("CON"),
            long,
        ] {
            fs::create_dir_all(&folder)?;
            let path = folder.join("graph");
            fs::write(&path, "old")?;
            let mut permissions = fs::metadata(&path)?.permissions();
            permissions.set_readonly(true);
            fs::set_permissions(&path, permissions)?;
            let begun = std::time::Instant::now();
            publish(&path, [b"new".to_vec()])?;
            assert!(
                begun.elapsed() < super::RENAME_PATIENCE,
                "the rename waited for a file nobody holds"
            );
            assert_eq!(fs::read_to_string(&path)?, "new", "{}", folder.display());
            assert!(!fs::metadata(&path)?.permissions().readonly());
            assert_eq!(fs::read_dir(&folder)?.count(), 1);
        }
        Ok(())
    }
}
