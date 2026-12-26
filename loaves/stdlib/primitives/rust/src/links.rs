//! Second names for a folder and a file that need no privilege: a Windows junction and a hard link.
//!
//! Windows lets an ordinary account create a symbolic link only in developer mode, so a caller that needs a second
//! name for an existing folder makes a junction there. A junction holds an absolute path on a disk of this computer:
//! moving the folder breaks it, and a network folder cannot be its target.

use crate::environment_names::same_environment_name;
use crate::file_status::FileStatus;
use crate::path_spelling::check_new_name;
use std::ffi::OsStr;
use std::io;
use std::path::Path;

/// Create `link` as a junction to the existing folder `target`, and check that it opens that folder.
///
/// `target` may be relative to the working directory; the junction stores it as an absolute path. An existing `link`
/// is refused and left as it is. A junction that cannot be made, or that does not open `target`, is removed again
/// before the error is returned. Only Windows has junctions; other hosts refuse with [`io::ErrorKind::Unsupported`].
pub fn create_junction<T: AsRef<Path>, L: AsRef<Path>>(target: T, link: L) -> io::Result<()> {
    check_new_name(link.as_ref())?;
    host::create_junction(target.as_ref(), link.as_ref())
}

/// Remove the junction `link` and leave its folder and everything in it. Anything that is not a junction is refused
/// with [`io::ErrorKind::InvalidInput`], so a real folder is never removed, and neither is the folder at which a volume
/// is mounted, which Windows marks as it marks a junction. A junction whose folder is gone is removed.
pub fn remove_junction(link: impl AsRef<Path>) -> io::Result<()> {
    host::remove_junction(link.as_ref())
}

/// Create `link` as a second name of the regular file `original`, on the same volume. An existing `link` is refused.
/// Both names are the same file: a write or an attribute set through one is seen through the other.
pub fn create_hard_link<O: AsRef<Path>, L: AsRef<Path>>(original: O, link: L) -> io::Result<()> {
    let original = original.as_ref();
    if !FileStatus::of_path(original, false)?.regular {
        return Err(invalid(format!("{} is not a regular file", original.display())));
    }
    check_new_name(link.as_ref())?;
    std::fs::hard_link(original, link)
}

/// Remove the name `link` when it and `original` are two names of one file, so the contents always keep a name.
/// Anything else, `link` being `original` itself included, is refused with [`io::ErrorKind::InvalidInput`].
pub fn remove_hard_link<L: AsRef<Path>, O: AsRef<Path>>(link: L, original: O) -> io::Result<()> {
    let (link, original) = (link.as_ref(), original.as_ref());
    let kept = FileStatus::of_path(original, false)?;
    let removed = FileStatus::of_path(link, false)?;
    if !removed.regular || !removed.same_file(&kept) || removed.links < 2 || same_name(link, original)? {
        return Err(invalid(format!(
            "{} is not a second name of {}",
            link.display(),
            original.display()
        )));
    }
    std::fs::remove_file(link)
}

/// Whether Windows takes `left` and `right` for one file name: they differ at most in case, by the system's own table.
/// Unicode's rules would also join names that Windows keeps apart, such as `k` and the Kelvin sign.
fn same_file_name(left: &OsStr, right: &OsStr) -> bool {
    same_environment_name(&left.to_string_lossy(), &right.to_string_lossy())
}

/// Whether two paths of one file are the same directory entry: the same folder, and the same name in it. On Windows
/// names that differ only in case are taken as the same entry, the answer that removes nothing. A Windows file can also
/// have a short name, such as `ORIGIN~1.TXT`, in the same entry; the resolved path has the long one.
fn same_name(left: &Path, right: &Path) -> io::Result<bool> {
    let resolved = |path: &Path| {
        if cfg!(windows) {
            std::fs::canonicalize(path)
        } else {
            std::path::absolute(path)
        }
    };
    let (left, right) = (resolved(left)?, resolved(right)?);
    let names = (left.file_name(), right.file_name());
    let same = match names {
        (Some(left), Some(right)) if cfg!(windows) => same_file_name(left, right),
        (left, right) => left == right,
    };
    let (Some(left), Some(right)) = (left.parent(), right.parent()) else {
        return Ok(same);
    };
    Ok(same && FileStatus::of_path(left, true)?.same_file(&FileStatus::of_path(right, true)?))
}

/// The refusal of an argument that is not what the operation works on.
fn invalid(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(not(windows))]
mod host {
    //! Refusals for hosts without junctions, whose folders take a symbolic link from any account.

    use std::io;
    use std::path::Path;

    /// Refuse: there is no junction to create.
    pub(super) fn create_junction(_target: &Path, _link: &Path) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "only Windows has junctions"))
    }

    /// Refuse: there is no junction to remove.
    pub(super) fn remove_junction(_link: &Path) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "only Windows has junctions"))
    }
}

#[cfg(windows)]
pub(crate) mod host {
    //! Write and recognize the mount-point reparse data that makes a folder a junction.

    use super::invalid;
    use crate::file_status::FileStatus;
    use std::ffi::c_void;
    use std::fs::{self, File, OpenOptions};
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::{Component, Path, PathBuf, Prefix};

    const FILE_WRITE_ATTRIBUTES: u32 = 0x100;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FSCTL_SET_REPARSE_POINT: u32 = 0x0009_00A4;
    const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
    /// How the target of a mounted volume starts.
    const VOLUME: &[u8] = br"\\?\Volume{";
    /// `FileAttributeTagInfo` of `FILE_INFO_BY_HANDLE_CLASS`.
    const FILE_ATTRIBUTE_TAG_INFO: i32 = 9;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        /// Send a control code to an open file; here it writes the reparse data of a junction.
        fn DeviceIoControl(
            device: *mut c_void,
            code: u32,
            input: *const c_void,
            input_size: u32,
            output: *mut c_void,
            output_size: u32,
            returned: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
        /// Read one class of facts about an open file; here the attributes and the reparse tag.
        fn GetFileInformationByHandleEx(file: *mut c_void, class: i32, information: *mut c_void, size: u32) -> i32;
    }

    /// Make `link` a new junction to the local folder `target`, and check that it opens that folder; a failed attempt
    /// leaves no folder behind, or names the one that stays.
    pub(super) fn create_junction(target: &Path, link: &Path) -> io::Result<()> {
        let folder = FileStatus::of_path(target, true)?;
        if !folder.directory {
            return Err(invalid(format!("{} is not a folder", target.display())));
        }
        let data = reparse_data(&local_folder(target)?)?;
        fs::create_dir(link)?;
        let made = set_reparse_data(link, &data).and_then(|()| {
            if FileStatus::of_path(link, true)?.same_file(&folder) {
                return Ok(());
            }
            Err(io::Error::other(format!(
                "{} does not open {}",
                link.display(),
                target.display()
            )))
        });
        if let Err(error) = made {
            return match fs::remove_dir(link) {
                Ok(()) => Err(error),
                Err(left) => Err(io::Error::new(
                    error.kind(),
                    format!("{error}; {} stays behind: {left}", link.display()),
                )),
            };
        }
        Ok(())
    }

    /// Whether the link at `path` is the place where a volume is mounted. It has the mark of a junction and differs
    /// only in its target, the volume's name. Removing it takes the volume away from there.
    pub(crate) fn holds_volume(path: &Path) -> io::Result<bool> {
        let target = fs::read_link(path)?;
        Ok(target
            .as_os_str()
            .as_encoded_bytes()
            .get(..VOLUME.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(VOLUME)))
    }

    /// Make `link` look like the place where a volume is mounted that no computer has.
    #[cfg(test)]
    pub(crate) fn mount_no_volume(link: &Path) -> io::Result<()> {
        let volume = Path::new(r"Volume{00000000-0000-0000-0000-000000000000}\");
        fs::create_dir(link)?;
        set_reparse_data(link, &reparse_data(volume)?)
    }

    /// Remove a junction itself, never the folder it leads to; anything that is not a junction is refused.
    pub(super) fn remove_junction(link: &Path) -> io::Result<()> {
        if reparse_tag(&open(link, 0)?)? != IO_REPARSE_TAG_MOUNT_POINT || holds_volume(link)? {
            return Err(invalid(format!("{} is not a junction", link.display())));
        }
        // Windows removes the junction itself here. Were it replaced by a real folder since the check, only an empty
        // one could go.
        fs::remove_dir(link)
    }

    /// Open a folder or a link itself, not what it leads to.
    fn open(path: &Path, access: u32) -> io::Result<File> {
        OpenOptions::new()
            .access_mode(access)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
    }

    /// The absolute path of a folder on a disk of this computer, without a verbatim prefix. A network path is refused
    /// because a junction cannot lead to one.
    pub(super) fn local_folder(target: &Path) -> io::Result<PathBuf> {
        let target = std::path::absolute(target)?;
        let mut components = target.components();
        let disk = match components.next() {
            Some(Component::Prefix(prefix)) => match prefix.kind() {
                Prefix::Disk(disk) | Prefix::VerbatimDisk(disk) => disk,
                _ => return Err(refused(&target)),
            },
            _ => return Err(refused(&target)),
        };
        let mut folder = PathBuf::from(format!("{}:", char::from(disk)));
        folder.push(components.as_path());
        Ok(folder)
    }

    /// The refusal of a target a junction cannot hold.
    fn refused(target: &Path) -> io::Error {
        invalid(format!(
            "a junction cannot lead to {}: it is not on a disk of this computer",
            target.display()
        ))
    }

    /// Build `REPARSE_DATA_BUFFER` for a mount point: the tag, the data length, the offsets and lengths of the two
    /// names in bytes, then the name Windows resolves (`\??\C:\folder`) and the name it shows, each ending in a zero.
    fn reparse_data(folder: &Path) -> io::Result<Vec<u8>> {
        let shown: Vec<u16> = folder.as_os_str().encode_wide().collect();
        let resolved: Vec<u16> = r"\??\".encode_utf16().chain(shown.iter().copied()).collect();
        let size = |units: usize| {
            u16::try_from(units * 2).map_err(|_| invalid(format!("{} is too long for a junction", folder.display())))
        };
        let (resolved_size, shown_size) = (size(resolved.len())?, size(shown.len())?);
        let data_size = size(resolved.len() + shown.len() + 2 + 4)?;
        let mut data = IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes().to_vec();
        for field in [data_size, 0, 0, resolved_size, size(resolved.len() + 1)?, shown_size] {
            data.extend(field.to_le_bytes());
        }
        for unit in resolved.iter().chain(&[0]).chain(&shown).chain(&[0]) {
            data.extend(unit.to_le_bytes());
        }
        Ok(data)
    }

    /// Make the empty folder `link` a junction.
    fn set_reparse_data(link: &Path, data: &[u8]) -> io::Result<()> {
        let folder = open(link, FILE_WRITE_ATTRIBUTES)?;
        let size = u32::try_from(data.len()).map_err(io::Error::other)?;
        let mut returned = 0;
        // SAFETY: the handle is open for the call, `data` holds `size` bytes, and no output buffer is given.
        let set = unsafe {
            DeviceIoControl(
                folder.as_raw_handle(),
                FSCTL_SET_REPARSE_POINT,
                data.as_ptr().cast(),
                size,
                std::ptr::null_mut(),
                0,
                &raw mut returned,
                std::ptr::null_mut(),
            )
        };
        if set == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// The reparse tag of an opened object, 0 when it has none.
    fn reparse_tag(file: &File) -> io::Result<u32> {
        // FILE_ATTRIBUTE_TAG_INFO: the attributes, then the tag.
        let mut information = [0_u32; 2];
        // SAFETY: the handle is open for the call, which writes at most the 8 bytes of the structure.
        let read = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FILE_ATTRIBUTE_TAG_INFO,
                information.as_mut_ptr().cast(),
                8,
            )
        };
        if read == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(information[1])
    }
}

#[cfg(test)]
mod tests {
    use super::{create_hard_link, create_junction, remove_hard_link, remove_junction};
    use incan_stdlib_tempfile::tempdir;
    use std::fs;
    use std::io::ErrorKind;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A hard link shares contents both ways; removing it keeps the original, and an existing name is refused.
    #[test]
    fn a_hard_link_is_a_second_name_and_leaves_the_first() -> TestResult {
        let directory = tempdir()?;
        let (original, link) = (directory.path().join("original"), directory.path().join("link"));
        fs::write(&original, "one")?;
        create_hard_link(&original, &link)?;
        fs::write(&link, "two")?;
        assert_eq!(fs::read(&original)?, b"two");
        let again = create_hard_link(&original, &link).err().ok_or("replaced a file")?;
        assert_eq!(again.kind(), ErrorKind::AlreadyExists);
        remove_hard_link(&link, &original)?;
        assert!(!link.exists());
        assert_eq!(fs::read(&original)?, b"two");
        Ok(())
    }

    /// Nothing is removed for the original itself, an equal copy or a file with one name, and a folder gets no hard
    /// link.
    #[test]
    fn a_hard_link_removal_never_takes_the_last_name() -> TestResult {
        let directory = tempdir()?;
        let at = |name: &str| directory.path().join(name);
        fs::write(at("original"), "x")?;
        fs::write(at("copy"), "x")?;
        create_hard_link(at("original"), at("link"))?;
        for (link, original) in [("original", "original"), ("copy", "original"), ("copy", "copy")] {
            let error = remove_hard_link(at(link), at(original)).err().ok_or("removed a file")?;
            assert_eq!(error.kind(), ErrorKind::InvalidInput);
        }
        assert!(at("original").exists() && at("copy").exists() && at("link").exists());
        let folder = create_hard_link(directory.path(), at("folder"))
            .err()
            .ok_or("linked a folder")?;
        assert_eq!(folder.kind(), ErrorKind::InvalidInput);
        Ok(())
    }

    /// The short name of a file is the file's own entry and is never removed as a second name, while the second name
    /// is.
    #[cfg(windows)]
    #[test]
    fn a_short_name_is_no_second_name() -> TestResult {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};

        #[link(name = "kernel32")]
        unsafe extern "system" {
            /// Write the path with short names, where the volume keeps them, and return its length; 0 on failure.
            fn GetShortPathNameW(path: *const u16, short: *mut u16, size: u32) -> u32;
        }
        let directory = tempdir()?;
        let original = directory.path().join("original long name.txt");
        let link = directory.path().join("second long name.txt");
        fs::write(&original, "x")?;
        create_hard_link(&original, &link)?;
        let path = original.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
        let mut name = [0_u16; 1024];
        // SAFETY: the path is zero-ended, and the buffer is writable for the size given.
        let length = unsafe { GetShortPathNameW(path.as_ptr(), name.as_mut_ptr(), 1024) };
        let name = name.get(..usize::try_from(length)?).ok_or("a long short name")?;
        let short = std::path::PathBuf::from(std::ffi::OsString::from_wide(name));
        if short.file_name() == original.file_name() {
            eprintln!("not tested: this volume keeps no short names");
            return Ok(());
        }
        for (removed, kept) in [(&short, &original), (&original, &short)] {
            let error = remove_hard_link(removed, kept)
                .err()
                .ok_or("removed the file's own entry")?;
            assert_eq!(error.kind(), ErrorKind::InvalidInput);
            assert!(original.exists());
        }
        remove_hard_link(&link, &short)?;
        assert!(!link.exists() && original.exists());
        Ok(())
    }

    /// A host without junctions refuses both calls.
    #[cfg(not(windows))]
    #[test]
    fn junctions_are_refused() -> TestResult {
        let directory = tempdir()?;
        let link = directory.path().join("link");
        let made = create_junction(directory.path(), &link)
            .err()
            .ok_or("made a junction")?;
        assert_eq!(made.kind(), ErrorKind::Unsupported);
        let removed = remove_junction(&link).err().ok_or("removed a junction")?;
        assert_eq!(removed.kind(), ErrorKind::Unsupported);
        Ok(())
    }

    /// A junction shows the folder's contents, is seen as a link, and its removal keeps the folder and its contents.
    #[cfg(windows)]
    #[test]
    fn a_junction_opens_its_folder_and_leaves_it() -> TestResult {
        use crate::file_status::FileStatus;

        let directory = tempdir()?;
        let (folder, link) = (directory.path().join("ordner ü"), directory.path().join("link"));
        fs::create_dir(&folder)?;
        fs::write(folder.join("file"), "x")?;
        create_junction(&folder, &link)?;
        assert_eq!(fs::read(link.join("file"))?, b"x");
        fs::write(link.join("new"), "y")?;
        assert_eq!(fs::read(folder.join("new"))?, b"y");
        let status = FileStatus::of_path(&link, false)?;
        assert!(status.link && !status.directory);
        assert_eq!(fs::read_link(&link)?, std::path::absolute(&folder)?);
        let again = create_junction(&folder, &link).err().ok_or("replaced a junction")?;
        assert_eq!(again.kind(), ErrorKind::AlreadyExists);
        remove_junction(&link)?;
        assert!(!link.exists());
        assert_eq!(fs::read(folder.join("file"))?, b"x");
        Ok(())
    }

    /// Verbatim and long targets work, a target that moved away leaves a junction that can still be removed, and a
    /// recursive removal of the parent does not enter the junction.
    #[cfg(windows)]
    #[test]
    fn a_junction_takes_verbatim_and_long_targets() -> TestResult {
        let directory = tempdir()?;
        let root = directory.path().canonicalize()?;
        let deep = root.join("a".repeat(120)).join("b".repeat(120)).join("c".repeat(60));
        fs::create_dir_all(&deep)?;
        fs::write(deep.join("file"), "x")?;
        let holder = root.join("holder");
        fs::create_dir(&holder)?;
        create_junction(&deep, holder.join("link"))?;
        assert_eq!(fs::read(holder.join("link").join("file"))?, b"x");
        fs::remove_dir_all(&holder)?;
        assert_eq!(fs::read(deep.join("file"))?, b"x");

        let (folder, link) = (root.join("folder"), root.join("link"));
        fs::create_dir(&folder)?;
        create_junction(&folder, &link)?;
        fs::rename(&folder, root.join("moved"))?;
        assert!(fs::read_dir(&link).is_err());
        remove_junction(&link)?;
        assert!(fs::symlink_metadata(&link).is_err());
        Ok(())
    }

    /// A file, a missing folder and a network path are refused as targets without leaving a folder; a real folder and
    /// a file are never removed as junctions.
    #[cfg(windows)]
    #[test]
    fn a_junction_refuses_what_it_cannot_lead_to() -> TestResult {
        let directory = tempdir()?;
        let (file, folder, link) = (
            directory.path().join("file"),
            directory.path().join("folder"),
            directory.path().join("link"),
        );
        fs::write(&file, "x")?;
        fs::create_dir(&folder)?;
        let on_file = create_junction(&file, &link).err().ok_or("linked a file")?;
        assert_eq!(on_file.kind(), ErrorKind::InvalidInput);
        let missing = create_junction(directory.path().join("absent"), &link)
            .err()
            .ok_or("linked nothing")?;
        assert_eq!(missing.kind(), ErrorKind::NotFound);
        let network = super::host::local_folder(std::path::Path::new(r"\\server\share\folder")).err();
        assert_eq!(network.map(|error| error.kind()), Some(ErrorKind::InvalidInput));
        assert!(!link.exists());
        for kept in [&folder, &file] {
            let error = remove_junction(kept).err().ok_or("removed a real entry")?;
            assert_eq!(error.kind(), ErrorKind::InvalidInput);
            assert!(kept.exists());
        }
        let mount = directory.path().join("mount");
        super::host::mount_no_volume(&mount)?;
        let error = remove_junction(&mount).err().ok_or("removed a mounted volume")?;
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
        assert!(fs::symlink_metadata(&mount).is_ok());
        Ok(())
    }

    /// Two names that differ in the way Windows itself compares names are two names, also where Unicode has one small
    /// letter for both: the Kelvin sign and `k`.
    #[cfg(windows)]
    #[test]
    fn a_name_is_compared_as_the_host_compares_it() -> TestResult {
        let directory = tempdir()?;
        let (original, link) = (directory.path().join("k"), directory.path().join("\u{212a}"));
        fs::write(&original, "x")?;
        create_hard_link(&original, &link)?;
        remove_hard_link(&link, &original)?;
        assert_eq!(fs::read_dir(directory.path())?.count(), 1);
        assert_eq!(fs::read(&original)?, b"x");
        Ok(())
    }
}
