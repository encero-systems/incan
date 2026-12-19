//! Own the observed source and publish a complete replacement in its original directory.

use std::{
    fs::{self, File, FileTimes, Metadata, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
};

/// An authored source held open while the formatter parses and renders it.
pub(super) struct AuthoredSource {
    path: PathBuf,
    file: File,
    original: Metadata,
    pub(super) text: String,
}

impl AuthoredSource {
    /// Resolve an explicitly named symlink to its target and read one observation of the source.
    pub(super) fn read(path: &Path) -> io::Result<Self> {
        let path = path.canonicalize()?;
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)?;
        let original = file.metadata()?;
        if !original.is_file() {
            return Err(io::Error::other("formatting requires a regular source file"));
        }
        let mut text = String::new();
        file.read_to_string(&mut text)?;
        require_same(&original, &file.metadata()?)?;
        Ok(Self {
            path,
            file,
            original,
            text,
        })
    }

    /// Keep the current source intact until its verified, synced replacement is ready to rename.
    pub(super) fn replace(self, content: &str) -> io::Result<()> {
        let target = OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&self.path)?;
        require_same(&self.original, &target.metadata()?)?;
        if self.original.nlink() != 1 {
            return Err(io::Error::other(
                "cannot atomically format a source file with multiple hard links",
            ));
        }
        let parent = self
            .path
            .parent()
            .ok_or_else(|| io::Error::other("source has no parent directory"))?;
        let mut replacement = tempfile::NamedTempFile::new_in(parent)?;
        replacement.write_all(content.as_bytes())?;
        preserve_metadata(&self.file, replacement.as_file(), &self.original)?;
        replacement.as_file().sync_all()?;
        require_same(&self.original, &fs::symlink_metadata(&self.path)?)?;
        replacement.persist(&self.path).map_err(|error| error.error)?;
        Ok(())
    }
}

/// Refuse publication after an intervening replacement or write to the observed source.
fn require_same(original: &Metadata, current: &Metadata) -> io::Result<()> {
    let identity = |metadata: &Metadata| {
        (
            metadata.dev(),
            metadata.ino(),
            metadata.len(),
            metadata.mtime(),
            metadata.mtime_nsec(),
            metadata.ctime(),
            metadata.ctime_nsec(),
            metadata.nlink(),
        )
    };
    if identity(original) != identity(current) {
        return Err(io::Error::other("source changed while it was being formatted"));
    }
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

#[cfg(test)]
mod tests {
    use super::{AuthoredSource, fs, io};
    use std::os::unix::fs::{PermissionsExt, symlink};

    /// Keep the requested symlink and mode, and refuse a replacement if the observed target changed.
    #[test]
    fn replaces_whole_source_without_losing_alias_or_overwriting_newer_bytes() -> io::Result<()> {
        let work = tempfile::tempdir()?;
        let authored = work.path().join("source.incn");
        let alias = work.path().join("alias.incn");
        fs::write(&authored, "before")?;
        fs::set_permissions(&authored, fs::Permissions::from_mode(0o640))?;
        symlink(&authored, &alias)?;
        AuthoredSource::read(&alias)?.replace("after")?;
        assert!(fs::symlink_metadata(&alias)?.is_symlink());
        assert_eq!(fs::read_to_string(&authored)?, "after");
        assert_eq!(fs::metadata(&authored)?.permissions().mode() & 0o777, 0o640);

        let observed = AuthoredSource::read(&alias)?;
        fs::write(&authored, "newer edit")?;
        assert!(observed.replace("stale format output").is_err());
        assert_eq!(fs::read_to_string(&authored)?, "newer edit");

        let hard_link = work.path().join("shared.incn");
        fs::hard_link(&authored, &hard_link)?;
        assert!(AuthoredSource::read(&alias)?.replace("would break hard link").is_err());
        assert_eq!(fs::read_to_string(&hard_link)?, "newer edit");
        Ok(())
    }
}
