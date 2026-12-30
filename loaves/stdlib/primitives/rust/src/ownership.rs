//! Who owns a file or folder, and what only that owner may reach.
//!
//! An owner is an opaque text that is compared, never read: the user id on Unix, the account's security identifier on
//! Windows, which has no user numbers.

use std::fs::File;
use std::io;
use std::path::Path;

use crate::file_status::FileStatus;

#[cfg(windows)]
mod windows;

#[cfg(windows)]
use windows as host;
#[cfg(windows)]
pub use windows::{entry_and_place, private_command, process_owner, take_over_from, would_take_over_from};

/// Create a new directory that only this user can reach from its creating call. An existing name is refused.
/// Unix creates mode 0700 subject to umask; Windows supplies the private access list to CreateDirectoryW.
pub fn create_private_folder(path: &str) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        crate::path_spelling::check_new_name(path.as_ref())?;
        std::fs::DirBuilder::new().mode(0o700).create(path)
    }
    #[cfg(windows)]
    {
        windows::create_private_folder(path)
    }
}

/// Whether an observed directory has the private scratch access contract. Unix requires exactly mode 0700 from the
/// caller's entry observation; Windows reads the access list, since its status mode is an attribute word.
pub fn private_directory_permissions(path: &str, observed_mode: i64) -> io::Result<bool> {
    #[cfg(unix)]
    {
        let _ = path;
        Ok(observed_mode & 0o7777 == 0o700)
    }
    #[cfg(windows)]
    {
        let _ = observed_mode;
        only_owner_reaches(path)
    }
}

/// Whether another user can replace entries in this temporary directory, independently of their own access lists.
/// Unix sticky directories protect their entries; Windows asks the directory's effective replacement rights.
pub fn temporary_entries_stable(path: &str) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path)?.permissions().mode();
        Ok(mode & 0o022 == 0 || mode & 0o1000 != 0)
    }
    #[cfg(windows)]
    {
        Ok(others_who_may_replace(path)?.is_empty())
    }
}

/// The owner of the file or folder at `path`, following a link.
pub fn path_owner(path: &str) -> io::Result<String> {
    host::path_owner(path)
}

/// What the entry at `path` is and who owns it, both from one observation of the entry itself.
#[derive(Clone, Debug)]
pub struct EntryStatus {
    /// The entry's identity and kind. A link is observed as a link, never through to its target.
    pub status: FileStatus,
    /// The entry's owner, read as [`path_owner`] reads one.
    pub owner: String,
    /// The entry's group, by its number, from the same observation: whose members its group write bit lets in.
    #[cfg(unix)]
    pub group: String,
}

/// Observe the entry at `path` without following a link: its status and its owner come from the same observation, so
/// a link put in its place is seen as a link and its target's owner is never read. Unix reads one `lstat`; Windows
/// opens the entry itself and reads both from that handle.
pub fn entry_status(path: &str) -> io::Result<EntryStatus> {
    host::entry_status(path)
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

/// Who else may change the file or folder at `path`, add to it, remove from it, or decide who may: empty where only
/// this process's user can. A link is followed. The owner is not looked at; [`path_owner`] tells who it is.
///
/// It is a weaker question than [`only_owner_reaches`]: reading does not count, and neither do the accounts that can
/// always take access. On Unix the answer holds `group` and `others` where their write bit is set. On Windows it holds
/// the accounts, other than the system, its installer service and the administrators, that the access list gives a
/// right to change the path or what is created in it; a missing list lets everyone in. An entry for another account
/// counts even where a refusal takes some of its rights away.
pub fn others_who_may_change(path: &str) -> io::Result<Vec<String>> {
    host::others_who_may_change(path)
}

/// Who else may remove or rename what the folder at `path` holds, whatever that allows itself. It is a narrower
/// question than [`others_who_may_change`], for a folder that must let everyone add to it, as a drive's root does: an
/// account that may only add to the folder is not in the answer.
#[cfg(windows)]
pub fn others_who_may_replace(path: &str) -> io::Result<Vec<String>> {
    host::others_who_may_replace(path)
}

/// Create the file at `path`, open for reading and writing, and let only its owner reach it from its first moment.
///
/// A path that holds anything already is refused. Unix gives the file mode 0600. Windows creates it with one access
/// entry, for the user, whatever the folder would pass on. On a file system that keeps no such rights the file is
/// removed again and the call fails.
pub fn create_private(path: &str) -> io::Result<File> {
    crate::path_spelling::check_new_name(path.as_ref())?;
    let file = host::create_private(path)?;
    match only_owner_opens(&file) {
        Ok(true) => Ok(file),
        kept => {
            drop(file);
            std::fs::remove_file(path)?;
            Err(kept.err().unwrap_or_else(|| {
                io::Error::new(
                    io::ErrorKind::Unsupported,
                    format!("the file system does not keep {path} private"),
                )
            }))
        }
    }
}

/// Make the folder at `path` refuse writes, or take the refusal back. A link is followed.
///
/// On Unix this clears every write bit; taking the refusal back gives the owner its write bit again and the group and
/// others none, so a folder only its owner could write to is as it was. On Windows a read-only mark protects nothing in
/// a folder, so this adds one entry to the folder's access list that denies this process's user to create a file or
/// folder in it, to delete through the folder's own right, and to change its attributes. `false` removes exactly that
/// entry, and does nothing where it is missing; `true` twice leaves one entry. A volume without access lists is
/// [`io::ErrorKind::Unsupported`].
///
/// It is no protection from the user: the folder's owner can take the entry back. The entry covers this folder alone.
/// Files in it can still be read, and also written or deleted where their own access lists allow it, and folders below
/// it still take new files. By the rules of Windows the entry stops an elevated process of the same user too, since it
/// names the user and is read first; a process that opens with an enabled restore privilege is not stopped.
pub fn refuse_writes(path: &Path, refused: bool) -> io::Result<()> {
    host::refuse_writes(path, refused)
}

/// Whether only its owner can reach the open `file`. It judges the file itself, so no other file can take its name
/// between this check and a read. The file must be open for reading.
pub fn only_owner_opens(file: &File) -> io::Result<bool> {
    host::only_owner_opens(file)
}

/// The Unix side: numbers of users, and permission bits.
#[cfg(unix)]
mod host {
    use std::fs::{File, OpenOptions, Permissions};
    use std::io;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
    use std::path::Path;

    /// The rights of the group and of others.
    const SHARED: u32 = 0o077;
    /// The write bits of the owner, the group and others.
    const WRITE_BITS: u32 = 0o222;
    /// The owner's write bit.
    const OWNER_WRITE: u32 = 0o200;

    /// The user id that owns the path.
    pub(super) fn path_owner(path: &str) -> io::Result<String> {
        Ok(std::fs::metadata(path)?.uid().to_string())
    }

    /// The entry's status and owner from one `lstat`, propagating an invalid recorded birth time instead of inventing
    /// an id-only observation.
    pub(super) fn entry_status(path: &str) -> io::Result<super::EntryStatus> {
        let info = std::fs::symlink_metadata(path)?;
        Ok(super::EntryStatus {
            status: super::FileStatus::of_metadata(&info)?,
            owner: info.uid().to_string(),
            group: info.gid().to_string(),
        })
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

    /// The group and others, each where its write bit is set.
    pub(super) fn others_who_may_change(path: &str) -> io::Result<Vec<String>> {
        let mode = std::fs::metadata(path)?.permissions().mode();
        let may = [(0o020, "group"), (0o002, "others")];
        Ok(may
            .into_iter()
            .filter(|(bit, _)| mode & bit != 0)
            .map(|(_, who)| who.to_owned())
            .collect())
    }

    /// Clear every write bit, or give the owner its write bit back. `Permissions::set_readonly(false)` would set all
    /// three, so taking a refusal back would let the group and others write where they could not before.
    pub(super) fn refuse_writes(path: &Path, refused: bool) -> io::Result<()> {
        let mode = std::fs::metadata(path)?.permissions().mode();
        let mode = if refused {
            mode & !WRITE_BITS
        } else {
            mode | OWNER_WRITE
        };
        std::fs::set_permissions(path, Permissions::from_mode(mode))
    }

    /// Create a file with mode 0600, which the process's mask can only narrow.
    pub(super) fn create_private(path: &str) -> io::Result<File> {
        OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
    }

    /// Whether the group and others have no right to the open file.
    pub(super) fn only_owner_opens(file: &File) -> io::Result<bool> {
        Ok(file.metadata()?.permissions().mode() & SHARED == 0)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        create_private, only_owner_opens, only_owner_reaches, others_who_may_change, path_owner, refuse_writes,
        restrict_to_owner,
    };
    use incan_stdlib_tempfile::tempdir;
    use std::fs;
    use std::io::Write;

    /// A refusing folder takes no new file or folder while its files stay readable; afterwards its access list is what
    /// it was, whatever kind of list it has.
    #[cfg(windows)]
    #[test]
    fn a_folder_refuses_writes_and_takes_them_again() -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempdir()?;
        // One list from the parent folder, one of the folder's own, and one under a path of more than 260 characters.
        let (plain, own) = (directory.path().join("plain"), directory.path().join("own"));
        let deep = directory.path().join("a".repeat(130)).join("b".repeat(130));
        for folder in [&plain, &own, &deep] {
            fs::create_dir_all(fs::canonicalize(directory.path())?.join(folder.strip_prefix(directory.path())?))?;
        }
        restrict_to_owner(own.to_str().ok_or("not Unicode")?)?;
        for folder in [plain, own, deep] {
            let text = folder.to_str().ok_or("not Unicode")?;
            fs::write(folder.join("file"), "x")?;
            fs::create_dir(folder.join("sub"))?;
            let (before, inside) = (
                super::windows::access_list(text)?,
                super::windows::access_list(folder.join("file").to_str().ok_or("not Unicode")?)?,
            );
            refuse_writes(&folder, false)?;
            assert_eq!(super::windows::access_list(text)?, before);
            refuse_writes(&folder, true)?;
            refuse_writes(&folder, true)?;
            let refusing = super::windows::access_list(text)?;
            assert_eq!(refusing.matches("(D;").count(), before.matches("(D;").count() + 1);
            for refused in [fs::write(folder.join("new"), "x"), fs::create_dir(folder.join("newer"))] {
                assert_eq!(
                    refused.err().map(|error| error.kind()),
                    Some(std::io::ErrorKind::PermissionDenied)
                );
            }
            assert_eq!(fs::read(folder.join("file"))?, b"x");
            assert_eq!(fs::read_dir(&folder)?.count(), 2);
            assert_eq!(
                super::windows::access_list(folder.join("file").to_str().ok_or("not Unicode")?)?,
                inside
            );
            refuse_writes(&folder, false)?;
            assert_eq!(super::windows::access_list(text)?, before);
            fs::write(folder.join("new"), "x")?;
        }
        Ok(())
    }

    /// The write bits go and come back, and afterwards the folder's mode is what it was: taking the refusal back gives
    /// the group and others no write right they did not have.
    #[cfg(unix)]
    #[test]
    fn a_folder_refuses_writes_and_takes_them_again() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempdir()?;
        for before in [0o700, 0o755] {
            fs::set_permissions(directory.path(), fs::Permissions::from_mode(before))?;
            refuse_writes(directory.path(), true)?;
            assert!(fs::metadata(directory.path())?.permissions().readonly());
            refuse_writes(directory.path(), false)?;
            assert!(!fs::metadata(directory.path())?.permissions().readonly());
            assert_eq!(fs::metadata(directory.path())?.permissions().mode() & 0o777, before);
        }
        Ok(())
    }

    /// A folder that others could reach is the owner's alone afterwards, with what is created in it.
    #[test]
    fn a_restricted_folder_is_its_owners_alone() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempdir()?;
        let private = root.path().join("created private");
        let private_name = private.to_str().ok_or("not Unicode")?;
        super::create_private_folder(private_name)?;
        assert!(only_owner_reaches(private_name)?);
        assert!(super::create_private_folder(private_name).is_err());
        assert!(super::temporary_entries_stable(private_name)?);
        let status = super::entry_status(private_name)?;
        assert!(super::private_directory_permissions(private_name, status.status.mode)?);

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

    /// A link to a folder stands for that folder: the folder is judged and made private, with what is created in it,
    /// and a link that leads nowhere is an error.
    #[test]
    fn a_link_stands_for_the_folder_it_leads_to() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempdir()?;
        let (folder, link) = (root.path().join("folder"), root.path().join("link"));
        fs::create_dir(&folder)?;
        let (target, name) = (
            folder.to_str().ok_or("not Unicode")?,
            link.to_str().ok_or("not Unicode")?,
        );
        open_to_others(target)?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(&folder, &link)?;
        // A junction needs no privilege, which a symbolic link does on Windows.
        #[cfg(windows)]
        assert!(
            std::process::Command::new("cmd")
                .args(["/d", "/c", "mklink", "/J"])
                .args([&link, &folder])
                .stdout(std::process::Stdio::null())
                .status()?
                .success()
        );
        assert!(!only_owner_reaches(name)?, "the link was judged in place of the folder");
        restrict_to_owner(name)?;
        assert!(only_owner_reaches(name)? && only_owner_reaches(target)?);
        let inner = folder.join("inner");
        fs::create_dir(&inner)?;
        assert_private(target, &inner)?;
        fs::remove_dir(&inner)?;
        fs::remove_dir(&folder)?;
        assert!(path_owner(name).is_err() && only_owner_reaches(name).is_err());
        assert!(restrict_to_owner(name).is_err());
        Ok(())
    }

    /// Others who may read a folder cannot change it, others who may write it are named, and restricting it ends that.
    #[test]
    fn who_else_may_change_a_folder_is_named() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempdir()?;
        let folder = root.path().join("folder");
        fs::create_dir(&folder)?;
        let name = folder.to_str().ok_or("not Unicode")?;
        restrict_to_owner(name)?;
        assert!(others_who_may_change(name)?.is_empty());
        open_to_others(name)?;
        assert!(!only_owner_reaches(name)? && others_who_may_change(name)?.is_empty());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            for (mode, who) in [
                (0o770, &["group"][..]),
                (0o757, &["others"]),
                (0o777, &["group", "others"]),
            ] {
                fs::set_permissions(&folder, fs::Permissions::from_mode(mode))?;
                assert_eq!(others_who_may_change(name)?, who);
            }
        }
        #[cfg(windows)]
        {
            let granted = std::process::Command::new("icacls")
                .args([name, "/grant", "*S-1-1-0:(OI)(CI)M"])
                .output()?;
            assert!(granted.status.success());
            assert_eq!(others_who_may_change(name)?, ["S-1-1-0"]);
        }
        restrict_to_owner(name)?;
        assert!(others_who_may_change(name)?.is_empty());
        assert!(others_who_may_change(&format!("{name}/missing")).is_err());
        Ok(())
    }

    /// A private file is its owner's alone in a folder that others reach, and never takes the place of another file.
    #[test]
    fn a_private_file_is_its_owners_alone_from_the_start() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempdir()?;
        let folder = root.path().join("shared é");
        fs::create_dir(&folder)?;
        open_to_others(folder.to_str().ok_or("the folder's name is not Unicode")?)?;
        let path = folder.join("note");
        let name = path.to_str().ok_or("the file's name is not Unicode")?;

        let mut file = create_private(name)?;
        file.write_all(b"kept")?;
        assert!(only_owner_opens(&file)?);
        assert!(only_owner_reaches(name)?);
        assert_eq!(fs::read_to_string(&path)?, "kept");
        let taken = create_private(name).err().ok_or("a file was replaced")?;
        assert_eq!(taken.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&path)?, "kept");

        let shared = folder.join("shared");
        fs::write(&shared, "seen")?;
        assert!(!only_owner_opens(&fs::File::open(&shared)?)?);
        #[cfg(windows)]
        assert_eq!(
            super::windows::access_list(name)?,
            format!("D:P(A;;FA;;;{})", path_owner(name)?)
        );
        Ok(())
    }

    /// A path longer than Windows takes in its short form works as it does for the standard library's file calls.
    #[test]
    fn a_long_path_is_judged_like_a_short_one() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempdir()?;
        let folder = root.path().join("a".repeat(120)).join("b".repeat(120));
        fs::create_dir_all(&folder)?;
        let name = folder.to_str().ok_or("the folder's name is not Unicode")?;
        restrict_to_owner(name)?;
        assert!(only_owner_reaches(name)?);

        let path = folder.join("note");
        let name = path.to_str().ok_or("the file's name is not Unicode")?;
        assert!(only_owner_opens(&create_private(name)?)?);
        assert!(only_owner_reaches(name)?);
        assert_eq!(
            path_owner(name)?,
            path_owner(root.path().to_str().ok_or("not Unicode")?)?
        );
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

    /// The refusal covers the folder alone: its files can still be written and removed and its folders still take
    /// files, while its own times and entries stay; asked for twice it is taken back once.
    #[cfg(windows)]
    #[test]
    fn a_refusal_covers_the_folder_alone() -> Result<(), Box<dyn std::error::Error>> {
        let root = incan_stdlib_tempfile::tempdir()?;
        let folder = root.path().join("folder");
        std::fs::create_dir_all(folder.join("below"))?;
        std::fs::write(folder.join("file"), "a")?;
        std::fs::write(root.path().join("outside"), "")?;
        super::refuse_writes(&folder, true)?;
        super::refuse_writes(&folder, true)?;
        let name = folder.to_str().ok_or("not Unicode")?;
        assert!(std::fs::rename(root.path().join("outside"), folder.join("outside")).is_err());
        assert!(crate::filesystem::open_to_set_times(name).is_err());
        std::fs::write(folder.join("file"), "b")?;
        std::fs::remove_file(folder.join("file"))?;
        std::fs::write(folder.join("below").join("new"), "")?;
        super::refuse_writes(&folder, false)?;
        std::fs::write(folder.join("new"), "")?;
        Ok(())
    }

    /// An entry is observed with its place: where its path says, or in the folder that a junction on the path leads to.
    /// A link is told as a link. A file that another handle shares with nobody can be observed all the same.
    #[cfg(windows)]
    #[test]
    fn an_entry_is_observed_where_it_lies() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::windows::fs::OpenOptionsExt;

        let root = incan_stdlib_tempfile::tempdir()?;
        let base = crate::path_spelling::canonical_path(root.path().to_str().ok_or("not Unicode")?)?;
        let (file, through) = (format!(r"{base}\real\file"), format!(r"{base}\link\file"));
        std::fs::create_dir(format!(r"{base}\real"))?;
        let _held = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .open(&file)?;
        crate::links::create_junction(format!(r"{base}\real"), format!(r"{base}\link"))?;
        let (direct, place) = super::entry_and_place(&file)?;
        assert!(direct.status.regular && place.is_none(), "{place:?}");
        assert_eq!(direct.owner, super::path_owner(&file)?);
        let (reached, place) = super::entry_and_place(&through)?;
        assert!(reached.status.same_file(&direct.status));
        let place = place.ok_or("the junction does not show")?;
        assert_eq!(place.as_os_str().to_string_lossy().to_lowercase(), file.to_lowercase());
        assert!(super::entry_status(&format!(r"{base}\link"))?.status.link);
        Ok(())
    }

    /// A process that this one starts runs as the same account, which owns what this one creates.
    #[cfg(windows)]
    #[test]
    fn a_started_process_has_this_user() -> Result<(), Box<dyn std::error::Error>> {
        let mut child = std::process::Command::new("cmd")
            .args(["/d", "/c", "pause"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()?;
        let owner = super::process_owner(&child);
        child.kill()?;
        child.wait()?;
        let root = incan_stdlib_tempfile::tempdir()?;
        let folder = root.path().join("private");
        let name = folder.to_str().ok_or("not Unicode")?;
        super::create_private_folder(name)?;
        assert_eq!(owner?, super::path_owner(name)?);
        Ok(())
    }
}
