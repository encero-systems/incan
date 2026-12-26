//! Owners and access lists on Windows, through the unsafe OS interface forbidden by RFC 005.
//!
//! Security identifiers and access lists are handled as the texts Windows defines for them, so no list is built or
//! walked in memory here; only [`changers`] reads a list entry by entry.

use std::ffi::c_void;
use std::fs::File;
use std::io;
use std::os::windows::io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::path::Path;

/// `TOKEN_QUERY`.
const QUERY_TOKEN: u32 = 0x8;
/// `TokenUser`: the account a token stands for.
const TOKEN_USER: u32 = 1;
/// `TokenOwner`: the account that owns what a token's processes create, which is a group for an elevated process.
const TOKEN_OWNER: u32 = 4;
/// `SE_FILE_OBJECT`: names are files and folders.
const FILE_OBJECT: u32 = 1;

mod changers;
mod takeover;

pub use changers::private_command;
pub(super) use changers::{others_who_may_change, others_who_may_replace};
pub use takeover::{take_over_from, would_take_over_from};

/// `OWNER_SECURITY_INFORMATION`.
const OWNER: u32 = 0x1;
/// `DACL_SECURITY_INFORMATION`.
const ACCESS: u32 = 0x4;
/// `PROTECTED_DACL_SECURITY_INFORMATION`: the parent folder adds nothing to the list.
const PROTECTED: u32 = 0x8000_0000;
/// `GENERIC_READ | GENERIC_WRITE`.
const READ_WRITE: u32 = 0xC000_0000;
/// `FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE`, as the standard library shares its files.
const SHARED: u32 = 0x7;
/// `CREATE_NEW`: a name in use is refused.
const CREATE_NEW: u32 = 1;
/// The longest path, its closing zero included, that every call takes without the long form.
const SHORT_PATH: usize = 248;
/// `FILE_ADD_FILE` (which is `FILE_WRITE_DATA`), `FILE_ADD_SUBDIRECTORY`, `FILE_DELETE_CHILD` and
/// `FILE_WRITE_ATTRIBUTES`: the rights that [`refuse_writes`] takes away.
const REFUSED_WRITES: u32 = 0x2 | 0x4 | 0x40 | 0x100;
/// The group of administrators (`DOMAIN_ALIAS_RID_ADMINS`).
const ADMINISTRATORS: &str = "S-1-5-32-544";
/// `READ_CONTROL`: the right to read an object's security.
const READ_CONTROL: u32 = 0x2_0000;
/// `FILE_READ_ATTRIBUTES`.
const READ_ATTRIBUTES: u32 = 0x80;
/// `FILE_FLAG_OPEN_REPARSE_POINT`: open a link or a socket file itself.
const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
/// `FILE_FLAG_BACKUP_SEMANTICS`: a folder can be opened as well.
const BACKUP_SEMANTICS: u32 = 0x0200_0000;
/// The one version of the security text format.
const TEXT_REVISION: u32 = 1;

/// `SECURITY_ATTRIBUTES`: the security an object is created with.
#[repr(C)]
struct CreationSecurity {
    size: u32,
    descriptor: *mut c_void,
    inherit: i32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    /// Create the file `name` with the given owner and access list and open it; the value of an invalid handle on
    /// failure.
    fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        security: *const CreationSecurity,
        creation: u32,
        flags: u32,
        template: RawHandle,
    ) -> RawHandle;
    /// Create the folder `name` with the given owner and access list; 0 on failure, also where the name is in use.
    fn CreateDirectoryW(name: *const u16, security: *const CreationSecurity) -> i32;
    /// A constant that stands for this process and needs no closing.
    fn GetCurrentProcess() -> RawHandle;
    /// Free memory that one of the calls here returned.
    fn LocalFree(memory: *mut c_void) -> *mut c_void;
}

#[link(name = "advapi32")]
unsafe extern "system" {
    /// Set the parts of `descriptor` that `parts` names on one file or folder, exactly as given, and nothing below it.
    fn SetFileSecurityW(name: *const u16, parts: u32, descriptor: *const c_void) -> i32;
    /// Open the token of a process, which names its account; 0 on failure.
    fn OpenProcessToken(process: RawHandle, access: u32, token: *mut RawHandle) -> i32;
    /// Write the user or the owner of new files that a token names into `buffer`; 0 on failure, with the size `needed`.
    fn GetTokenInformation(token: RawHandle, class: u32, buffer: *mut c_void, size: u32, needed: *mut u32) -> i32;
    /// Write an account's identifier as new text, such as `S-1-5-18`; 0 on failure.
    fn ConvertSidToStringSidW(sid: *const c_void, text: *mut *mut u16) -> i32;
    /// Read the owner or the access list of the file or folder `name` into a new descriptor; an error code, 0 on
    /// success.
    fn GetNamedSecurityInfoW(
        name: *const u16,
        kind: u32,
        parts: u32,
        owner: *mut *mut c_void,
        group: *mut *mut c_void,
        access: *mut *mut c_void,
        audit: *mut *mut c_void,
        descriptor: *mut *mut c_void,
    ) -> u32;
    /// Read the owner and the access list of an open file into a new descriptor; an error code, 0 on success.
    fn GetSecurityInfo(
        object: RawHandle,
        kind: u32,
        parts: u32,
        owner: *mut *mut c_void,
        group: *mut *mut c_void,
        access: *mut *mut c_void,
        audit: *mut *mut c_void,
        descriptor: *mut *mut c_void,
    ) -> u32;
    /// Set the owner or the access list of `name` and pass a list on to what is below it; an error code, 0 on success.
    fn SetNamedSecurityInfoW(
        name: *const u16,
        kind: u32,
        parts: u32,
        owner: *const c_void,
        group: *const c_void,
        access: *const c_void,
        audit: *const c_void,
    ) -> u32;
    /// Write the parts of a descriptor that `parts` names as new text; 0 on failure.
    fn ConvertSecurityDescriptorToStringSecurityDescriptorW(
        descriptor: *const c_void,
        revision: u32,
        parts: u32,
        text: *mut *mut u16,
        length: *mut u32,
    ) -> i32;
    /// Make a new descriptor from its text; 0 on failure.
    fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
        text: *const u16,
        revision: u32,
        descriptor: *mut *mut c_void,
        size: *mut u32,
    ) -> i32;
    /// Point `owner` at the owner inside a descriptor; 0 on failure.
    fn GetSecurityDescriptorOwner(descriptor: *const c_void, owner: *mut *mut c_void, defaulted: *mut i32) -> i32;
    /// Point `access` at the access list inside a descriptor and say whether it has one; 0 on failure.
    fn GetSecurityDescriptorDacl(
        descriptor: *const c_void,
        present: *mut i32,
        access: *mut *mut c_void,
        defaulted: *mut i32,
    ) -> i32;
}

/// Memory a security call allocated for its caller, freed with this value.
struct Allocated(*mut c_void);

impl Drop for Allocated {
    /// Return the memory to the system.
    fn drop(&mut self) {
        // SAFETY: the pointer came from a call whose result the caller frees with `LocalFree`, and only once.
        unsafe { LocalFree(self.0) };
    }
}

/// The error of a call that reports success as a nonzero status.
fn check(status: i32) -> io::Result<()> {
    if status == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// The error of a call that returns its error code, with zero for success.
fn check_code(code: u32) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code.cast_signed()))
    }
}

/// A zero-ended UTF-16 text for a call; a text that holds a zero is refused, since the call would see only its start.
fn wide(text: &str) -> io::Result<Vec<u16>> {
    if text.contains('\0') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a path holds a zero character",
        ));
    }
    Ok(text.encode_utf16().chain([0]).collect())
}

/// A path as a call takes it. One that is too long for the short form gets the long one, as the standard library does
/// for its own calls.
fn wide_path(path: &str) -> io::Result<Vec<u16>> {
    let short = wide(path)?;
    if short.len() <= SHORT_PATH || path.starts_with(r"\\?\") {
        return Ok(short);
    }
    let full = std::path::absolute(path)?;
    let full = full
        .to_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "a path is not Unicode"))?;
    match full.strip_prefix(r"\\") {
        Some(share) => wide(&format!(r"\\?\UNC\{share}")),
        None => wide(&format!(r"\\?\{full}")),
    }
}

/// The entry that a final link at `path` leads to, or `path` itself where no link is. The security calls that take a
/// name read and write a junction or a symbolic link itself, which says nothing about the folder that a program then
/// uses through it. A link that leads nowhere is an error.
fn followed(path: &str) -> io::Result<String> {
    if !std::fs::symlink_metadata(path)?.is_symlink() {
        return Ok(path.to_owned());
    }
    std::fs::canonicalize(path)?
        .into_os_string()
        .into_string()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "a path is not Unicode"))
}

/// Take the zero-ended text a call allocated.
fn taken(text: *mut u16) -> String {
    let owned = Allocated(text.cast());
    let start = owned.0.cast::<u16>().cast_const();
    let mut length = 0;
    // SAFETY: the call returned a zero-ended text, so every unit up to and including the zero is readable.
    while unsafe { *start.add(length) } != 0 {
        length += 1;
    }
    // SAFETY: `length` units from `start` were read above and stay allocated until `owned` is dropped.
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(start, length) })
}

/// The text of a security identifier that a call returned and that is still allocated.
fn identifier(sid: *const c_void) -> io::Result<String> {
    let mut text = std::ptr::null_mut();
    // SAFETY: the caller passes a valid identifier, and the output is one writable pointer.
    check(unsafe { ConvertSidToStringSidW(sid, &raw mut text) })?;
    Ok(taken(text))
}

/// One account of a process's token, as text.
fn account(process: RawHandle, class: u32) -> io::Result<String> {
    let mut token = std::ptr::null_mut();
    // SAFETY: the caller passes an open process handle, and the output is one writable handle.
    check(unsafe { OpenProcessToken(process, QUERY_TOKEN, &raw mut token) })?;
    // SAFETY: the call returned a new handle that nothing else owns.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    // The record is a pointer, flags and an identifier of at most 68 bytes; words keep the pointer aligned.
    let mut record = [0_usize; 32];
    let size = u32::try_from(size_of_val(&record)).map_err(io::Error::other)?;
    let mut needed = 0;
    // SAFETY: the buffer is writable for the size given and aligned for the record.
    check(unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            class,
            record.as_mut_ptr().cast(),
            size,
            &raw mut needed,
        )
    })?;
    // SAFETY: both classes start with a pointer to an identifier, which lies inside `record`.
    identifier(unsafe { *record.as_ptr().cast::<*const c_void>() })
}

/// The security of a file or folder: its descriptor, which owns the memory. A final link is followed.
fn security(path: &str, parts: u32) -> io::Result<Allocated> {
    let name = wide_path(&followed(path)?)?;
    let mut descriptor = std::ptr::null_mut();
    // SAFETY: the name is zero-ended, the unused outputs may be null, and the descriptor is one writable pointer.
    check_code(unsafe {
        GetNamedSecurityInfoW(
            name.as_ptr(),
            FILE_OBJECT,
            parts,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &raw mut descriptor,
        )
    })?;
    Ok(Allocated(descriptor))
}

/// The owner a descriptor names. The pointer is valid while the descriptor is.
fn owner_in(descriptor: &Allocated) -> io::Result<*mut c_void> {
    let (mut owner, mut defaulted) = (std::ptr::null_mut(), 0);
    // SAFETY: the descriptor is valid and both outputs are writable.
    check(unsafe { GetSecurityDescriptorOwner(descriptor.0, &raw mut owner, &raw mut defaulted) })?;
    if owner.is_null() {
        return Err(io::Error::other("the file has no owner"));
    }
    Ok(owner)
}

/// The access list that reaches an owner alone: protected from the parent folder, and full access for one account.
/// Folders pass the entry to what is created in them.
fn private_list(owner: &str, folder: bool) -> String {
    let inherited = if folder { "OICI" } else { "" };
    format!("D:P(A;{inherited};FA;;;{owner})")
}

/// The security of a file or folder that belongs to `user` and that only `user` reaches.
fn private_security(user: &str, folder: bool) -> io::Result<Allocated> {
    descriptor(&format!("O:{user}{}", private_list(user, folder)))
}

/// The account that a process runs as; the handle must allow querying the process.
pub fn process_owner(process: impl AsHandle) -> io::Result<String> {
    account(process.as_handle().as_raw_handle(), TOKEN_USER)
}

/// The account that owns the path.
pub(super) fn path_owner(path: &str) -> io::Result<String> {
    let descriptor = security(path, OWNER)?;
    identifier(owner_in(&descriptor)?)
}

/// The entry's status and owner, both read from one handle of the entry itself: a reparse point such as a link or a
/// socket file is opened, never followed.
pub(super) fn entry_status(path: &str) -> io::Result<super::EntryStatus> {
    status_and_owner(&open_entry(path)?)
}

/// Observe the entry at `path`, a full path without links, as [`super::entry_status`] does, and tell where it lies when
/// that is another place, all through one open handle. A folder that took the place of a level of `path`, as a junction
/// can, shows there: the entry then lies in the folder the junction leads to.
pub fn entry_and_place(path: &str) -> io::Result<(super::EntryStatus, Option<std::path::PathBuf>)> {
    let entry = open_entry(path)?;
    Ok((status_and_owner(&entry)?, takeover::another_place(&entry, path)?))
}

/// Open the entry at `path` itself, not what it leads to, to read its status and its owner.
fn open_entry(path: &str) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;

    std::fs::OpenOptions::new()
        .access_mode(READ_CONTROL | READ_ATTRIBUTES)
        .share_mode(SHARED)
        .custom_flags(OPEN_REPARSE_POINT | BACKUP_SEMANTICS)
        .open(path)
}

/// The status and the owner of an open entry.
fn status_and_owner(entry: &File) -> io::Result<super::EntryStatus> {
    let status = crate::file_status::FileStatus::of_file(entry)?;
    let owner = identifier(owner_in(&owner_security(entry)?)?)?;
    Ok(super::EntryStatus { status, owner })
}

/// The owner part of an open entry's security. The handle needs `READ_CONTROL` only.
fn owner_security(file: &File) -> io::Result<Allocated> {
    let mut descriptor = std::ptr::null_mut();
    // SAFETY: the handle is open, the unused outputs may be null, and the descriptor is one writable pointer.
    check_code(unsafe {
        GetSecurityInfo(
            file.as_raw_handle(),
            FILE_OBJECT,
            OWNER,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &raw mut descriptor,
        )
    })?;
    Ok(Allocated(descriptor))
}

/// Make this process's user the owner and the only account with access. A path that another account owns is refused;
/// one that this process created while elevated belongs to its group and is taken over.
///
/// The list goes first, because an owner may always replace it, whatever the list says. Naming an owner takes a right
/// that a folder's inherited list need not give, so it is asked for only where the owner changes, and by then the new
/// list gives it.
///
/// A path that already has exactly this owner and this list is left as it is, because Windows passes a list it is given
/// on to everything below a folder, even when nothing changes. That trusts what is below: it took its entry over from
/// this folder, and only the owner could have given it another or moved it here with the entries of its earlier folder.
/// Such entries stay, and Windows lets an account they name open the file by its full path.
pub(super) fn restrict_to_owner(path: &str) -> io::Result<()> {
    let path = &followed(path)?;
    // SAFETY: the call returns a constant that stands for this process.
    let this = unsafe { GetCurrentProcess() };
    let user = account(this, TOKEN_USER)?;
    let current = path_owner(path)?;
    if current != user && current != account(this, TOKEN_OWNER)? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{path} belongs to another user"),
        ));
    }
    let folder = std::fs::symlink_metadata(path)?.is_dir();
    let descriptor = private_security(&user, folder)?;
    if current == user && has_list(path, &descriptor)? {
        return Ok(());
    }
    let (mut present, mut access, mut defaulted) = (0, std::ptr::null_mut(), 0);
    // SAFETY: the descriptor is valid and every output is writable.
    check(unsafe { GetSecurityDescriptorDacl(descriptor.0, &raw mut present, &raw mut access, &raw mut defaulted) })?;
    // A missing list would let everyone in.
    if present == 0 || access.is_null() {
        return Err(io::Error::other("Windows made no access list"));
    }
    let name = wide_path(path)?;
    // SAFETY: the name is zero-ended, and the list lies inside the descriptor, which lives for the call.
    check_code(unsafe {
        SetNamedSecurityInfoW(
            name.as_ptr(),
            FILE_OBJECT,
            ACCESS | PROTECTED,
            std::ptr::null(),
            std::ptr::null(),
            access,
            std::ptr::null(),
        )
    })?;
    if current == user {
        return Ok(());
    }
    // SAFETY: the name is zero-ended, and the owner lies inside the descriptor, which lives for the call.
    check_code(unsafe {
        SetNamedSecurityInfoW(
            name.as_ptr(),
            FILE_OBJECT,
            OWNER,
            owner_in(&descriptor)?,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
        )
    })
}

/// Whether the path has the list of `descriptor`, set on the path itself. A list taken over from the parent folder does
/// not count: it would change with that folder.
fn has_list(path: &str, descriptor: &Allocated) -> io::Result<bool> {
    let current = list_text(&security(path, ACCESS)?)?;
    let wanted = list_text(descriptor)?;
    // Before the entries stand the list's flags, `P` for one that takes nothing from the parent folder.
    Ok(match (current.split_once('('), wanted.split_once('(')) {
        (Some((flags, entries)), Some((_, wanted))) => flags.contains('P') && entries == wanted,
        _ => false,
    })
}

/// Create a file that Windows gives its owner and its one access entry in the same step.
pub(super) fn create_private(path: &str) -> io::Result<File> {
    // SAFETY: the call returns a constant that stands for this process.
    let user = account(unsafe { GetCurrentProcess() }, TOKEN_USER)?;
    let descriptor = private_security(&user, false)?;
    let security = CreationSecurity {
        size: u32::try_from(size_of::<CreationSecurity>()).map_err(io::Error::other)?,
        descriptor: descriptor.0,
        inherit: 0,
    };
    let name = wide_path(path)?;
    // SAFETY: the name is zero-ended, and the security and its descriptor live for the call.
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            READ_WRITE,
            SHARED,
            &raw const security,
            CREATE_NEW,
            0,
            std::ptr::null_mut(),
        )
    };
    if handle.addr() == usize::MAX {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call returned a new handle that nothing else owns.
    Ok(File::from(unsafe { OwnedHandle::from_raw_handle(handle) }))
}

/// Create the folder at `path`, of which this process's user is the owner and the only account with access from its
/// first moment, also when the process runs elevated. What is created in it is as private.
///
/// A name that holds anything already, a link among it, is refused and left as it is. On a file system that keeps no
/// such rights the folder is removed again and the call fails.
pub fn create_private_folder(path: &str) -> io::Result<()> {
    crate::path_spelling::check_new_name(path.as_ref())?;
    // SAFETY: the call returns a constant that stands for this process.
    let user = account(unsafe { GetCurrentProcess() }, TOKEN_USER)?;
    let descriptor = private_security(&user, true)?;
    let security = CreationSecurity {
        size: u32::try_from(size_of::<CreationSecurity>()).map_err(io::Error::other)?,
        descriptor: descriptor.0,
        inherit: 0,
    };
    let name = wide_path(path)?;
    // SAFETY: the name is zero-ended, and the security and its descriptor live for the call.
    check(unsafe { CreateDirectoryW(name.as_ptr(), &raw const security) })?;
    match only_owner_reaches(path) {
        Ok(true) => Ok(()),
        kept => {
            std::fs::remove_dir(path)?;
            Err(kept.err().unwrap_or_else(|| {
                io::Error::new(
                    io::ErrorKind::Unsupported,
                    format!("the file system does not keep {path} private"),
                )
            }))
        }
    }
}

/// The security of an open file.
fn open_security(file: &File) -> io::Result<Allocated> {
    let mut descriptor = std::ptr::null_mut();
    // SAFETY: the handle is open, the unused outputs may be null, and the descriptor is one writable pointer.
    check_code(unsafe {
        GetSecurityInfo(
            file.as_raw_handle(),
            FILE_OBJECT,
            OWNER | ACCESS,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &raw mut descriptor,
        )
    })?;
    Ok(Allocated(descriptor))
}

/// The access list of a path as text: `D:<flags>(<entry>)...`, where an entry reads `A;<flags>;FA;;;<account>`.
#[cfg(test)]
pub(super) fn access_list(path: &str) -> io::Result<String> {
    list_text(&security(path, ACCESS)?)
}

/// The access list in a descriptor, as text.
fn list_text(descriptor: &Allocated) -> io::Result<String> {
    let mut text = std::ptr::null_mut();
    // SAFETY: the descriptor is valid, the text is one writable pointer, and its length is not asked for.
    check(unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            descriptor.0,
            TEXT_REVISION,
            ACCESS,
            &raw mut text,
            std::ptr::null_mut(),
        )
    })?;
    Ok(taken(text))
}

/// Whether the access list of a path holds nothing but full access for the path's owner, set on it or taken from its
/// folder.
pub(super) fn only_owner_reaches(path: &str) -> io::Result<bool> {
    owner_alone(&security(path, OWNER | ACCESS)?)
}

/// The same question about an open file, whatever its name holds by now.
pub(super) fn only_owner_opens(file: &File) -> io::Result<bool> {
    owner_alone(&open_security(file)?)
}

/// Whether a descriptor's list holds nothing but full access for the descriptor's owner. An owner that is the group of
/// administrators, as of what an elevated process creates, is not one user, so nothing it owns is private.
fn owner_alone(descriptor: &Allocated) -> io::Result<bool> {
    let owner = identifier(owner_in(descriptor)?)?;
    if owner == ADMINISTRATORS {
        return Ok(false);
    }
    // Windows writes some accounts as two letters, the built-in administrator among them, so the owner is compared in
    // the form Windows gives it in a list.
    let sole = list_text(&self::descriptor(&format!("D:(A;;FA;;;{owner})"))?)?;
    let sole = sole.trim_start_matches("D:(").trim_end_matches(')');
    let account = sole.rsplit(';').next();
    let list = list_text(descriptor)?;
    let Some((_, entries)) = list.split_once('(') else {
        return Ok(false);
    };
    Ok(entries.trim_end_matches(')').split(")(").all(|entry| {
        let mut fields = entry.split(';');
        fields.next() == Some("A") && fields.nth(1) == Some("FA") && fields.nth(2) == account
    }))
}

/// Add or remove the one entry that refuses this user's writes into a folder. The list is edited as text, so every
/// other entry stays as Windows wrote it, and nothing is recomputed from the parent folder or passed to what the folder
/// holds.
pub(super) fn refuse_writes(path: &Path, refused: bool) -> io::Result<()> {
    // The entry belongs to the folder a link leads to. This form also serves a long path.
    let physical = std::fs::canonicalize(path)?;
    let path = physical
        .to_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "a path is not Unicode"))?;
    // SAFETY: the call returns a constant that stands for this process.
    let user = account(unsafe { GetCurrentProcess() }, TOKEN_USER)?;
    // Windows spells the rights its own way, so the entry is searched for in the form Windows gives it.
    let list = list_text(&descriptor(&format!("D:(D;;{REFUSED_WRITES:#x};;;{user})"))?)?;
    let entry = list.trim_start_matches("D:");
    let current = list_text(&security(path, ACCESS)?)?;
    let (flags, entries) = current.split_at(current.find('(').unwrap_or(current.len()));
    if flags.contains("NO_ACCESS_CONTROL") {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("{path} has no access list"),
        ));
    }
    let entries = match (refused, entries.contains(entry)) {
        // Windows reads the entries in order, so a refusal comes first.
        (true, false) => format!("{entry}{entries}"),
        (false, true) => entries.replacen(entry, "", 1),
        _ => return Ok(()),
    };
    // Without this request Windows drops the mark that the list takes entries from its parent folder.
    let request = if flags.contains("AI") { "AR" } else { "" };
    let changed = descriptor(&format!("{flags}{request}{entries}"))?;
    let name = wide(path)?;
    // SAFETY: the name is zero-ended, and the descriptor is valid and lives for the call.
    check(unsafe { SetFileSecurityW(name.as_ptr(), ACCESS, changed.0) })
}

/// The descriptor that a security text stands for.
fn descriptor(text: &str) -> io::Result<Allocated> {
    let text = wide(text)?;
    let mut descriptor = std::ptr::null_mut();
    // SAFETY: the text is zero-ended, the descriptor is one writable pointer, and its size is not asked for.
    check(unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            text.as_ptr(),
            TEXT_REVISION,
            &raw mut descriptor,
            std::ptr::null_mut(),
        )
    })?;
    Ok(Allocated(descriptor))
}

#[cfg(test)]
mod tests {
    use super::{TOKEN_USER, account, descriptor, owner_alone, restrict_to_owner};
    use std::io;

    /// This process's user.
    fn user() -> io::Result<String> {
        // SAFETY: the call returns a constant that stands for this process.
        account(unsafe { super::GetCurrentProcess() }, TOKEN_USER)
    }

    /// A folder is private when its one user is its owner, also where Windows writes that user as two letters, and
    /// never when its owner is the group of administrators.
    #[test]
    fn only_one_user_can_be_an_owner_alone() -> Result<(), Box<dyn std::error::Error>> {
        let user = user()?;
        let machine = user.rsplit_once('-').ok_or("the user has no account number")?.0;
        let built_in = format!("{machine}-500");
        for (owner, granted, private) in [
            (user.as_str(), user.as_str(), true),
            (&built_in, &built_in, true),
            ("SY", "SY", true),
            ("BA", "BA", false),
            (&user, "BA", false),
            (&user, "WD", false),
        ] {
            let security = descriptor(&format!("O:{owner}D:P(A;OICI;FA;;;{granted})"))?;
            assert_eq!(owner_alone(&security)?, private, "{granted} reaches what {owner} owns");
        }
        let both = descriptor(&format!("O:{user}D:P(A;;FA;;;{user})(A;;FA;;;BA)"))?;
        assert!(!owner_alone(&both)?);
        // Without a list Windows lets everyone in, and an empty one lets nobody in.
        for list in ["", "D:NO_ACCESS_CONTROL", "D:P"] {
            let security = descriptor(&format!("O:{user}{list}"))?;
            assert!(!owner_alone(&security)?, "{list:?} reads as private");
        }
        Ok(())
    }

    /// A folder that is private already is not written again, so what is below it keeps its entries. One that has its
    /// list from its parent, or passes nothing on, does get its own list.
    #[test]
    fn a_private_folder_is_left_as_it_is() -> Result<(), Box<dyn std::error::Error>> {
        let root = incan_stdlib_tempfile::tempdir()?;
        let named = |name: &str| -> Result<String, Box<dyn std::error::Error>> {
            Ok(root.path().join(name).to_str().ok_or("not Unicode")?.to_owned())
        };
        let (private, open) = (named("private")?, named("open")?);
        std::fs::create_dir(&private)?;
        std::fs::create_dir(&open)?;
        restrict_to_owner(&private)?;
        let grant = |path: &str, arguments: &[&str]| -> io::Result<bool> {
            let granted = std::process::Command::new("icacls")
                .arg(path)
                .args(arguments)
                .output()?;
            Ok(granted.status.success())
        };
        assert!(grant(&open, &["/grant", "*S-1-1-0:(OI)(CI)(R)"])?);

        // A file that is moved keeps what it took over from its earlier folder, until the new folder is written.
        std::fs::write(named("open\\moved")?, "")?;
        let moved = named("private\\moved")?;
        std::fs::rename(named("open\\moved")?, &moved)?;
        let entries = super::access_list(&moved)?;
        assert!(entries.contains(";;;WD)"), "{entries}");
        restrict_to_owner(&private)?;
        assert_eq!(super::access_list(&moved)?, entries);

        // Once the folder itself is open to others, it is written, and so is what is below it.
        assert!(grant(&private, &["/grant", "*S-1-1-0:(OI)(CI)(R)"])?);
        restrict_to_owner(&private)?;
        assert!(super::only_owner_reaches(&private)? && super::only_owner_reaches(&moved)?);

        let own = super::access_list(&private)?;
        let inner = named("private\\inner")?;
        std::fs::create_dir(&inner)?;
        assert!(super::only_owner_reaches(&inner)?);
        assert_ne!(super::access_list(&inner)?, own);
        restrict_to_owner(&inner)?;
        assert_eq!(super::access_list(&inner)?, own);
        assert!(grant(&inner, &["/grant:r", &format!("*{}:F", user()?)])?);
        assert_ne!(super::access_list(&inner)?, own);
        restrict_to_owner(&inner)?;
        assert_eq!(super::access_list(&inner)?, own);
        Ok(())
    }

    /// A folder is private from its creation, with the list that restricting it would give and in a folder that others
    /// reach, and never takes the place of what has the name.
    #[test]
    fn a_folder_is_created_private_and_replaces_nothing() -> Result<(), Box<dyn std::error::Error>> {
        let root = incan_stdlib_tempfile::tempdir()?;
        let shared = root.path().join("shared é").join("a".repeat(130)).join("b".repeat(130));
        std::fs::create_dir_all(&shared)?;
        let first = root.path().join("shared é");
        let granted = std::process::Command::new("icacls")
            .arg(&first)
            .args(["/grant", "*S-1-1-0:(OI)(CI)(R)"])
            .output()?;
        assert!(granted.status.success());
        for parent in [&first, &shared] {
            let folder = parent.join("private");
            let name = folder.to_str().ok_or("not Unicode")?;
            super::create_private_folder(name)?;
            assert_eq!(super::path_owner(name)?, user()?);
            let list = super::access_list(name)?;
            assert_eq!(list, format!("D:P(A;OICI;FA;;;{})", user()?));
            restrict_to_owner(name)?;
            assert_eq!(super::access_list(name)?, list);
            std::fs::write(folder.join("file"), "x")?;
            assert!(super::only_owner_reaches(
                folder.join("file").to_str().ok_or("not Unicode")?
            )?);
        }
        let taken = first.to_str().ok_or("not Unicode")?;
        let before = super::access_list(taken)?;
        let refused = super::create_private_folder(taken)
            .err()
            .ok_or("a folder was replaced")?;
        assert_eq!(refused.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(super::access_list(taken)?, before);
        Ok(())
    }

    /// A path with a zero character is refused; Windows would read it up to there and judge or change another entry.
    #[test]
    fn a_path_with_a_zero_character_reaches_no_other_entry() -> Result<(), Box<dyn std::error::Error>> {
        let root = incan_stdlib_tempfile::tempdir()?;
        let folder = root.path().join("folder");
        std::fs::create_dir(&folder)?;
        let name = folder.to_str().ok_or("not Unicode")?;
        let before = super::access_list(name)?;
        let cut = format!("{name}\0rest");
        assert!(super::path_owner(&cut).is_err() && super::only_owner_reaches(&cut).is_err());
        assert!(restrict_to_owner(&cut).is_err());
        assert_eq!(super::access_list(name)?, before);
        let file = root.path().join("new");
        assert!(super::create_private(&format!("{}\0rest", file.to_str().ok_or("not Unicode")?)).is_err());
        assert!(!file.exists());
        Ok(())
    }

    /// The owner of a folder makes it private also where the folder's list gives its user no right to name an owner, as
    /// the list a drive's root passes on does not.
    #[test]
    fn an_owner_restricts_a_folder_that_lets_it_only_modify() -> Result<(), Box<dyn std::error::Error>> {
        let root = incan_stdlib_tempfile::tempdir()?;
        let folder = root.path().join("modify");
        std::fs::create_dir(&folder)?;
        let name = folder.to_str().ok_or("the folder's name is not Unicode")?;
        let listed = std::process::Command::new("icacls")
            .args([name, "/inheritance:r", "/grant:r"])
            .arg(format!("*{}:(OI)(CI)M", user()?))
            .output()?;
        assert!(listed.status.success());
        restrict_to_owner(name)?;
        assert!(super::only_owner_reaches(name)?);
        Ok(())
    }
}
