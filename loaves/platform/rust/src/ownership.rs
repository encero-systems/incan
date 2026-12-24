//! Who owns a file or serves a connection, and what only that owner may reach.
//!
//! An owner is an opaque text that is compared, never read: the user id on Unix, the account's security identifier on
//! Windows, which has no user numbers.

#[cfg(unix)]
use std::fs::File;
use std::io;

use crate::LocalStream;
#[cfg(windows)]
use crate::windows_ownership as host;

/// The user of the process at the other end of a connection, as the system reports it.
pub fn peer_owner(stream: &LocalStream) -> io::Result<String> {
    host::peer_owner(stream)
}

/// The owner of the file or folder at `path`, following a link.
pub fn path_owner(path: &str) -> io::Result<String> {
    host::path_owner(path)
}

/// Let only the owner reach the file, folder or socket at `path`; what is created in a folder afterwards is as private.
///
/// Unix removes every right of the group and of others. Windows replaces the access list with one entry for the user.
/// A path that belongs to another user is refused. An administrator can still take access, as root can on Unix.
pub fn restrict_to_owner(path: &str) -> io::Result<()> {
    host::restrict_to_owner(path)
}

/// Whether only its owner can reach the file or folder at `path`.
pub fn only_owner_reaches(path: &str) -> io::Result<bool> {
    host::only_owner_reaches(path)
}

/// The system's source of random bytes, opened once so that a later read takes no descriptor.
#[derive(Debug)]
pub struct EntropySource {
    /// The device that Unix reads random bytes from. Windows needs nothing open.
    #[cfg(unix)]
    device: File,
}

impl EntropySource {
    /// Open the source.
    pub fn open() -> io::Result<Self> {
        Ok(Self {
            #[cfg(unix)]
            device: File::open("/dev/urandom")?,
        })
    }

    /// Fill `bytes` with fresh random bytes.
    pub fn fill(&mut self, bytes: &mut [u8]) -> io::Result<()> {
        #[cfg(unix)]
        {
            io::Read::read_exact(&mut self.device, bytes)
        }
        #[cfg(windows)]
        {
            host::random(bytes)
        }
    }
}

/// The Unix side: numbers of users, and permission bits.
#[cfg(unix)]
mod host {
    use std::fs::Permissions;
    use std::io;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    use crate::LocalStream;

    /// The rights of the group and of others.
    const SHARED: u32 = 0o077;

    /// The effective user id the kernel recorded for the peer.
    pub(super) fn peer_owner(stream: &LocalStream) -> io::Result<String> {
        crate::process_boundary::peer_uid(stream).map(|user| user.to_string())
    }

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
    use super::{EntropySource, only_owner_reaches, path_owner, peer_owner, restrict_to_owner};
    use crate::{LocalListener, LocalStream};

    /// A connection's peer and a file this process made have the same owner: this process's user.
    #[test]
    fn a_peer_and_a_file_of_one_user_have_one_owner() -> Result<(), Box<dyn std::error::Error>> {
        let (near, far) = LocalStream::pair()?;
        let owner = peer_owner(&near)?;
        assert!(!owner.is_empty());
        assert_eq!(peer_owner(&far)?, owner);
        let path = std::env::temp_dir().join(format!("incan-owned-{}", std::process::id()));
        let text = path.to_str().ok_or("the temporary folder is not Unicode")?;
        std::fs::write(&path, "")?;
        let checked = restrict_to_owner(text).and_then(|()| path_owner(text));
        std::fs::remove_file(&path)?;
        assert_eq!(checked?, owner);
        assert!(path_owner(text).is_err(), "a missing file has an owner");
        Ok(())
    }

    /// A restricted folder is private, a folder open to others is not, and the owner still uses the restricted one,
    /// also for sockets.
    #[test]
    fn a_restricted_folder_is_its_owners_alone() -> Result<(), Box<dyn std::error::Error>> {
        let folder = std::env::temp_dir().join(format!("incan-private-{}", std::process::id()));
        std::fs::create_dir_all(&folder)?;
        let result = private_folder_cases(&folder);
        std::fs::remove_dir_all(&folder)?;
        result
    }

    /// The assertions of the test above, over a folder it removes afterwards.
    fn private_folder_cases(folder: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
        let text = |path: &std::path::Path| path.to_str().map(str::to_owned).ok_or("not Unicode");
        open_to_others(&text(folder)?)?;
        assert!(!only_owner_reaches(&text(folder)?)?, "a shared folder reads as private");
        restrict_to_owner(&text(folder)?)?;
        restrict_to_owner(&text(folder)?)?;
        assert!(
            only_owner_reaches(&text(folder)?)?,
            "a restricted folder reads as shared"
        );
        let socket = folder.join("s");
        let _listener = LocalListener::bind(text(&socket)?.as_str())?;
        restrict_to_owner(&text(&socket)?)?;
        assert!(
            only_owner_reaches(&text(&socket)?)?,
            "a restricted socket reads as shared"
        );
        LocalStream::connect(text(&socket)?.as_str())?;
        #[cfg(windows)]
        {
            // On Windows a new file takes the folder's access list, so it is private from its first moment.
            std::fs::write(folder.join("file"), "x")?;
            assert!(only_owner_reaches(&text(&folder.join("file"))?)?);
        }
        assert_eq!(std::fs::read_dir(folder)?.count(), if cfg!(windows) { 2 } else { 1 });
        Ok(())
    }

    /// Let everyone read the folder.
    #[cfg(unix)]
    fn open_to_others(path: &str) -> Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::fs::PermissionsExt;

        Ok(std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?)
    }

    /// Let everyone (`S-1-1-0`) read the folder.
    #[cfg(windows)]
    fn open_to_others(path: &str) -> Result<(), Box<dyn std::error::Error>> {
        let status = std::process::Command::new("icacls")
            .args([path, "/grant", "*S-1-1-0:(R)"])
            .stdout(std::process::Stdio::null())
            .status()?;
        if status.success() {
            Ok(())
        } else {
            Err("icacls failed".into())
        }
    }

    /// Two reads of the random source differ.
    #[test]
    fn random_bytes_are_fresh() -> std::io::Result<()> {
        let mut source = EntropySource::open()?;
        let mut read = [[0_u8; 16]; 2];
        for bytes in &mut read {
            source.fill(bytes)?;
        }
        assert_ne!(read[0], read[1]);
        assert_ne!(read[0], [0; 16]);
        Ok(())
    }
}
