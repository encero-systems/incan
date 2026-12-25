//! What a rename loses on Unix: the original's owner, mode, access time, ACL and extended attributes.

use std::fs::{File, FileTimes, Metadata};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use tempfile::NamedTempFile;

/// Give the staged file everything of the original but its contents, sync it and rename it into place.
pub(super) fn publish(
    source: &File,
    original: &Metadata,
    staged: NamedTempFile,
    path: &Path,
    still_current: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    preserve_metadata(source, staged.as_file(), original)?;
    staged.as_file().sync_all()?;
    still_current()?;
    staged.persist(path).map_err(|error| error.error)?;
    Ok(())
}

/// Preserve ownership, access time, mode, ACLs and extended attributes. The new contents receive a fresh mtime.
fn preserve_metadata(source: &File, staged: &File, original: &Metadata) -> io::Result<()> {
    let current = staged.metadata()?;
    if (original.uid(), original.gid()) != (current.uid(), current.gid()) {
        // SAFETY: the live staged file owns this descriptor for the whole call.
        if unsafe { libc::fchown(staged.as_raw_fd(), original.uid(), original.gid()) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    staged.set_permissions(original.permissions())?;
    staged.set_times(FileTimes::new().set_accessed(original.accessed()?))?;
    copy_access_attributes(source, staged)
}

/// Copy the original file's ACL and extended attributes using its open descriptors.
#[cfg(target_os = "macos")]
fn copy_access_attributes(source: &File, staged: &File) -> io::Result<()> {
    // SAFETY: both descriptors remain open and a null copy state requests the default owned state.
    let copied = unsafe {
        libc::fcopyfile(
            source.as_raw_fd(),
            staged.as_raw_fd(),
            std::ptr::null_mut(),
            libc::COPYFILE_ACL | libc::COPYFILE_XATTR,
        )
    };
    if copied == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Copy Linux extended attributes, including any POSIX access ACL, from the observed inode.
#[cfg(target_os = "linux")]
fn copy_access_attributes(source: &File, staged: &File) -> io::Result<()> {
    use std::{ffi::CStr, ptr};

    let from = source.as_raw_fd();
    let to = staged.as_raw_fd();
    // SAFETY: the descriptors are owned by the caller and each pointer is null for a size query or points to a live
    // buffer.
    unsafe {
        let names_len =
            usize::try_from(libc::flistxattr(from, ptr::null_mut(), 0)).map_err(|_| io::Error::last_os_error())?;
        if names_len == 0 {
            return Ok(());
        }
        let mut names = vec![0; names_len];
        let count = usize::try_from(libc::flistxattr(from, names.as_mut_ptr().cast(), names.len()))
            .map_err(|_| io::Error::last_os_error())?;
        let mut names = &names[..count];
        while !names.is_empty() {
            let name = CStr::from_bytes_until_nul(names).map_err(io::Error::other)?;
            names = &names[name.to_bytes_with_nul().len()..];
            let length = usize::try_from(libc::fgetxattr(from, name.as_ptr(), ptr::null_mut(), 0))
                .map_err(|_| io::Error::last_os_error())?;
            let mut value = vec![0; length];
            let count = usize::try_from(libc::fgetxattr(
                from,
                name.as_ptr(),
                value.as_mut_ptr().cast(),
                value.len(),
            ))
            .map_err(|_| io::Error::last_os_error())?;
            if count > value.len() {
                return Err(io::Error::other("source attributes changed while formatting"));
            }
            if libc::fsetxattr(to, name.as_ptr(), value.as_ptr().cast(), count, 0) != 0 {
                return Err(io::Error::last_os_error());
            }
        }
    }
    Ok(())
}
