//! Which other accounts the access list of a file or folder lets change it, and the command that ends that.
//!
//! The list is read entry by entry and not as text, because the text spells the same rights in several ways.

use super::{
    ACCESS, ADMINISTRATORS, Allocated, GetCurrentProcess, GetSecurityDescriptorDacl, TOKEN_USER, account, check,
    identifier, security,
};
use std::ffi::c_void;
use std::io;

/// Every right that changes a file or folder, what a folder holds, or who may do so: `FILE_WRITE_DATA` (add a file),
/// `FILE_APPEND_DATA` (add a folder), `FILE_WRITE_EA`, `FILE_DELETE_CHILD`, `FILE_WRITE_ATTRIBUTES`, `DELETE`,
/// `WRITE_DAC`, `WRITE_OWNER`, `GENERIC_ALL` and `GENERIC_WRITE`.
const CHANGES: u32 = 0x2 | 0x4 | 0x10 | 0x40 | 0x100 | 0x1_0000 | 0x4_0000 | 0x8_0000 | 0x1000_0000 | 0x4000_0000;
/// Every right over a folder that lets an account take away what the folder holds, or give itself that right:
/// `FILE_DELETE_CHILD`, `WRITE_DAC`, `WRITE_OWNER` and `GENERIC_ALL`.
const REPLACES: u32 = 0x40 | 0x4_0000 | 0x8_0000 | 0x1000_0000;
/// `INHERIT_ONLY_ACE`: the entry is only passed on, and says nothing about the folder itself.
const ONLY_PASSED_ON: u8 = 0x8;
/// The system itself (`SECURITY_LOCAL_SYSTEM_RID`).
const SYSTEM: &str = "S-1-5-18";
/// The installer service of Windows (`NT SERVICE\TrustedInstaller`), which owns the system's own folders.
const INSTALLER: &str = "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";
/// Everyone, whom a missing list lets in.
const EVERYONE: &str = "S-1-1-0";
/// `CREATOR OWNER` and `OWNER RIGHTS`: they stand for the account that owns the object, which is judged by itself.
const OWNERS: [&str; 2] = ["S-1-3-0", "S-1-3-4"];
/// App packages and app capabilities. Windows lets an app through only where the account it runs as is let through
/// too, so an entry for one gives no other account anything.
const APPS: [&str; 2] = ["S-1-15-2-", "S-1-15-3-"];
/// `AclSizeInformation`.
const SIZE_INFORMATION: i32 = 2;
/// `ACCESS_ALLOWED_ACE_TYPE` and `ACCESS_ALLOWED_CALLBACK_ACE_TYPE`: the entries that hold a mask and an account.
const ALLOWED: [u8; 2] = [0, 9];
/// The kinds of entries that only refuse: plain, for an object, with a condition, and both.
const DENIED: [u8; 4] = [1, 6, 10, 12];

/// `ACL_SIZE_INFORMATION`.
#[repr(C)]
#[derive(Default)]
struct ListSize {
    entries: u32,
    used: u32,
    free: u32,
}

/// The start of `ACCESS_ALLOWED_ACE`; the account's identifier begins at `account`.
#[repr(C)]
struct Entry {
    kind: u8,
    flags: u8,
    size: u16,
    rights: u32,
    account: u32,
}

#[link(name = "advapi32")]
unsafe extern "system" {
    /// Write the information of `class` about a list, such as how many entries it has; 0 on failure.
    fn GetAclInformation(list: *const c_void, information: *mut ListSize, size: u32, class: i32) -> i32;
    /// Point `entry` at the entry `index` inside a list; 0 on failure.
    fn GetAce(list: *const c_void, index: u32, entry: *mut *const Entry) -> i32;
}

/// The accounts other than this process's user, the system, its installer service and the administrators that the
/// access list of `path` lets change it, each once.
pub(in crate::ownership) fn others_who_may_change(path: &str) -> io::Result<Vec<String>> {
    // SAFETY: the call returns a constant that stands for this process.
    let user = account(unsafe { GetCurrentProcess() }, TOKEN_USER)?;
    changers(&security(path, ACCESS)?, &user)
}

/// The accounts, of those [`others_who_may_change`] judges, that the access list of the folder `path` lets remove or
/// rename what the folder holds, whatever that allows itself.
pub(in crate::ownership) fn others_who_may_replace(path: &str) -> io::Result<Vec<String>> {
    // SAFETY: the call returns a constant that stands for this process.
    let user = account(unsafe { GetCurrentProcess() }, TOKEN_USER)?;
    replacers(&security(path, ACCESS)?, &user)
}

/// The accounts, of those [`changers`] judges, that the list in `descriptor` lets remove what its folder holds. An
/// entry that is only passed on does not count.
fn replacers(descriptor: &Allocated, user: &str) -> io::Result<Vec<String>> {
    allowed(descriptor, user, |flags, rights| {
        flags & ONLY_PASSED_ON == 0 && rights & REPLACES != 0
    })
}

/// The accounts other than `user`, the system, its installer service and the administrators that the list in
/// `descriptor` lets change its object. An entry that is only passed on to what a folder holds counts, and so does one
/// that another entry refuses in part. A missing list is everyone.
pub(super) fn changers(descriptor: &Allocated, user: &str) -> io::Result<Vec<String>> {
    allowed(descriptor, user, |_, rights| rights & CHANGES != 0)
}

/// The accounts other than `user`, the system, its installer service and the administrators that have an entry in the
/// list of `descriptor` whose flags and rights `counts` accepts, each once. A missing list is everyone.
fn allowed(descriptor: &Allocated, user: &str, counts: impl Fn(u8, u32) -> bool) -> io::Result<Vec<String>> {
    let (mut present, mut list, mut defaulted) = (0, std::ptr::null_mut(), 0);
    // SAFETY: the descriptor is valid and every output is writable.
    check(unsafe { GetSecurityDescriptorDacl(descriptor.0, &raw mut present, &raw mut list, &raw mut defaulted) })?;
    if present == 0 || list.is_null() {
        return Ok(vec![EVERYONE.to_owned()]);
    }
    let mut size = ListSize::default();
    let bytes = u32::try_from(size_of::<ListSize>()).map_err(io::Error::other)?;
    // SAFETY: the list lies inside the descriptor, and the output is writable for the size given.
    check(unsafe { GetAclInformation(list, &raw mut size, bytes, SIZE_INFORMATION) })?;
    let mut found = Vec::new();
    for index in 0..size.entries {
        let mut entry = std::ptr::null();
        // SAFETY: the list is valid and has more than `index` entries, and the output is one writable pointer.
        check(unsafe { GetAce(list, index, &raw mut entry) })?;
        // SAFETY: every entry starts with its kind and flags, and entries are aligned to four bytes.
        let (kind, flags) = unsafe { ((*entry).kind, (*entry).flags) };
        if DENIED.contains(&kind) {
            continue;
        }
        if !ALLOWED.contains(&kind) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("the access list has an entry of the unknown kind {kind}"),
            ));
        }
        // SAFETY: an entry of these kinds holds its rights here.
        if !counts(flags, unsafe { (*entry).rights }) {
            continue;
        }
        // SAFETY: an entry of these kinds ends with a valid identifier that begins at `account`.
        let account = identifier(unsafe { (&raw const (*entry).account).cast() })?;
        let own = account == user || [SYSTEM, INSTALLER, ADMINISTRATORS].contains(&account.as_str());
        let stands_for_own = OWNERS.contains(&account.as_str()) || APPS.iter().any(|app| account.starts_with(app));
        if !own && !stands_for_own && !found.contains(&account) {
            found.push(account);
        }
    }
    Ok(found)
}

/// The command, for the Command Prompt and for PowerShell, after which only this process's user reaches the folder
/// `path` and what takes its list from it. `others` are the accounts [`others_who_may_change`] found.
///
/// The folder stops taking entries from its parent, the user gets full access, and the entries set on the folder for
/// `others` go. The command needs no elevation where the user owns the folder. Accounts are numbers, since their names
/// differ by the language of Windows. `icacls` finds no folder whose quoted name ends with `\`.
pub fn private_command(path: &str, others: &[String]) -> io::Result<String> {
    // SAFETY: the call returns a constant that stands for this process.
    let user = account(unsafe { GetCurrentProcess() }, TOKEN_USER)?;
    let path = path.replace('/', r"\");
    let path = path.trim_end_matches('\\');
    let mut command = format!("icacls \"{path}\" /inheritance:r /grant:r \"*{user}:(OI)(CI)F\"");
    if !others.is_empty() {
        command.push_str(" /remove:g");
    }
    for other in others {
        command.push_str(" *");
        command.push_str(other);
    }
    Ok(command)
}

#[cfg(test)]
mod tests {
    use super::super::{TOKEN_USER, access_list, account, descriptor, only_owner_reaches};
    use super::{INSTALLER, changers, others_who_may_change, private_command, replacers};
    use std::io;
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    /// What a fallible test returns.
    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// An account of no machine.
    const OTHER: &str = "S-1-5-21-1-2-3-1001";

    /// This process's user.
    fn user() -> io::Result<String> {
        // SAFETY: the call returns a constant that stands for this process.
        account(unsafe { super::GetCurrentProcess() }, TOKEN_USER)
    }

    /// The list that a folder made by hand takes from a profile names nobody else; the one of a drive's root does.
    /// Each right that changes something counts by itself, also where it is only passed on, and reading never does.
    #[test]
    fn a_list_names_who_else_may_change() -> TestResult {
        let user = user()?;
        let own = format!("(A;OICI;FA;;;{user})");
        let found =
            |entries: &str| -> io::Result<Vec<String>> { changers(&descriptor(&format!("D:{entries}"))?, &user) };
        assert!(found(&format!("(A;OICIID;FA;;;SY)(A;OICIID;FA;;;BA){own}"))?.is_empty());
        assert_eq!(
            found(
                "(A;OICIID;FA;;;BA)(A;OICIID;FA;;;SY)(A;OICIID;0x1200a9;;;BU)(A;ID;0x1301bf;;;AU)(A;OICIIOID;SDGXGWGR;;;AU)"
            )?,
            ["S-1-5-11"]
        );
        for right in [
            "0x2",
            "0x4",
            "0x10",
            "0x40",
            "0x100",
            "0x10000",
            "0x40000",
            "0x80000",
            "0x10000000",
            "0x40000000",
            "FA",
        ] {
            for flags in ["", "OICIIO"] {
                let list = format!("{own}(A;{flags};{right};;;{OTHER})");
                assert_eq!(found(&list)?, [OTHER], "{list}");
            }
        }
        // The system's own folders, such as `C:\Program Files`, name the installer service.
        assert!(found(&format!("(A;CIIO;GA;;;{INSTALLER})(A;;0x1301bf;;;{INSTALLER})"))?.is_empty());
        for right in ["FR", "FX", "0x1200a9", "GR", "GX", "RC"] {
            assert!(found(&format!("{own}(A;OICI;{right};;;WD)"))?.is_empty(), "{right}");
        }
        // A refusal alone gives nothing, and one beside an entry does not take the entry's other rights away.
        assert!(found(&format!("(D;;FA;;;WD){own}"))?.is_empty());
        assert_eq!(
            found(&format!("(D;;0x2;;;WD){own}(A;;FA;;;WD)(A;;FA;;;BU)"))?,
            ["S-1-1-0", "S-1-5-32-545"]
        );
        // An entry with a condition counts whatever the condition says.
        assert_eq!(found(&format!("(XA;;FA;;;{OTHER};(Member_of {{SID(BA)}}))"))?, [OTHER]);
        Ok(())
    }

    /// The list Windows gives a drive's root lets nobody else take away what the root holds. One that gives everyone
    /// the whole drive does, and so does one that lets others decide who may; an entry only passed on does not.
    #[test]
    fn a_list_names_who_else_may_replace_what_a_folder_holds() -> TestResult {
        let user = user()?;
        let found = |list: &str| -> io::Result<Vec<String>> { replacers(&descriptor(&format!("D:{list}"))?, &user) };
        let system = "(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)";
        assert!(found(&format!("{system}(A;OICIIO;SDGXGWGR;;;AU)(A;;LC;;;AU)"))?.is_empty());
        assert!(found(&format!("{system}(A;OICI;0x1301bf;;;AU)(A;OICIIO;FA;;;WD)"))?.is_empty());
        for right in ["FA", "GA", "DT", "WD", "WO"] {
            assert_eq!(
                found(&format!("{system}(A;OICI;{right};;;WD)"))?,
                ["S-1-1-0"],
                "{right}"
            );
        }
        assert_eq!(found("NO_ACCESS_CONTROL")?, ["S-1-1-0"]);
        Ok(())
    }

    /// The owner's own names and apps are no other account; the creator's group is. A missing list is everyone, and an
    /// empty one is nobody.
    #[test]
    fn a_list_without_accounts_is_read_for_what_it_means() -> TestResult {
        let user = user()?;
        let found = |list: &str| -> io::Result<Vec<String>> { changers(&descriptor(list)?, &user) };
        assert!(found("D:(A;OICIIO;GA;;;CO)(A;;FA;;;OW)(A;;FA;;;AC)(A;;FA;;;S-1-15-3-1)")?.is_empty());
        assert_eq!(found("D:(A;OICIIO;GA;;;CG)")?, ["S-1-3-1"]);
        assert_eq!(found("D:NO_ACCESS_CONTROL")?, ["S-1-1-0"]);
        assert_eq!(found(&format!("O:{user}"))?, ["S-1-1-0"]);
        assert!(found("D:P")?.is_empty());
        Ok(())
    }

    /// The command as it is printed makes the folder private in both shells, with what it holds, whether the other
    /// accounts came from the parent folder or were let in on the folder itself.
    #[test]
    fn the_command_makes_a_folder_private() -> TestResult {
        let root = incan_stdlib_tempfile::tempdir()?;
        let grant = |folder: &std::path::Path, entries: &[&str]| -> TestResult {
            let granted = Command::new("icacls")
                .arg(folder)
                .arg("/grant")
                .args(entries)
                .output()?;
            assert!(granted.status.success());
            Ok(())
        };
        grant(root.path(), &["*S-1-5-11:(OI)(CI)M", "*S-1-5-32-545:(OI)(CI)(IO)F"])?;
        for shell in ["cmd", "powershell"] {
            for set in [false, true] {
                let folder = root.path().join(format!("{shell} {set} é"));
                std::fs::create_dir(&folder)?;
                if set {
                    grant(&folder, &["*S-1-1-0:F", "*S-1-5-11:(OI)(CI)M"])?;
                }
                std::fs::write(folder.join("file"), "x")?;
                let name = folder.to_str().ok_or("not Unicode")?;
                let others = others_who_may_change(name)?;
                assert!(others.len() == if set { 3 } else { 2 }, "{others:?}");
                // As a developer may have written the folder.
                let line = private_command(&format!("{}/", name.replace('\\', "/")), &others)?;
                let ran = if shell == "cmd" {
                    Command::new(shell).raw_arg(format!("/d /c \"{line}\"")).output()?
                } else {
                    Command::new(shell).args(["-NoProfile", "-Command", &line]).output()?
                };
                assert!(
                    ran.status.success(),
                    "{shell}: {}",
                    String::from_utf8_lossy(&ran.stderr)
                );
                assert!(
                    others_who_may_change(name)?.is_empty(),
                    "{shell}: {}",
                    access_list(name)?
                );
                assert!(only_owner_reaches(name)?);
                assert!(only_owner_reaches(folder.join("file").to_str().ok_or("not Unicode")?)?);
            }
        }
        Ok(())
    }
}
