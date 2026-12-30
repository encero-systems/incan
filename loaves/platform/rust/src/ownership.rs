//! Who owns a file or serves a connection, and what only that owner may reach.
//!
//! An owner is an opaque text that is compared, never read: the user id on Unix, the account's security identifier on
//! Windows, which has no user numbers. What concerns files alone lives in the standard primitives and is passed on
//! here.

#[cfg(unix)]
use std::fs::File;
use std::io;

pub use incan_std_primitives::ownership::{
    EntryStatus, create_private, create_private_folder, entry_status, only_owner_opens, only_owner_reaches, path_owner,
    private_directory_permissions, refuse_writes, restrict_to_owner, temporary_entries_stable,
};

use crate::LocalStream;
#[cfg(windows)]
use crate::windows_ownership as host;

/// The user of the process at the other end of a connection, as the system reports it.
pub fn peer_owner(stream: &LocalStream) -> io::Result<String> {
    host::peer_owner(stream)
}

/// The user this process runs as, read as a peer's owner is: the effective user id on Unix, the token's user on
/// Windows, which is the account itself even when the process runs elevated.
pub fn own_owner() -> io::Result<String> {
    host::own_owner()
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

/// The Unix side: numbers of users.
#[cfg(unix)]
mod host {
    use std::io;

    use crate::LocalStream;

    /// This process's effective user id.
    pub(super) fn own_owner() -> io::Result<String> {
        // SAFETY: the call takes nothing and cannot fail.
        Ok(unsafe { libc::geteuid() }.to_string())
    }

    /// The effective user id the kernel recorded for the peer.
    pub(super) fn peer_owner(stream: &LocalStream) -> io::Result<String> {
        crate::process_boundary::peer_uid(stream).map(|user| user.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        EntropySource, entry_status, only_owner_reaches, own_owner, path_owner, peer_owner, restrict_to_owner,
    };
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

    /// A socket's entry gives its identity and its owner in one observation. A link put in its place is seen as a
    /// link, and the owner read is the link's own, never its target's: the target here is a folder another user owns.
    #[test]
    fn an_entry_is_observed_with_its_owner_and_a_link_is_never_followed() -> Result<(), Box<dyn std::error::Error>> {
        let folder = std::env::temp_dir().join(format!("incan-entry-{}", std::process::id()));
        std::fs::create_dir_all(&folder)?;
        let result = entry_cases(&folder);
        std::fs::remove_dir_all(&folder)?;
        result
    }

    /// The assertions of the test above, over a folder it removes afterwards.
    fn entry_cases(folder: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
        let text = |path: &std::path::Path| path.to_str().map(str::to_owned).ok_or("not Unicode");
        let own = path_owner(&text(folder)?)?;
        let socket = folder.join("s");
        let _listener = LocalListener::bind(text(&socket)?.as_str())?;
        let entry = entry_status(&text(&socket)?)?;
        assert!(!entry.status.link, "a socket file reads as a link");
        assert_eq!(entry.owner, own);
        let followed_not = incan_std_primitives::file_status::FileStatus::of_path(&socket, false)?;
        assert!(entry.status.same_file(&followed_not));
        // Windows refuses to open a socket file and to follow it; its status is then the file's own.
        let followed = incan_std_primitives::file_status::FileStatus::of_path(&socket, true)?;
        assert!(followed.same_file(&followed_not) && !followed.link);
        // A folder of another user: root's on Unix, the system's on Windows.
        let foreign = if cfg!(windows) {
            std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_owned())
        } else {
            "/".to_owned()
        };
        let foreign_owner = path_owner(&foreign)?;
        let link = folder.join("l");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&foreign, &link)?;
        // A junction needs no privilege, which a symbolic link does on Windows.
        #[cfg(windows)]
        assert!(
            std::process::Command::new("cmd")
                .args(["/d", "/c", "mklink", "/J"])
                .arg(&link)
                .arg(&foreign)
                .stdout(std::process::Stdio::null())
                .status()?
                .success()
        );
        let linked = entry_status(&text(&link)?)?;
        assert!(linked.status.link, "a link was followed");
        assert_eq!(linked.owner, own, "the link's owner is the user who made it");
        if foreign_owner != own {
            assert_ne!(linked.owner, foreign_owner, "the target's owner was read");
        }
        assert!(entry_status(&text(&folder.join("missing"))?).is_err());
        Ok(())
    }

    /// This process and the peers it connects to itself have one owner, which also owns what it creates.
    #[test]
    fn this_process_owns_what_it_connects_and_creates() -> Result<(), Box<dyn std::error::Error>> {
        let (near, _far) = LocalStream::pair()?;
        assert_eq!(own_owner()?, peer_owner(&near)?);
        let path = std::env::temp_dir().join(format!("incan-own-{}", std::process::id()));
        std::fs::write(&path, "")?;
        let owner = path_owner(path.to_str().ok_or("the temporary folder is not Unicode")?);
        std::fs::remove_file(&path)?;
        assert_eq!(owner?, own_owner()?);
        Ok(())
    }
}
