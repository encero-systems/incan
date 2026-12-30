//! Per-launch lookup of writable paths and Unix hard-link aliases. No file contents are read or retained.

use std::io;
use std::path::{Path, PathBuf};

#[cfg(unix)]
use std::{collections::HashMap, ffi::CString, fs, os::unix::ffi::OsStrExt, os::unix::fs::MetadataExt};

/// Borrowed physical grants and a lazily built index of their multiply named files. The first eligible lookup walks
/// each grant once; later lookups reuse the index across startup files, loader entries, and spawn grants. Only one
/// path and its grant index are retained per device/inode pair, until the launch check returns.
pub(super) struct WriteNames<'a> {
    /// Canonical write roots, borrowed from the launch selection.
    pub(super) grants: &'a [PathBuf],
    #[cfg(unix)]
    linked: Option<HashMap<(u64, u64), (usize, PathBuf)>>,
}

impl<'a> WriteNames<'a> {
    /// Begin one launch's lookup without walking any write grant.
    pub(super) fn new(grants: &'a [PathBuf]) -> Self {
        Self {
            grants,
            #[cfg(unix)]
            linked: None,
        }
    }

    /// Return the grant containing the file or a hard-link alias. Alias lookup applies only when the launching user
    /// owns or can write the file: an owner may make a read-only file writable. Missing loader entries have no inode.
    pub(super) fn get(&mut self, file: &Path) -> io::Result<Option<(&'a Path, PathBuf)>> {
        if let Some(grant) = self.grants.iter().find(|grant| file.starts_with(grant)) {
            return Ok(Some((grant, file.to_path_buf())));
        }
        #[cfg(unix)]
        if !self.grants.is_empty() {
            let metadata = match fs::metadata(file) {
                Ok(metadata) => metadata,
                Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => {
                    return Ok(None);
                }
                Err(error) => return Err(error),
            };
            return self.get_with_metadata(file, &metadata);
        }
        Ok(None)
    }

    /// Reuse a direct entry's lstat when it is a regular file, avoiding a second metadata call. Symbolic links must
    /// use `get` after their path walk instead. Physical grant containment has already been checked by the caller.
    #[cfg(unix)]
    pub(super) fn get_with_metadata(
        &mut self,
        file: &Path,
        metadata: &fs::Metadata,
    ) -> io::Result<Option<(&'a Path, PathBuf)>> {
        // SAFETY: geteuid reads the effective user identity and takes no pointers.
        let owned = metadata.uid() == unsafe { libc::geteuid() };
        if !self.grants.is_empty() && metadata.is_file() && metadata.nlink() > 1 && (owned || writable_by_user(file)?) {
            if self.linked.is_none() {
                let mut linked = HashMap::new();
                for (index, grant) in self.grants.iter().enumerate() {
                    index_grant(grant, index, &mut linked)?;
                }
                self.linked = Some(linked);
            }
            if let Some((index, name)) = self
                .linked
                .as_ref()
                .and_then(|linked| linked.get(&(metadata.dev(), metadata.ino())))
            {
                // Copy only the matching path used to report the refusal; the index owns its retained path.
                return Ok(Some((&self.grants[*index], name.clone())));
            }
        }
        Ok(None)
    }
}

/// Whether this process's user may open the file for writing, as the kernel decides it.
#[cfg(unix)]
fn writable_by_user(path: &Path) -> io::Result<bool> {
    let spelled = CString::new(path.as_os_str().as_bytes()).map_err(io::Error::other)?;
    // SAFETY: access only reads the live NUL-terminated path.
    Ok(unsafe { libc::access(spelled.as_ptr(), libc::W_OK) } == 0)
}

/// Walk one grant without following symbolic links, retaining only regular files with multiple names. An entry
/// removed during the walk holds no name; an unlistable folder is skipped as the program cannot list it either.
#[cfg(unix)]
fn index_grant(grant: &Path, index: usize, linked: &mut HashMap<(u64, u64), (usize, PathBuf)>) -> io::Result<()> {
    let mut pending = vec![grant.to_path_buf()];
    while let Some(place) = pending.pop() {
        let found = match fs::symlink_metadata(&place) {
            Ok(found) => found,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if found.is_file() && found.nlink() > 1 {
            linked.entry((found.dev(), found.ino())).or_insert((index, place));
        } else if found.is_dir() {
            match fs::read_dir(&place) {
                Ok(entries) => {
                    for entry in entries {
                        pending.push(entry?.path());
                    }
                }
                Err(error) if matches!(error.kind(), io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound) => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(())
}
