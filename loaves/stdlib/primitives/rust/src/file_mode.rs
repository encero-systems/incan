//! Setting a file's mode where the host has one, and what stands for it on Windows.

use std::io;
use std::path::Path;

/// Give the file or folder at `path` the Unix mode `mode`, such as `0o755`. A link is followed.
///
/// Windows has no mode. There only the owner's write bit counts: without it the read-only attribute is set, with it the
/// attribute is cleared, and nothing else changes. A program needs no mode there, since its name makes it one.
///
/// On a Windows folder the attribute protects nothing: entries can still be added, changed and removed. On neither kind
/// does it decide who may read, so a caller that wants a private file or folder uses the ownership functions instead.
pub fn set_file_mode(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
    }
    #[cfg(windows)]
    {
        // The attribute is set on the path itself, so a link is resolved first.
        let physical = std::fs::canonicalize(path)?;
        let mut permissions = std::fs::metadata(&physical)?.permissions();
        permissions.set_readonly(mode & 0o200 == 0);
        std::fs::set_permissions(physical, permissions)
    }
}

#[cfg(test)]
mod tests {
    use super::set_file_mode;
    use incan_stdlib_tempfile::tempdir;
    use std::fs;
    use std::path::Path;

    /// What a fallible test returns.
    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Without the write bit the file cannot be written, unless the user may write anything; with it, it can.
    fn check_file(path: &Path) -> TestResult {
        fs::write(path, "x")?;
        set_file_mode(path, 0o444)?;
        assert!(fs::metadata(path)?.permissions().readonly());
        if cfg!(windows) {
            let refused = fs::write(path, "y").err().ok_or("wrote a read-only file")?;
            assert_eq!(refused.kind(), std::io::ErrorKind::PermissionDenied);
        }
        set_file_mode(path, 0o644)?;
        fs::write(path, "y")?;
        assert_eq!(fs::read(path)?, b"y");
        Ok(())
    }

    /// A file, also under a path of more than 260 characters, follows the write bit.
    #[test]
    fn a_file_follows_the_write_bit() -> TestResult {
        let directory = tempdir()?;
        check_file(&directory.path().join("file"))?;
        let deep = directory.path().join("a".repeat(130)).join("b".repeat(130));
        // The verbatim form creates the long folder whatever the host's setting for long paths is.
        let created = fs::canonicalize(directory.path())?.join(deep.strip_prefix(directory.path())?);
        fs::create_dir_all(&created)?;
        check_file(&deep.join("file"))
    }

    /// A folder takes the bit and gives it back; on Windows its entries stay free, as documented.
    #[test]
    fn a_folder_takes_the_mode() -> TestResult {
        let directory = tempdir()?;
        let folder = directory.path().join("folder");
        fs::create_dir(&folder)?;
        set_file_mode(&folder, 0o555)?;
        assert!(fs::metadata(&folder)?.permissions().readonly());
        if cfg!(windows) {
            fs::write(folder.join("file"), "x")?;
        }
        set_file_mode(&folder, 0o755)?;
        assert!(!fs::metadata(&folder)?.permissions().readonly());
        Ok(())
    }

    /// Through a link the folder it leads to takes the bit.
    #[test]
    fn a_link_passes_the_mode_on() -> TestResult {
        let directory = tempdir()?;
        let (folder, link) = (directory.path().join("folder"), directory.path().join("link"));
        fs::create_dir(&folder)?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(&folder, &link)?;
        #[cfg(windows)]
        crate::links::create_junction(&folder, &link)?;
        set_file_mode(&link, 0o555)?;
        assert!(fs::metadata(&folder)?.permissions().readonly());
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;

            // `FILE_ATTRIBUTE_READONLY`, on the link itself.
            assert_eq!(fs::symlink_metadata(&link)?.file_attributes() & 1, 0);
        }
        set_file_mode(&link, 0o755)?;
        assert!(!fs::metadata(&folder)?.permissions().readonly());
        Ok(())
    }

    /// On Unix the whole mode is set; a missing path is not found on any host.
    #[test]
    fn the_mode_is_exact_and_a_missing_path_is_reported() -> TestResult {
        let directory = tempdir()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = directory.path().join("file");
            fs::write(&path, "x")?;
            for mode in [0o755, 0o600, 0o444] {
                set_file_mode(&path, mode)?;
                assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o7777, mode);
            }
        }
        let missing = set_file_mode(&directory.path().join("missing"), 0o755);
        assert_eq!(
            missing.err().map(|error| error.kind()),
            Some(std::io::ErrorKind::NotFound)
        );
        Ok(())
    }
}
