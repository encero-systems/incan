//! Replacing a read-only file by name on Windows, in one step.

use std::ffi::c_void;
use std::fs::OpenOptions;
use std::io;
use std::mem::offset_of;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;

use incan_std_primitives::held_files::when_free;

/// `DELETE`, the right to rename or remove the opened file.
const DELETE: u32 = 0x0001_0000;
/// Open a link itself, never what it leads to.
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
/// `FileRenameInfoEx`, the rename that takes flags.
const FILE_RENAME_INFO_EX: i32 = 22;
/// Replace an existing name, as a Unix rename does while others hold it open, and even where it is read-only.
const REPLACE_READ_ONLY: u32 = 0x1 | 0x2 | 0x40;

/// The head of `FILE_RENAME_INFO`; the new name follows it in the same buffer.
#[repr(C)]
struct RenameInfo {
    flags: u32,
    root: *mut c_void,
    name_bytes: u32,
    name: [u16; 1],
}

#[link(name = "kernel32")]
unsafe extern "system" {
    /// Change one property of an open file; 0 on failure.
    fn SetFileInformationByHandle(file: *mut c_void, class: i32, information: *const c_void, bytes: u32) -> i32;
}

/// Rename `finished` onto `damaged`, a file in the same volume that may be read-only and open elsewhere.
///
/// `std::fs::rename` asks for the same rename without the read-only flag, and Windows refuses it with "access denied".
/// Removing the old file first would leave a moment in which a linker finds no file. A file that another process, such
/// as a scanner, holds open for a moment is waited for ([`when_free`]).
pub(super) fn replace_read_only(finished: &Path, damaged: &Path) -> io::Result<()> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "a file to replace has no usable name");
    let folder = damaged.parent().ok_or_else(invalid)?;
    // The resolved folder is spelled in the form that has no length limit, which the call needs for a long name.
    let target = std::fs::canonicalize(folder)?.join(damaged.file_name().ok_or_else(invalid)?);
    let name: Vec<u16> = target.as_os_str().encode_wide().chain([0]).collect();
    let head = offset_of!(RenameInfo, name);
    let bytes = head + size_of_val(name.as_slice());
    // Words of the pointer's size keep the record aligned.
    let mut record = vec![0_usize; bytes.div_ceil(size_of::<usize>())];
    let information = record.as_mut_ptr().cast::<RenameInfo>();
    let name_bytes = u32::try_from(size_of_val(name.as_slice()) - size_of::<u16>()).map_err(io::Error::other)?;
    let bytes = u32::try_from(bytes).map_err(io::Error::other)?;
    // SAFETY: the buffer is aligned for the record and holds its head and the whole name; nothing else refers to it.
    unsafe {
        (&raw mut (*information).flags).write(REPLACE_READ_ONLY);
        (&raw mut (*information).root).write(std::ptr::null_mut());
        (&raw mut (*information).name_bytes).write(name_bytes);
        std::ptr::copy_nonoverlapping(name.as_ptr(), (&raw mut (*information).name).cast::<u16>(), name.len());
    }
    let file = OpenOptions::new()
        .access_mode(DELETE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(finished)?;
    when_free(&[damaged], || {
        // SAFETY: the handle is open for the whole call, and the record is initialized for the length given.
        let renamed =
            unsafe { SetFileInformationByHandle(file.as_raw_handle(), FILE_RENAME_INFO_EX, information.cast(), bytes) };
        if renamed == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::replace_read_only;
    use std::fs;
    use std::io::Read;

    /// The new file takes the name while a reader keeps the old contents, and both stay read-only throughout.
    #[test]
    fn a_read_only_file_is_replaced_while_it_is_read() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let (finished, damaged) = (folder.path().join("finished é.tmp"), folder.path().join("damaged.o"));
        for (path, bytes) in [(&finished, "whole"), (&damaged, "damaged")] {
            fs::write(path, bytes)?;
            let mut permissions = fs::metadata(path)?.permissions();
            permissions.set_readonly(true);
            fs::set_permissions(path, permissions)?;
        }
        let mut reader = fs::File::open(&damaged)?;
        assert!(
            fs::rename(&finished, &damaged).is_err(),
            "the ordinary rename now replaces a read-only file"
        );
        replace_read_only(&finished, &damaged)?;
        assert_eq!(fs::read_to_string(&damaged)?, "whole");
        assert!(fs::metadata(&damaged)?.permissions().readonly());
        assert!(!finished.exists());
        let mut old = String::new();
        reader.read_to_string(&mut old)?;
        assert_eq!(old, "damaged");
        Ok(())
    }

    /// A damaged file that another process holds open for a moment, as a scanner does, is waited for.
    #[test]
    fn a_damaged_file_held_for_a_moment_is_waited_for() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::windows::fs::OpenOptionsExt;

        /// Read sharing alone: the holder lets nobody replace the file.
        const SHARE_READ: u32 = 1;

        let folder = tempfile::tempdir()?;
        let (finished, damaged) = (folder.path().join("finished.tmp"), folder.path().join("damaged.o"));
        fs::write(&finished, "whole")?;
        fs::write(&damaged, "damaged")?;
        let holder = fs::OpenOptions::new()
            .read(true)
            .share_mode(SHARE_READ)
            .open(&damaged)?;
        let released = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(150));
            drop(holder);
        });
        replace_read_only(&finished, &damaged)?;
        released.join().map_err(|_| "the holder panicked")?;
        assert_eq!(fs::read_to_string(&damaged)?, "whole");
        Ok(())
    }

    /// Nothing is replaced where the finished file is missing.
    #[test]
    fn a_missing_file_replaces_nothing() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let damaged = folder.path().join("damaged.o");
        fs::write(&damaged, "damaged")?;
        assert!(replace_read_only(&folder.path().join("none"), &damaged).is_err());
        assert_eq!(fs::read_to_string(&damaged)?, "damaged");
        Ok(())
    }

    /// A store whose names are longer than 260 characters takes an object, repairs its damaged copy and gives a staged
    /// object a second name, as a store near the drive's root does.
    #[test]
    fn a_store_works_at_a_long_path() -> Result<(), Box<dyn std::error::Error>> {
        use super::super::{mirror_admitted_object, stable_input_from};

        let folder = tempfile::tempdir()?;
        let deep = folder.path().join("d".repeat(120)).join("e".repeat(120));
        let (staging, store, object) = (deep.join("staging"), deep.join("store"), folder.path().join("unit.o"));
        fs::write(&object, "object bytes")?;
        let published = stable_input_from(&store, None, &object, "o")?;
        assert!(published.as_os_str().len() > 260);
        assert_eq!(fs::read_to_string(&published)?, "object bytes");

        fs::remove_file(&published)?;
        fs::write(&published, "Object bytes")?;
        assert_eq!(stable_input_from(&store, None, &object, "o")?, published);
        assert_eq!(fs::read_to_string(&published)?, "object bytes");
        assert!(fs::metadata(&published)?.permissions().readonly());

        fs::remove_file(&published)?;
        let staged = stable_input_from(&staging, None, &object, "o")?;
        assert_eq!(mirror_admitted_object(&store, &staged, Some(&staging))?, published);
        assert_eq!(fs::read_to_string(&published)?, "object bytes");
        Ok(())
    }
}
