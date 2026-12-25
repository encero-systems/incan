//! Observe the process's own working directory for the primitive path layer and the authority boundary, which hand it
//! to the authority model as an input.

use std::io;
use std::path::PathBuf;

/// Return the current directory without requiring permission to read the directory's contents. Darwin's `getcwd`
/// requires that permission under Seatbelt; `getattrlist(2)` reads the directory's full path as metadata.
#[cfg(target_os = "macos")]
pub fn program_current_dir() -> io::Result<PathBuf> {
    use std::ffi::{OsString, c_char, c_int, c_uint, c_void};
    use std::os::unix::ffi::OsStringExt;

    /// The `<sys/attr.h>` attribute-list layout this request uses.
    const ATTR_BIT_MAP_COUNT: u16 = 5;
    /// The common attribute that names an object's full path, resolving every symbolic link, from `<sys/attr.h>`.
    const ATTR_CMN_FULLPATH: u32 = 0x0800_0000;
    /// Darwin's `MAXPATHLEN`, the most bytes a full path takes with its NUL.
    const PATH_BYTES: usize = 1024;
    /// The reply's total length, then the path's `attrreference_t`: its offset from that reference, then its length.
    const HEADER_BYTES: usize = 12;

    /// Darwin's `struct attrlist`: which attributes `getattrlist` returns.
    #[repr(C)]
    struct AttributeList {
        bitmapcount: u16,
        reserved: u16,
        commonattr: u32,
        volattr: u32,
        dirattr: u32,
        fileattr: u32,
        forkattr: u32,
    }
    unsafe extern "C" {
        /// Darwin's documented attribute query from `<unistd.h>`, in the system library every program links.
        fn getattrlist(
            path: *const c_char,
            list: *mut AttributeList,
            buffer: *mut c_void,
            size: usize,
            options: c_uint,
        ) -> c_int;
    }

    let mut list = AttributeList {
        bitmapcount: ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: ATTR_CMN_FULLPATH,
        volattr: 0,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    };
    let mut reply = [0_u8; HEADER_BYTES + PATH_BYTES];
    // SAFETY: the path is a NUL-terminated literal, and the query writes at most the reply's length into it.
    let status = unsafe { getattrlist(c".".as_ptr(), &raw mut list, reply.as_mut_ptr().cast(), reply.len(), 0) };
    if status != 0 {
        return Err(io::Error::last_os_error());
    }
    let field = |at: usize| reply.get(at..at + 4).and_then(|bytes| <[u8; 4]>::try_from(bytes).ok());
    let total = field(0)
        .map(u32::from_ne_bytes)
        .and_then(|total| usize::try_from(total).ok());
    let offset = field(4)
        .map(i32::from_ne_bytes)
        .and_then(|offset| usize::try_from(offset).ok());
    let length = field(8)
        .map(u32::from_ne_bytes)
        .and_then(|length| usize::try_from(length).ok());
    // The reference's offset counts from the reference itself, at byte 4; its length counts the NUL ending the path.
    let start = offset.and_then(|offset| offset.checked_add(4));
    let end = start.zip(length).and_then(|(start, length)| start.checked_add(length));
    let path = match (total, start, end) {
        (Some(total), Some(start), Some(end))
            if start < end && end <= total.min(reply.len()) && reply[end - 1] == 0 =>
        {
            &reply[start..end - 1]
        }
        _ => &[][..],
    };
    if path.first() != Some(&b'/') || path.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "no complete current directory path",
        ));
    }
    Ok(PathBuf::from(OsString::from_vec(path.to_vec())))
}

/// Use the host working directory lookup where it does not require permission to read directory contents.
#[cfg(not(target_os = "macos"))]
pub fn program_current_dir() -> io::Result<PathBuf> {
    std::env::current_dir()
}

#[cfg(test)]
mod tests {
    /// The observation names the directory the process works in, even where the test's containment refuses the host
    /// lookup that reads the directory's contents.
    #[test]
    fn observes_the_working_directory() -> std::io::Result<()> {
        use crate::file_status::FileStatus;

        let directory = super::program_current_dir()?;
        assert!(directory.is_absolute());
        let observed = FileStatus::of_path(&directory, true)?;
        assert!(observed.same_file(&FileStatus::of_path(std::path::Path::new("."), true)?));
        Ok(())
    }

    /// The observation names the directory the process works in, by the identity Windows gives an open directory.
    #[cfg(windows)]
    #[test]
    fn observes_the_working_directory() -> std::io::Result<()> {
        use crate::file_status::FileStatus;

        let directory = super::program_current_dir()?;
        assert!(directory.is_absolute());
        let observed = FileStatus::of_path(&directory, true)?;
        let current = FileStatus::of_path(std::path::Path::new("."), true)?;
        assert!(observed.directory && observed.same_file(&current));
        Ok(())
    }
}
