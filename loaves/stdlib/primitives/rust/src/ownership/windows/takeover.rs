//! Taking a folder over from the group of administrators, which owns what an elevated process creates.
//!
//! The owner shows who made a folder and not who has written into it since, so a folder that another account may change
//! is never taken over: that account could have put a program there for an elevated process to run.

use super::changers::changers;
use super::{
    BACKUP_SEMANTICS, FILE_OBJECT, GetCurrentProcess, OPEN_REPARSE_POINT, OWNER, READ_ATTRIBUTES, READ_CONTROL,
    TOKEN_USER, account, check_code, descriptor, identifier, open_security, owner_in, path_owner, wide_path,
};
use crate::file_status::FileStatus;
use std::ffi::{OsString, c_void};
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, RawHandle};
use std::path::{Path, PathBuf};

/// `WRITE_OWNER`: the right to name another owner.
const WRITE_OWNER: u32 = 0x8_0000;
/// The most UTF-16 units a Windows path takes.
const PATH_UNITS: u32 = 32_768;

#[link(name = "kernel32")]
unsafe extern "system" {
    /// Write the path of an open file as the system resolved it, and return its length; 0 on failure.
    fn GetFinalPathNameByHandleW(file: RawHandle, path: *mut u16, size: u32, form: u32) -> u32;
    /// Write a path with the long form of each name, links left as they are, and return its length; 0 on failure.
    fn GetLongPathNameW(path: *const u16, long: *mut u16, size: u32) -> u32;
}

#[link(name = "advapi32")]
unsafe extern "system" {
    /// Set the parts of an open object's security that `parts` names; the error code, or zero.
    fn SetSecurityInfo(
        object: RawHandle,
        kind: u32,
        parts: u32,
        owner: *const c_void,
        group: *const c_void,
        access: *const c_void,
        audit: *const c_void,
    ) -> u32;
}

/// Make this process's user the owner of the folder `path` in place of `owner`, and say whether that was done. The
/// access list stays as it is, and so does everything in the folder. `owner` is the group of administrators; a test,
/// which cannot give a folder to that group, names the owner that its folder has.
///
/// The folder is left alone, with the answer `false`, unless all of this holds: this process has the right to name
/// another owner, `owner` owns the folder, no account but the user, the system and the administrators may change it,
/// and it is not the root of a drive. Nor is it taken over where any part of `path`, as it is written, is a junction, a
/// symbolic link or a drive that stands for a folder or a share: the caller passes the path as its user wrote it, since
/// a resolved one no longer shows how it was reached. The process need not run elevated: a folder that an elevated one
/// of the same user left in the user's profile gives the user that right. Everything is read, and the owner is set,
/// through one open handle, so nothing can be put in the folder's place in between. A caller refuses a folder that is
/// not taken over, for whatever reason.
pub fn take_over_from(path: &str, owner: &str) -> io::Result<bool> {
    let Some((folder, user)) = examined(path, owner)? else {
        return Ok(false);
    };
    let owned = descriptor(&format!("O:{user}"))?;
    // SAFETY: the handle is open with the right to name an owner, which lies inside `owned` and lives for the call.
    check_code(unsafe {
        SetSecurityInfo(
            folder.as_raw_handle(),
            FILE_OBJECT,
            OWNER,
            owner_in(&owned)?,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
        )
    })?;
    Ok(identifier(owner_in(&open_security(&folder)?)?)? == user)
}

/// Whether [`take_over_from`] would take the folder over, by the same conditions. Nothing is changed.
pub fn would_take_over_from(path: &str, owner: &str) -> io::Result<bool> {
    Ok(examined(path, owner)?.is_some())
}

/// The folder `path`, open with the right to name another owner, and this process's user, where every condition of
/// [`take_over_from`] holds.
fn examined(path: &str, owner: &str) -> io::Result<Option<(File, String)>> {
    if path_owner(path)? != owner {
        return Ok(None);
    }
    let named = long_path(path)?;
    if named.parent().is_none() {
        return Ok(None);
    }
    let opened = OpenOptions::new()
        .access_mode(READ_CONTROL | READ_ATTRIBUTES | WRITE_OWNER)
        .custom_flags(BACKUP_SEMANTICS | OPEN_REPARSE_POINT)
        .open(path);
    let folder = match opened {
        // The folder does not give this process the right to name another owner.
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => return Ok(None),
        opened => opened?,
    };
    // A link as the last part is open itself; one before it, and a drive that stands for a folder, show as another path
    // of the open folder.
    let direct = FileStatus::of_file(&folder)?.directory && same_text(&named, &resolved_path(&folder)?);
    // SAFETY: the call returns a constant that stands for this process.
    let user = account(unsafe { GetCurrentProcess() }, TOKEN_USER)?;
    let security = open_security(&folder)?;
    let kept = !direct || identifier(owner_in(&security)?)? != owner || !changers(&security, &user)?.is_empty();
    Ok((!kept).then_some((folder, user)))
}

/// The absolute form of `path` with the long form of each short name, and links left as they are.
fn long_path(path: &str) -> io::Result<PathBuf> {
    let full = std::path::absolute(path)?;
    let full = full
        .to_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "a path is not Unicode"))?;
    let name = wide_path(full)?;
    // SAFETY: the name is zero-ended, and the buffer is writable for the size given.
    path_from(|buffer, size| unsafe { GetLongPathNameW(name.as_ptr(), buffer, size) })
}

/// The path of an open folder, with every link before it resolved.
fn resolved_path(folder: &File) -> io::Result<PathBuf> {
    // SAFETY: the handle is open, the buffer is writable for the size given, and 0 asks for the usual form.
    path_from(|buffer, size| unsafe { GetFinalPathNameByHandleW(folder.as_raw_handle(), buffer, size, 0) })
}

/// The path that `call` writes, without the prefix of the verbatim form. `call` returns the length it wrote, or 0.
fn path_from(call: impl FnOnce(*mut u16, u32) -> u32) -> io::Result<PathBuf> {
    let mut buffer = vec![0_u16; PATH_UNITS as usize];
    let length = call(buffer.as_mut_ptr(), PATH_UNITS);
    if length == 0 {
        return Err(io::Error::last_os_error());
    }
    let path = usize::try_from(length)
        .ok()
        .and_then(|length| buffer.get(..length))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "a path is too long"))?;
    let path = OsString::from_wide(path)
        .into_string()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "a path is not Unicode"))?;
    Ok(without_prefix(&path))
}

/// A path without the prefix of the verbatim form.
fn without_prefix(path: &str) -> PathBuf {
    match (path.strip_prefix(r"\\?\UNC\"), path.strip_prefix(r"\\?\")) {
        (Some(share), _) => PathBuf::from(format!(r"\\{share}")),
        (_, Some(plain)) => PathBuf::from(plain),
        _ => PathBuf::from(path),
    }
}

/// Where the open entry `file` lies when that is another place than `path`, a full path without links, says.
pub(super) fn another_place(file: &File, path: &str) -> io::Result<Option<PathBuf>> {
    let found = resolved_path(file)?;
    Ok((!same_text(&without_prefix(path), &found)).then_some(found))
}

/// Whether two paths are one but for the case of their letters and a separator at the end. Another spelling that names
/// the same folder counts as another path, which takes nothing over.
fn same_text(left: &Path, right: &Path) -> bool {
    let text = |path: &Path| path.to_string_lossy().trim_end_matches('\\').to_lowercase();
    text(left) == text(right)
}

#[cfg(test)]
mod tests {
    use super::super::{ADMINISTRATORS, access_list, path_owner, restrict_to_owner};
    use super::{long_path, take_over_from, would_take_over_from};
    use std::os::windows::process::CommandExt;
    use std::path::Path;
    use std::process::Command;

    /// What a fallible test returns.
    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Give an account a right on a folder.
    fn grant(folder: &Path, entry: &str) -> TestResult {
        let granted = Command::new("icacls").arg(folder).args(["/grant", entry]).output()?;
        assert!(granted.status.success());
        Ok(())
    }

    /// A folder is taken over only from the owner asked about, and only where nobody else may change it. Its list and
    /// what it holds stay as they are.
    #[test]
    fn a_folder_that_others_may_change_is_not_taken_over() -> TestResult {
        let root = incan_stdlib_tempfile::tempdir()?;
        let folder = root.path().join("folder with a long name");
        std::fs::create_dir(&folder)?;
        std::fs::write(folder.join("file"), "x")?;
        let (name, file) = (folder.to_str().ok_or("not Unicode")?, folder.join("file"));
        let file = file.to_str().ok_or("not Unicode")?;
        restrict_to_owner(name)?;
        grant(&folder, "*S-1-5-18:(OI)(CI)F")?;
        grant(&folder, "*S-1-5-32-545:(OI)(CI)RX")?;
        let own = path_owner(name)?;
        let lists = (access_list(name)?, access_list(file)?);
        assert!(take_over_from(name, &own)?);
        assert!(!take_over_from(name, "S-1-5-21-1-2-3-1001")?);
        assert!(!take_over_from(name, ADMINISTRATORS)?);
        assert!(!take_over_from(file, &own)?);
        assert!(take_over_from(
            &format!("{}/", name.to_uppercase().replace('\\', "/")),
            &own
        )?);
        assert_eq!((access_list(name)?, access_list(file)?), lists);
        assert_eq!(path_owner(name)?, own);

        // A folder that has its whole list from its parent, as a restored one has, keeps it.
        let inner = folder.join("inner");
        std::fs::create_dir(&inner)?;
        let inner = inner.to_str().ok_or("not Unicode")?;
        let list = access_list(inner)?;
        assert!(list.contains("ID;"), "{list}");
        assert!(take_over_from(inner, &own)?);
        assert_eq!(access_list(inner)?, list);

        grant(&folder, "*S-1-5-11:(OI)(CI)(IO)M")?;
        assert!(!take_over_from(name, &own)?);
        Ok(())
    }

    /// A folder that lets this user change what it holds but not name another owner stays as it is, without an error.
    #[test]
    fn a_folder_without_the_right_is_not_taken_over() -> TestResult {
        let root = incan_stdlib_tempfile::tempdir()?;
        let folder = root.path().join("folder");
        std::fs::create_dir(&folder)?;
        let name = folder.to_str().ok_or("not Unicode")?;
        let own = path_owner(name)?;
        let limited = Command::new("icacls")
            .arg(&folder)
            .args(["/inheritance:r", "/grant:r", &format!("*{own}:(OI)(CI)M")])
            .output()?;
        assert!(limited.status.success());
        let list = access_list(name)?;
        assert!(!take_over_from(name, &own)?);
        assert_eq!(access_list(name)?, list);
        Ok(())
    }

    /// A link is not taken over in place of its folder, and a folder is not reached through one, while its short name
    /// is the folder's own.
    #[test]
    fn a_folder_behind_a_link_is_not_taken_over() -> TestResult {
        let root = incan_stdlib_tempfile::tempdir()?;
        let (holder, link) = (root.path().join("a holder of folders"), root.path().join("link"));
        let folder = holder.join("folder");
        std::fs::create_dir_all(&folder)?;
        let name = folder.to_str().ok_or("not Unicode")?;
        restrict_to_owner(name)?;
        let own = path_owner(name)?;
        crate::links::create_junction(&holder, &link)?;
        let behind = link.join("folder");
        crate::links::create_junction(&folder, root.path().join("direct"))?;
        for path in [behind, root.path().join("direct")] {
            assert!(!take_over_from(path.to_str().ok_or("not Unicode")?, &own)?, "{path:?}");
        }
        let short = Command::new("cmd")
            .raw_arg(format!("/d /c \"for %I in (\"{name}\") do @echo %~sI\""))
            .output()?;
        let short = String::from_utf8(short.stdout)?;
        assert!(take_over_from(short.trim(), &own)?, "{short}");
        Ok(())
    }

    /// A drive letter that stands for a folder is another way to it, so nothing is taken over through one.
    #[test]
    fn a_folder_on_a_drive_that_stands_for_a_folder_is_not_taken_over() -> TestResult {
        let root = incan_stdlib_tempfile::tempdir()?;
        std::fs::create_dir(root.path().join("home"))?;
        let name = root.path().join("home");
        let name = name.to_str().ok_or("not Unicode")?;
        restrict_to_owner(name)?;
        let own = path_owner(name)?;
        let mut drive = String::new();
        for letter in ('G'..='Z').rev() {
            let subst = Command::new("subst")
                .arg(format!("{letter}:"))
                .arg(root.path())
                .output()?;
            if subst.status.success() {
                drive = format!("{letter}:");
                break;
            }
        }
        let through = would_take_over_from(&format!(r"{drive}\home"), &own);
        assert!(Command::new("subst").args([&drive, "/D"]).output()?.status.success());
        assert!(!through?);
        assert!(would_take_over_from(name, &own)?);
        Ok(())
    }

    /// The question changes nothing, which the time of the folder's last change shows, and has the answer of the act.
    #[test]
    fn asking_leaves_the_folder_as_it_is() -> TestResult {
        let root = incan_stdlib_tempfile::tempdir()?;
        let name = root.path().join("home");
        std::fs::create_dir(&name)?;
        let name = name.to_str().ok_or("not Unicode")?;
        restrict_to_owner(name)?;
        let own = path_owner(name)?;
        let changed = || -> std::io::Result<(i64, i64)> {
            let status = crate::file_status::FileStatus::of_path(Path::new(name), false)?;
            Ok((status.changed_seconds, status.changed_nanos))
        };
        let before = changed()?;
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(would_take_over_from(name, &own)?);
        assert!(!would_take_over_from(name, ADMINISTRATORS)?);
        assert_eq!(changed()?, before);
        assert!(take_over_from(name, &own)?);
        assert_ne!(changed()?, before);
        Ok(())
    }

    /// The root of a drive has no folder above it, however it is written.
    #[test]
    fn the_root_of_a_drive_is_known() -> TestResult {
        let system = std::env::var("SystemDrive")?;
        for root in [
            format!(r"{system}\"),
            format!("{system}/"),
            format!(r"{system}\Windows\.."),
        ] {
            assert!(long_path(&root)?.parent().is_none(), "{root}");
        }
        Ok(())
    }
}
