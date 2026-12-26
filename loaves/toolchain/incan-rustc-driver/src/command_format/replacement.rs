//! Own the observed source and publish a complete replacement in its original directory.

use std::fs::{File, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use internal_models_bindings::FileStatus;

use crate::adapter::stable_link::open_unfollowed;

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
use unix as host;
#[cfg(windows)]
use windows as host;

/// An authored source held open while the formatter parses and renders it.
pub(super) struct AuthoredSource {
    path: PathBuf,
    file: File,
    original: FileStatus,
    metadata: Metadata,
    pub(super) text: String,
}

impl AuthoredSource {
    /// Resolve an explicitly named symlink to its target and read one observation of the source.
    pub(super) fn read(path: &Path) -> io::Result<Self> {
        let path = path.canonicalize()?;
        let mut file = open_unfollowed(OpenOptions::new().read(true), &path)?;
        let metadata = file.metadata()?;
        let original = FileStatus::of_file(&file)?;
        if !original.regular {
            return Err(io::Error::other("formatting requires a regular source file"));
        }
        let mut text = String::new();
        file.read_to_string(&mut text)?;
        require_same(&original, &FileStatus::of_file(&file)?)?;
        Ok(Self {
            path,
            file,
            original,
            metadata,
            text,
        })
    }

    /// Keep the current source intact until its verified, synced replacement is ready to rename.
    pub(super) fn replace(self, content: &str) -> io::Result<()> {
        let target = open_unfollowed(OpenOptions::new().write(true), &self.path)?;
        require_same(&self.original, &FileStatus::of_file(&target)?)?;
        drop(target);
        if self.original.links != 1 {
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
        host::publish(&self.file, &self.metadata, replacement, &self.path, || {
            require_same(&self.original, &FileStatus::of_path(&self.path, false)?)
        })
    }
}

/// Refuse publication after an intervening replacement or write to the observed source.
fn require_same(original: &FileStatus, current: &FileStatus) -> io::Result<()> {
    let identity = |status: &FileStatus| {
        (
            (status.volume, status.file_id, status.file_id_high),
            status.size,
            (status.modified_seconds, status.modified_nanos),
            (status.changed_seconds, status.changed_nanos),
            status.links,
        )
    };
    if identity(original) != identity(current) {
        return Err(io::Error::other("source changed while it was being formatted"));
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::{AuthoredSource, io};
    use std::fs;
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
