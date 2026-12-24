//! Who owns a file or folder, and what only that owner may reach.
//!
//! An owner is an opaque text that is compared, never read: the user id on Unix, the account's security identifier on
//! Windows, which has no user numbers.

use std::io;

#[cfg(windows)]
mod windows;

#[cfg(windows)]
use windows as host;
#[cfg(windows)]
pub use windows::process_owner;

/// The owner of the file or folder at `path`, following a link.
pub fn path_owner(path: &str) -> io::Result<String> {
    host::path_owner(path)
}

/// Let only the owner reach the file, folder or socket at `path`; what is created in a folder afterwards is as private.
///
/// Unix sets mode 0700 on a folder and 0600 on anything else. Windows replaces the access list with one entry for the
/// user and takes nothing over from the parent folder. A path that belongs to another user is refused, and so is a file
/// system that keeps no such rights and ignores the change. An administrator can still take access, as root can on
/// Unix.
pub fn restrict_to_owner(path: &str) -> io::Result<()> {
    host::restrict_to_owner(path)?;
    if !host::only_owner_reaches(path)? {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("the file system does not keep {path} private"),
        ));
    }
    Ok(())
}

/// Whether only its owner can reach the file or folder at `path`.
pub fn only_owner_reaches(path: &str) -> io::Result<bool> {
    host::only_owner_reaches(path)
}

/// The Unix side: numbers of users, and permission bits.
#[cfg(unix)]
mod host {
    use std::fs::Permissions;
    use std::io;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    /// The rights of the group and of others.
    const SHARED: u32 = 0o077;

    /// The user id that owns the path.
    pub(super) fn path_owner(path: &str) -> io::Result<String> {
        Ok(std::fs::metadata(path)?.uid().to_string())
    }

    /// Give a folder mode 0700 and anything else 0600.
    pub(super) fn restrict_to_owner(path: &str) -> io::Result<()> {
        let mode = if std::fs::metadata(path)?.is_dir() {
            0o700
        } else {
            0o600
        };
        std::fs::set_permissions(path, Permissions::from_mode(mode))
    }

    /// Whether the group and others have no right.
    pub(super) fn only_owner_reaches(path: &str) -> io::Result<bool> {
        Ok(std::fs::metadata(path)?.permissions().mode() & SHARED == 0)
    }
}

#[cfg(test)]
mod tests {
    use super::{only_owner_reaches, path_owner, restrict_to_owner};
    use incan_stdlib_tempfile::tempdir;
    use std::fs;

    /// A folder that others could reach is the owner's alone afterwards, with what is created in it.
    #[test]
    fn a_restricted_folder_is_its_owners_alone() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempdir()?;
        let folder = root.path().join("private é");
        fs::create_dir(&folder)?;
        let name = folder.to_str().ok_or("the folder's name is not Unicode")?;
        let owner = path_owner(name)?;
        open_to_others(name)?;
        assert!(!only_owner_reaches(name)?);

        restrict_to_owner(name)?;
        assert!(only_owner_reaches(name)?);
        assert_eq!(path_owner(name)?, owner);
        let inner = folder.join("inner");
        fs::create_dir(&inner)?;
        fs::write(inner.join("file"), "kept")?;
        assert_eq!(fs::read_to_string(inner.join("file"))?, "kept");
        assert_private(name, &inner)?;
        assert!(restrict_to_owner(&format!("{name}/missing")).is_err());
        Ok(())
    }

    /// Let everyone read the folder.
    #[cfg(unix)]
    fn open_to_others(folder: &str) -> Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::fs::PermissionsExt;

        Ok(fs::set_permissions(folder, fs::Permissions::from_mode(0o755))?)
    }

    /// Everyone's right is gone, and nobody passes the folder to reach what is in it.
    #[cfg(unix)]
    fn assert_private(folder: &str, _inner: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::fs::PermissionsExt;

        assert_eq!(fs::metadata(folder)?.permissions().mode() & 0o777, 0o700);
        Ok(())
    }

    /// Give the folder an entry for everyone, beside those it takes from its parent.
    #[cfg(windows)]
    fn open_to_others(folder: &str) -> Result<(), Box<dyn std::error::Error>> {
        let granted = std::process::Command::new("icacls")
            .args([folder, "/grant", "*S-1-1-0:(OI)(CI)(R)"])
            .output()?;
        assert!(granted.status.success());
        assert!(super::windows::access_list(folder)?.contains(";;;WD)"));
        Ok(())
    }

    /// The list holds one entry, for the owner, set on the folder itself; what is created inside takes that entry over.
    #[cfg(windows)]
    fn assert_private(folder: &str, inner: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
        let owner = path_owner(folder)?;
        assert_eq!(
            super::windows::access_list(folder)?,
            format!("D:PAI(A;OICI;FA;;;{owner})")
        );
        let inner = inner.to_str().ok_or("the folder's name is not Unicode")?;
        assert!(only_owner_reaches(inner)?);
        Ok(())
    }
}
