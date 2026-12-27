//! Whether a Unix group may hold an account besides one user and root, read from the system's account directory with
//! its public routines.
//!
//! An account belongs to a group three ways: the group lists it as a member, the group is the account's primary group,
//! or, on macOS, the directory counts it in through a nested or computed group (`everyone`, `localaccounts`), which
//! only the directory's own membership check knows. The first is read with `getgrgid_r` and `getpwnam_r`, the second
//! by walking every account with `getpwent`, the third with `mbr_check_membership` for each account walked. Elsewhere
//! than on macOS the walk also reads every entry of the group database with `getgrent`: login gives an account the
//! group of each entry that lists it, and a second entry with the same number, which `getgrgid_r` never returns, may
//! list accounts the first does not. A directory that does not list its accounts (a network directory set not to
//! enumerate) is told apart by the walk not meeting the user it is asked for, where the directory names that user; then
//! the answer cannot be read, and the caller refuses. A user the directory does not name, as a container started with a
//! bare user number runs, is never met, and on a host whose sources are all local the walk is whole without it.
//!
//! A walk that meets the user can still leave accounts out: a directory service may list some accounts and answer
//! lookups of others (SSSD does by default), and an account it leaves out may have the group as its primary group. So
//! the walk's answer stands only where every account source of the host is local, or where the group is the user's
//! private group by the host's convention, its primary group named as the user is, which only an administrator gives
//! another account. Any other group counts as others on a host with a directory service, without a walk.
//!
//! A process keeps each answer it read: the walk takes milliseconds, and a home below a folder its group may change
//! is judged several times in one command. An account added to the group while the process runs is seen by the next
//! process. A resident engine is such a process too: it ends ten minutes after its last client, so an answer it keeps
//! outlives a change by at most as long as clients keep it busy, plus those ten minutes. Only an administrator changes
//! who belongs to a group or which sources the host reads, which is outside what this check defends against.

use std::ffi::{CStr, CString, c_char};
use std::io;
use std::sync::Mutex;

use super::account_sources::sources_are_local;

/// The walks over the account and group lists read cursors the whole process shares; one walk at a time.
static ACCOUNT_WALK: Mutex<()> = Mutex::new(());
/// The answers this process read: the group, the user it was asked for, the group's name, and who else it may hold.
static KNOWN: Mutex<Vec<(u32, u32, String, GroupReach)>> = Mutex::new(Vec::new());

/// Who besides one user and root a group may hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GroupReach {
    /// Nobody: the user's own group.
    Alone,
    /// Another account the directory names.
    Members,
    /// Accounts of a directory service that cannot all be listed: no account was found, but one could be missing.
    Unlisted,
}

/// The first buffer `getgrgid_r`, `getpwnam_r` and `getpwuid_r` are given, doubled while they ask for more.
const FIRST_BUFFER: usize = 4096;
/// The largest buffer they are given: a group or account whose entry needs more is read as unreadable.
const LAST_BUFFER: usize = 1 << 24;

/// The group `gid` by its name, and who besides `running` and root it may hold. An error when the group or the accounts
/// cannot be read.
pub(crate) fn others_in_group(gid: u32, running: u32) -> io::Result<(String, GroupReach)> {
    let mut known = KNOWN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((_, _, name, reach)) = known.iter().find(|(group, user, ..)| *group == gid && *user == running) {
        return Ok((name.clone(), *reach));
    }
    let (name, reach) = read_group(gid, running)?;
    known.push((gid, running, name.clone(), reach));
    Ok((name, reach))
}

/// [`others_in_group`], read from the directory.
fn read_group(gid: u32, running: u32) -> io::Result<(String, GroupReach)> {
    let (name, listed) = group_entry(gid)?;
    let reach = judged(
        lists_others(&listed, running)?,
        || Ok(is_private_group(&name, gid, primary_group(running)?.as_ref())),
        sources_are_local,
        || Ok(accounts_in(gid, running)? || lists_others(&members_by_number(gid)?, running)?),
    )?;
    Ok((name, reach))
}

/// Who a group may hold, from whether its member list names another account, whether it is the user's `private`
/// group, whether the host's account sources are all `local`, and the `walk` of the account and group lists, each
/// asked only when the answers before it leave the question open. The walk is trusted only on a host whose sources are
/// all local or for the user's private group.
fn judged(
    lists_others: bool,
    private: impl FnOnce() -> io::Result<bool>,
    local: impl FnOnce() -> bool,
    walk: impl FnOnce() -> io::Result<bool>,
) -> io::Result<GroupReach> {
    if lists_others {
        return Ok(GroupReach::Members);
    }
    if !private()? && !local() {
        return Ok(GroupReach::Unlisted);
    }
    Ok(if walk()? {
        GroupReach::Members
    } else {
        GroupReach::Alone
    })
}

/// Whether the `listed` members of a group name an account other than `running` and root.
fn lists_others(listed: &[String], running: u32) -> io::Result<bool> {
    for member in listed {
        match account_id(member)? {
            Some(uid) if uid == running || uid == 0 => {}
            // A listed name that no account has may be one the directory does not show: it counts.
            _ => return Ok(true),
        }
    }
    Ok(false)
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
        // SAFETY: a found entry's name and member list are terminated strings and a terminated array in `buffer`,
        // which lives to the end of this scope.
        return Ok(unsafe { (text(entry.gr_name), listed_names(entry.gr_mem)) });
    }
}

/// The names a group entry's member list `member` holds.
///
/// # Safety
///
/// `member` is null or a null-terminated array of terminated strings, as a found entry's `gr_mem` is.
unsafe fn listed_names(mut member: *mut *mut c_char) -> Vec<String> {
    let mut listed = Vec::new();
    // macOS places the array at any byte, so each pointer is read without assuming its alignment.
    while !member.is_null() {
        // SAFETY: `member` points into the array, at most at its terminating null.
        let name = unsafe { member.read_unaligned() };
        if name.is_null() {
            break;
        }
        // SAFETY: a listed name is a terminated string.
        listed.push(unsafe { text(name) });
        // SAFETY: the array goes on to its terminating null.
        member = unsafe { member.add(1) };
    }
    listed
}

/// The members that every entry of the group database numbered `gid` lists, among the entries the directory lists:
/// login gives an account the group of each entry that lists it, also of a second entry with the number of the first.
/// A list that ends in an error cannot be read. On macOS the directory's own membership check counts these already.
#[cfg(not(target_os = "macos"))]
fn members_by_number(gid: u32) -> io::Result<Vec<String>> {
    let _walk = ACCOUNT_WALK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    // SAFETY: the cursor is this process's own, held under the lock for the whole walk and closed below.
    unsafe { libc::setgrent() };
    let mut members = Vec::new();
    let read = loop {
        // SAFETY: the lock is held and the cursor open; a found entry is read before the next call.
        match unsafe { next_entry(libc::getgrent) } {
            None => break Ok(members),
            Some(Err(error)) => break Err(error),
            // SAFETY: a returned entry is a valid `group` until the next call on the cursor, and its member list is
            // read before that call.
            Some(Ok(entry)) => unsafe {
                if (*entry).gr_gid == gid {
                    members.extend(listed_names((*entry).gr_mem));
                }
            },
        }
    };
    // SAFETY: closes the cursor this walk opened, also when the list ended in an error.
    unsafe { libc::endgrent() };
    read
}

/// [`members_by_number`] on macOS, where `mbr_check_membership` counts every entry's members for each account walked.
#[cfg(target_os = "macos")]
fn members_by_number(_gid: u32) -> io::Result<Vec<String>> {
    Ok(Vec::new())
}

/// The next entry of a walk over one of the directory's shared cursors, read with `next` (`getpwent` or `getgrent`):
/// none past the last entry, an error where the walk failed.
///
/// # Safety
///
/// The caller holds [`ACCOUNT_WALK`] with the cursor of `next` open, and reads the entry before the next call on it.
unsafe fn next_entry<T>(next: unsafe extern "C" fn() -> *mut T) -> Option<io::Result<*mut T>> {
    // `next` returns null both past the last entry and on an error; only `errno` tells them apart.
    // SAFETY: this thread's own `errno`.
    unsafe { *errno() = 0 };
    // SAFETY: the caller's promise: no other walk moves the cursor.
    let entry = unsafe { next() };
    if !entry.is_null() {
        return Some(Ok(entry));
    }
    let error = io::Error::last_os_error();
    // The end leaves `errno` as it was, or sets `ENOENT` as glibc's sources do.
    match error.raw_os_error() {
        Some(0 | libc::ENOENT) => None,
        _ => Some(Err(error)),
    }
}

/// Whether the group `group`, numbered `gid`, is the private group of `account`, its name and primary group, by the
/// host's convention: the group is the account's primary group and bears its name. An account the directory does not
/// name has no private group.
fn is_private_group(group: &str, gid: u32, account: Option<&(String, u32)>) -> bool {
    account.is_some_and(|(name, primary)| name == group && *primary == gid)
}

/// The user id of the account named `name`; none when the directory has no such account.
fn account_id(name: &str) -> io::Result<Option<u32>> {
    let Ok(named) = CString::new(name) else {
        return Ok(None);
    };
    account_entry(|entry, buffer, size, found| {
        // SAFETY: every pointer is to a live, writable value of the right type, and `size` is the buffer's length.
        unsafe { libc::getpwnam_r(named.as_ptr(), entry, buffer, size, found) }
    })
    .map(|account| account.map(|(uid, ..)| uid))
}

/// The name and primary group of the account `uid`; none when the directory has no such account.
fn primary_group(uid: u32) -> io::Result<Option<(String, u32)>> {
    account_entry(|entry, buffer, size, found| {
        // SAFETY: every pointer is to a live, writable value of the right type, and `size` is the buffer's length.
        unsafe { libc::getpwuid_r(uid, entry, buffer, size, found) }
    })
    .map(|account| account.map(|(_, name, primary)| (name, primary)))
}

/// The user id, name and primary group of the account that `lookup`, a call of `getpwnam_r` or `getpwuid_r` with the
/// entry, buffer, buffer length and result it is given, finds; none when the directory has no such account.
fn account_entry(
    mut lookup: impl FnMut(*mut libc::passwd, *mut c_char, usize, *mut *mut libc::passwd) -> libc::c_int,
) -> io::Result<Option<(u32, String, u32)>> {
    let mut size = FIRST_BUFFER;
    loop {
        // Aligned as the entry's own pointers would need, whatever the routine does with it.
        let mut buffer = vec![0_u64; size.div_ceil(8)];
        // SAFETY: an all-zero `passwd` is a valid value of a plain C structure; the lookup fills it.
        let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
        let mut found: *mut libc::passwd = std::ptr::null_mut();
        let code = lookup(&mut entry, buffer.as_mut_ptr().cast::<c_char>(), size, &mut found);
        if code == libc::ERANGE && size < LAST_BUFFER {
            size *= 2;
            continue;
        }
        if code != 0 {
            return Err(io::Error::from_raw_os_error(code));
        }
        if found.is_null() {
            return Ok(None);
        }
        // SAFETY: a found entry's name is a terminated string in `buffer`, which lives to the end of this scope.
        return Ok(Some((entry.pw_uid, unsafe { text(entry.pw_name) }, entry.pw_gid)));
    }
}

/// Whether an account other than `running` and root has `gid` as its primary group, or on macOS belongs to it as the
/// directory counts membership, among the accounts the directory lists. An error when the walk never meets `running`
/// though the directory names that account: the directory does not list every account then, so an account it leaves
/// out could belong to the group. A process whose user the directory does not name at all, as a container started
/// with a bare user number runs, is never met; the walk is reached for it only where every source is local, and so
/// whole.
fn accounts_in(gid: u32, running: u32) -> io::Result<bool> {
    let named = primary_group(running)?.is_some();
    let _walk = ACCOUNT_WALK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    #[cfg(target_os = "macos")]
    let group = directory::group_uuid(gid)?;
    // SAFETY: the cursor is this process's own, held under the lock for the whole walk and closed below.
    unsafe { libc::setpwent() };
    let mut ended = false;
    let listed = std::iter::from_fn(|| {
        if ended {
            return None;
        }
        // SAFETY: the lock is held and the cursor open; a found entry is read below, before the next call.
        let entry = unsafe { next_entry(libc::getpwent) };
        ended = !matches!(entry, Some(Ok(_)));
        // SAFETY: a returned entry is a valid `passwd` until the next call on the cursor.
        entry.map(|read| read.map(|entry| unsafe { ((*entry).pw_uid, (*entry).pw_gid) }))
    });
    #[cfg(target_os = "macos")]
    let others = others_among(listed, gid, running, named, |uid| directory::is_member(uid, &group));
    #[cfg(not(target_os = "macos"))]
    let others = others_among(listed, gid, running, named, |_| Ok(false));
    // SAFETY: closes the cursor this walk opened, also when a membership check failed.
    unsafe { libc::endpwent() };
    others
}

/// [`accounts_in`] over the `listed` accounts, each its user id and primary group or the error that ended the list,
/// with `counted_in` telling whether the directory counts an account in the group otherwise, and `named` whether the
/// directory names `running`. Each account is asked about once, also one listed twice, as macOS lists its local ones.
/// A list that ends in an error cannot be read.
fn others_among(
    listed: impl Iterator<Item = io::Result<(u32, u32)>>,
    gid: u32,
    running: u32,
    named: bool,
    mut counted_in: impl FnMut(u32) -> io::Result<bool>,
) -> io::Result<bool> {
    let mut met_running = false;
    let mut seen = std::collections::HashSet::new();
    for account in listed {
        let (uid, primary) = account?;
        if uid == running {
            met_running = true;
            continue;
        }
        if uid == 0 || !seen.insert(uid) {
            continue;
        }
        if primary == gid || counted_in(uid)? {
            return Ok(true);
        }
    }
    if named && !met_running {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "the account directory does not list its accounts, so who else belongs to the group cannot be read",
        ));
    }
    Ok(false)
}

/// This thread's `errno`.
#[cfg(target_os = "linux")]
fn errno() -> *mut libc::c_int {
    // SAFETY: returns this thread's own `errno`, valid for the thread's life.
    unsafe { libc::__errno_location() }
}

/// This thread's `errno`.
#[cfg(not(target_os = "linux"))]
fn errno() -> *mut libc::c_int {
    // SAFETY: returns this thread's own `errno`, valid for the thread's life.
    unsafe { libc::__error() }
}

/// A terminated C string as text, with any byte that is not UTF-8 replaced.
///
/// # Safety
///
/// `pointer` is a valid terminated string.
pub(super) unsafe fn text(pointer: *const c_char) -> String {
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
        /// Writes the directory identifier of the user `uid` to `uu`; 0 on success.
        fn mbr_uid_to_uuid(uid: u32, uu: *mut u8) -> c_int;
        /// Writes the directory identifier of the group `gid` to `uu`; 0 on success.
        fn mbr_gid_to_uuid(gid: u32, uu: *mut u8) -> c_int;
        /// Sets `ismember` to 1 where `user` belongs to `group`, nested groups included; 0 on success.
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

#[cfg(test)]
mod tests {
    use super::{GroupReach, is_private_group, judged, others_among};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// The reported case: a directory lists only the running account 1000, and answers a lookup of account 1001, whose
    /// primary group is the folder's group 100, without listing it. The walk meets the running account and finds no
    /// other, so its answer is not trusted on a host with a directory service: the group `users` counts as others
    /// there, and the walk is not made.
    #[test]
    fn a_walk_that_leaves_an_account_out_is_trusted_only_where_it_can_be() -> TestResult {
        let walk = || others_among([Ok((1000, 100))].into_iter(), 100, 1000, true, |_| Ok(false));
        assert!(!walk()?);
        let unwalked = || -> std::io::Result<bool> { Err(std::io::Error::other("the walk was made")) };
        let shared = judged(
            false,
            || Ok(is_private_group("users", 100, Some(&("alice".to_owned(), 100)))),
            || false,
            unwalked,
        )?;
        assert_eq!(shared, GroupReach::Unlisted);
        assert_eq!(judged(false, || Ok(false), || true, walk)?, GroupReach::Alone);
        assert_eq!(judged(false, || Ok(true), || false, walk)?, GroupReach::Alone);
        assert_eq!(judged(false, || Ok(true), || true, || Ok(true))?, GroupReach::Members);
        let unasked = || -> std::io::Result<bool> { Err(std::io::Error::other("asked")) };
        assert_eq!(judged(true, unasked, || false, unwalked)?, GroupReach::Members);
        let alice = ("alice".to_owned(), 1000);
        assert!(!is_private_group("staff", 20, Some(&alice)));
        assert!(is_private_group("alice", 1000, Some(&alice)));
        // A group that bears the account's name but is not its primary group is not its own.
        assert!(!is_private_group("alice", 1500, Some(&alice)));
        assert!(!is_private_group("alice", 1000, None));
        Ok(())
    }

    /// The walk finds another account by its primary group or by the directory's count, asks about an account listed
    /// twice once, passes over root, and cannot answer when it never meets a running account the directory names or its
    /// list ends in an error. A running account the directory does not name, as a container's bare user number, is
    /// never met, and the walk still answers.
    #[test]
    fn the_walk_finds_other_accounts_and_refuses_a_partial_list() -> TestResult {
        assert!(others_among(
            [Ok((1000, 100)), Ok((0, 100)), Ok((1001, 100))].into_iter(),
            100,
            1000,
            true,
            |_| Ok(false)
        )?);
        let mut asked = Vec::new();
        let counted = others_among(
            [Ok((1001, 5)), Ok((1001, 5)), Ok((1000, 100))].into_iter(),
            100,
            1000,
            true,
            |uid| {
                asked.push(uid);
                Ok(false)
            },
        )?;
        assert!(!counted);
        assert_eq!(asked, [1001]);
        assert!(others_among(
            [Ok((1000, 100)), Ok((1002, 7))].into_iter(),
            100,
            1000,
            true,
            |uid| Ok(uid == 1002)
        )?);
        let partial = others_among([Ok((1001, 5))].into_iter(), 100, 1000, true, |_| Ok(false))
            .err()
            .ok_or("a walk that never met the running account was trusted")?;
        assert_eq!(partial.kind(), std::io::ErrorKind::Unsupported);
        assert!(!others_among([Ok((1001, 5))].into_iter(), 100, 4242, false, |_| Ok(
            false
        ))?);
        assert!(others_among([Ok((1001, 100))].into_iter(), 100, 4242, false, |_| Ok(
            false
        ))?);
        let failed = [Ok((1000, 100)), Err(std::io::Error::from_raw_os_error(libc::EIO))];
        let broken = others_among(failed.into_iter(), 100, 1000, true, |_| Ok(false))
            .err()
            .ok_or("a walk that ended in an error was trusted")?;
        assert_eq!(broken.raw_os_error(), Some(libc::EIO));
        Ok(())
    }
}
