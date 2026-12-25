//! Whether a Unix group has a member besides one user and root, read from the system's account directory with its
//! public routines.
//!
//! An account belongs to a group three ways: the group lists it as a member, the group is the account's primary group,
//! or, on macOS, the directory counts it in through a nested or computed group (`everyone`, `localaccounts`), which
//! only the directory's own membership check knows. The first is read with `getgrgid_r` and `getpwnam_r`, the second
//! by walking every account with `getpwent`, the third with `mbr_check_membership` for each account walked. A
//! directory that does not list its accounts (a network directory set not to enumerate) is told apart by the walk not
//! meeting the user it is asked for; then the answer cannot be read, and the caller refuses.
//!
//! A process keeps each answer it read: the walk takes milliseconds, and a home below a folder its group may change
//! is judged several times in one command. An account added to the group while the process runs is seen by the next
//! process.

use std::ffi::{CStr, CString, c_char};
use std::io;
use std::sync::Mutex;

/// The walk over the account directory reads one shared cursor of the process; one walk at a time.
static ACCOUNT_WALK: Mutex<()> = Mutex::new(());
/// The answers this process read: the group, the user it was asked for, the group's name, and whether it has others.
static KNOWN: Mutex<Vec<(u32, u32, String, bool)>> = Mutex::new(Vec::new());

/// The first buffer `getgrgid_r` and `getpwnam_r` are given, doubled while they ask for more.
const FIRST_BUFFER: usize = 4096;
/// The largest buffer they are given: a group whose entry needs more is read as unreadable.
const LAST_BUFFER: usize = 1 << 24;

/// The group `gid` by its name, and whether an account other than `running` and root belongs to it. An error when the
/// group or the accounts cannot be read.
pub(crate) fn others_in_group(gid: u32, running: u32) -> io::Result<(String, bool)> {
    let mut known = KNOWN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((_, _, name, others)) = known.iter().find(|(group, user, ..)| *group == gid && *user == running) {
        return Ok((name.clone(), *others));
    }
    let (name, others) = read_group(gid, running)?;
    known.push((gid, running, name.clone(), others));
    Ok((name, others))
}

/// [`others_in_group`], read from the directory.
fn read_group(gid: u32, running: u32) -> io::Result<(String, bool)> {
    let (name, listed) = group_entry(gid)?;
    for member in &listed {
        match account_id(member)? {
            Some(uid) if uid == running || uid == 0 => {}
            // A listed name that no account has may be one the directory does not show: it counts.
            _ => return Ok((name, true)),
        }
    }
    let others = accounts_in(gid, running)?;
    Ok((name, others))
}

/// The name of the group `gid` and the names it lists as members.
fn group_entry(gid: u32) -> io::Result<(String, Vec<String>)> {
    let mut size = FIRST_BUFFER;
    loop {
        // Aligned as the entry's own pointers would need, whatever the routine does with it.
        let mut buffer = vec![0_u64; size.div_ceil(8)];
        // SAFETY: an all-zero `group` is a valid value of a plain C structure; `getgrgid_r` fills it.
        let mut entry: libc::group = unsafe { std::mem::zeroed() };
        let mut found: *mut libc::group = std::ptr::null_mut();
        // SAFETY: every pointer is to a live, writable value of the right type, and `size` is the buffer's length.
        let code = unsafe { libc::getgrgid_r(gid, &mut entry, buffer.as_mut_ptr().cast::<c_char>(), size, &mut found) };
        if code == libc::ERANGE && size < LAST_BUFFER {
            size *= 2;
            continue;
        }
        if code != 0 {
            return Err(io::Error::from_raw_os_error(code));
        }
        if found.is_null() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("the group {gid} is not in the account directory"),
            ));
        }
        // SAFETY: a found entry's name is a terminated string in `buffer`, which lives to the end of this scope.
        let name = unsafe { text(entry.gr_name) };
        let mut listed = Vec::new();
        let mut member = entry.gr_mem;
        // `gr_mem` is a null-terminated array of terminated strings in `buffer`. macOS places it at any byte, so each
        // pointer is read without assuming its alignment.
        while !member.is_null() {
            // SAFETY: `member` points into the array, at most at its terminating null.
            let name = unsafe { member.read_unaligned() };
            if name.is_null() {
                break;
            }
            // SAFETY: a listed name is a terminated string in `buffer`.
            listed.push(unsafe { text(name) });
            // SAFETY: the array goes on to its terminating null.
            member = unsafe { member.add(1) };
        }
        return Ok((name, listed));
    }
}

/// The user id of the account named `name`; none when the directory has no such account.
fn account_id(name: &str) -> io::Result<Option<u32>> {
    let Ok(named) = CString::new(name) else {
        return Ok(None);
    };
    let mut size = FIRST_BUFFER;
    loop {
        // Aligned as the entry's own pointers would need, whatever the routine does with it.
        let mut buffer = vec![0_u64; size.div_ceil(8)];
        // SAFETY: an all-zero `passwd` is a valid value of a plain C structure; `getpwnam_r` fills it.
        let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
        let mut found: *mut libc::passwd = std::ptr::null_mut();
        // SAFETY: every pointer is to a live, writable value of the right type, and `size` is the buffer's length.
        let code = unsafe {
            libc::getpwnam_r(
                named.as_ptr(),
                &mut entry,
                buffer.as_mut_ptr().cast::<c_char>(),
                size,
                &mut found,
            )
        };
        if code == libc::ERANGE && size < LAST_BUFFER {
            size *= 2;
            continue;
        }
        if code != 0 {
            return Err(io::Error::from_raw_os_error(code));
        }
        return Ok((!found.is_null()).then_some(entry.pw_uid));
    }
}

/// Whether an account other than `running` and root has `gid` as its primary group, or on macOS belongs to it as the
/// directory counts membership. An error when the walk never meets `running`: the directory does not list every
/// account then, so an account it leaves out could belong to the group.
fn accounts_in(gid: u32, running: u32) -> io::Result<bool> {
    let _walk = ACCOUNT_WALK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    #[cfg(target_os = "macos")]
    let group = directory::group_uuid(gid)?;
    let mut met_running = false;
    let mut others = false;
    // An account the directory lists twice, as macOS's lists its local ones, is asked about once.
    let mut seen = std::collections::HashSet::new();
    // SAFETY: the cursor is this process's own, held under the lock for the whole walk and closed below.
    unsafe { libc::setpwent() };
    loop {
        // SAFETY: as above; the entry it returns is read before the next call replaces it.
        let entry = unsafe { libc::getpwent() };
        if entry.is_null() {
            break;
        }
        // SAFETY: a returned entry is a valid `passwd` until the next call on the cursor.
        let (uid, primary) = unsafe { ((*entry).pw_uid, (*entry).pw_gid) };
        if uid == running {
            met_running = true;
            continue;
        }
        if uid == 0 || !seen.insert(uid) {
            continue;
        }
        #[cfg(target_os = "macos")]
        let member = primary == gid || directory::is_member(uid, &group)?;
        #[cfg(not(target_os = "macos"))]
        let member = primary == gid;
        if member {
            others = true;
            break;
        }
    }
    // SAFETY: closes the cursor this walk opened.
    unsafe { libc::endpwent() };
    if !others && !met_running {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "the account directory does not list its accounts, so who else belongs to the group cannot be read",
        ));
    }
    Ok(others)
}

/// A terminated C string as text, with any byte that is not UTF-8 replaced.
///
/// # Safety
///
/// `pointer` is a valid terminated string.
unsafe fn text(pointer: *const c_char) -> String {
    // SAFETY: the caller's promise.
    unsafe { CStr::from_ptr(pointer) }.to_string_lossy().into_owned()
}

/// The membership routines of macOS's directory (`membership.h`), which count nested and computed groups.
#[cfg(target_os = "macos")]
mod directory {
    use std::ffi::c_int;
    use std::io;

    /// A directory record's identifier.
    pub(super) type Uuid = [u8; 16];

    unsafe extern "C" {
        fn mbr_uid_to_uuid(uid: u32, uu: *mut u8) -> c_int;
        fn mbr_gid_to_uuid(gid: u32, uu: *mut u8) -> c_int;
        fn mbr_check_membership(user: *const u8, group: *const u8, ismember: *mut c_int) -> c_int;
    }

    /// The identifier of the group `gid`.
    pub(super) fn group_uuid(gid: u32) -> io::Result<Uuid> {
        let mut uuid = [0; 16];
        // SAFETY: `uuid` is 16 writable bytes, as the routine writes.
        code(unsafe { mbr_gid_to_uuid(gid, uuid.as_mut_ptr()) })?;
        Ok(uuid)
    }

    /// Whether the directory counts the account `uid` in the group `group`.
    pub(super) fn is_member(uid: u32, group: &Uuid) -> io::Result<bool> {
        let mut user = [0; 16];
        // SAFETY: `user` is 16 writable bytes, as the routine writes.
        code(unsafe { mbr_uid_to_uuid(uid, user.as_mut_ptr()) })?;
        let mut member: c_int = 0;
        // SAFETY: both identifiers are 16 readable bytes and `member` is writable.
        code(unsafe { mbr_check_membership(user.as_ptr(), group.as_ptr(), &mut member) })?;
        Ok(member != 0)
    }

    /// A routine's result code as a result: they return an error number, not -1.
    fn code(code: c_int) -> io::Result<()> {
        if code == 0 {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(code))
        }
    }
}
