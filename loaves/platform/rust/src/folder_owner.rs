//! A home, a bakery and every folder in them are used by the user who owns them, checked in one place.
//!
//! A process whose user does not own its home would either change another user's files (a privileged process, which
//! leaves files that user can no longer change) or fail midway at the first folder it may not change. Both are refused
//! before anything is read or started, with the cause and the remedy. A folder that does not exist yet passes: the
//! first command that writes into it creates it through [`make_own_folder`], so its user owns it, even on Windows where
//! everything an elevated process creates belongs to the Administrators group.
//!
//! Whoever may replace a folder on the way to it could swap the whole home after the check, so the folders that hold it
//! are judged too, as ssh judges the folders that hold a user's keys: each belongs to this user or to the system, and
//! none lets others replace what it holds. On Unix the same holds for each folder that holds a link on the way to it.
//! On Unix a group counts among the others unless no account besides this user and root is found in it, and that answer
//! is trusted only on a host whose account sources are all local or for the user's private group, the user's primary
//! group named as the user is. So a folder made under a umask of 002 in a user's private group passes, and a folder a
//! shared group such as `users` may change is refused on a host with a directory service. A folder whose group may
//! change it and whose members cannot be read is refused. The caller remembers the identity a check returns and
//! compares it at its next resolution.
//!
//! The routine that creates a home also writes the file [`HOME_MARK`] into it, which says that the folder is a home.

use std::io;
use std::path::{Path, PathBuf};

use incan_std_primitives::file_status::FileStatus;
#[cfg(not(unix))]
use incan_std_primitives::ownership::others_who_may_change;
#[cfg(windows)]
use incan_std_primitives::ownership::others_who_may_replace;

use crate::{EntryStatus, entry_status, own_owner};

#[cfg(unix)]
mod access_list;
#[cfg(unix)]
mod account_sources;
#[cfg(unix)]
mod group_members;
mod refusals;
#[cfg(unix)]
mod unix_changes;

#[cfg(windows)]
use refusals::drive_root;
use refusals::role_name;
use refusals::without_access_lists;
pub use refusals::{foreign_folder, foreign_holder, open_holder, writable_folder};
#[cfg(unix)]
use refusals::{listed_access, modeless_folder, own_open_holder, unreadable_access_list, unreadable_group};

/// The Windows group that owns what an elevated process creates (`DOMAIN_ALIAS_RID_ADMINS`).
const ADMINISTRATORS: &str = "S-1-5-32-544";
/// The user id of root on Unix.
const ROOT: &str = "0";
/// The accounts of the system itself on Windows, which own the folders above a user's profile: the system, the
/// Administrators group and the installer service (`NT SERVICE\TrustedInstaller`), which owns a drive's root.
#[cfg(windows)]
const SYSTEM_ACCOUNTS: [&str; 3] = [
    "S-1-5-18",
    ADMINISTRATORS,
    "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464",
];
/// The file the routine writes into a home it creates, and its one line: the folder is a home of this format.
pub const HOME_MARK: (&str, &str) = ("HOME", "incan.home/1\n");

/// Refuse `folder` unless this process's user owns it, or it does not exist yet, and unless the folders that hold it
/// are this user's or the system's and let nobody else replace it. The result is the folder's identity, from the same
/// observation as its owner, or empty when it does not exist; `role` names it to the developer: `home`, `bakery`,
/// `store`, or any other folder in them.
pub fn require_own_folder(folder: &str, role: &str) -> Result<String, String> {
    let running = own_owner().map_err(|error| format!("cannot read the user of this process: {error}"))?;
    own_folder(folder, role, &running)
}

/// [`require_own_folder`] for the user `running`: the test seam, where a test names a user that owns none of its
/// folders without running as another user.
///
/// A folder whose last component is a link is judged at its target, as a home linked onto another volume is an
/// ordinary setup, and a refusal names the target. A link whose target is missing is refused: nothing creates a
/// folder through it. On Unix the folder that holds each link on the way to `folder`, the last component's included,
/// must hold it as safely as the folders that hold the target, and a refusal of one names `folder` as given. A home,
/// bakery or store that anyone but its owner may change is refused, as ssh refuses such a folder of its own; on
/// Windows one the Administrators group owns passes unchanged where `left_by_administrators` allows it, and a drive's
/// root is refused. A missing folder is judged by the folders that would hold it.
pub fn own_folder(folder: &str, role: &str, running: &str) -> Result<String, String> {
    let named = judged_name(folder);
    let resolved = match std::fs::canonicalize(folder) {
        Ok(resolved) => plain(resolved),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if std::fs::symlink_metadata(folder).is_ok() {
                return Err(format!("{folder} is a link to {named}, which does not exist"));
            }
            let (present, _) = deepest_existing(folder)?;
            trusted_holders(&present, folder, role, running)?;
            trusted_link_holders(folder, role, running)?;
            return Ok(String::new());
        }
        Err(error) => return Err(format!("cannot resolve {folder}: {error}")),
    };
    #[cfg(windows)]
    if left_by_administrators(folder, role, running, ADMINISTRATORS, Administrators::Accept) {
        return folder_identity(folder);
    }
    let identity = judged_folder(&resolved, &named, role, running)?;
    if let Some(holder) = resolved.parent() {
        trusted_holders(holder, &named, role, running)?;
    }
    trusted_link_holders(folder, role, running)?;
    Ok(identity)
}

/// The identity of the folder at `folder`, following a link, as [`require_own_folder`] returns it; empty when nothing
/// is there. A caller compares it with the identity a check returned to see whether the folder was replaced since.
pub fn folder_identity(folder: &str) -> Result<String, String> {
    match FileStatus::of_path(Path::new(folder), true) {
        Ok(status) => Ok(identity(&status)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(format!("cannot read {folder}: {error}")),
    }
}

/// The volume and whole file id of an observation, with `@created` where the filesystem records birth time, so reusing
/// a removed folder's id does not reuse its identity text.
fn identity(status: &FileStatus) -> String {
    let number = match status.file_id_high {
        0 => format!("{}:{}", status.volume, status.file_id),
        high => format!("{}:{}+{high}", status.volume, status.file_id),
    };
    match status.created {
        0 => number,
        created => format!("{number}@{created}"),
    }
}

/// The name a refusal gives `folder`: its target, in the spelling the link records, when its last component is a link,
/// relative targets read from the link's own folder; else `folder` as given.
fn judged_name(folder: &str) -> String {
    let path = Path::new(folder);
    let is_link = std::fs::symlink_metadata(path).is_ok_and(|found| found.file_type().is_symlink());
    let target = if is_link { std::fs::read_link(path).ok() } else { None };
    target.map_or_else(
        || folder.to_owned(),
        |target| {
            path.parent()
                .map_or_else(|| target.clone(), |parent| parent.join(&target))
                .display()
                .to_string()
        },
    )
}

/// Judge the existing folder at the resolved path `resolved`, named `named`, from one observation of the entry itself:
/// a folder, not a link, of `running`, and for a home, bakery or store one nobody else may change. Its identity.
fn judged_folder(resolved: &Path, named: &str, role: &str, running: &str) -> Result<String, String> {
    let path = resolved.display().to_string();
    let found = entry_status(&path).map_err(|error| format!("cannot read {named}: {error}"))?;
    if found.status.link {
        return Err(format!(
            "{named} changed while this command read it; run the same command again"
        ));
    }
    if !found.status.directory {
        return Err(format!("this {} {named} is not a folder", role_name(role)));
    }
    let guarded = matches!(role, "home" | "bakery" | "store");
    #[cfg(windows)]
    if guarded && resolved.parent().is_none() {
        return Err(drive_root(named, role));
    }
    owned_by(&found.owner, named, role, running)?;
    if guarded {
        only_owner_changes(&found, &path, named, role, running)?;
    }
    Ok(identity(&found.status))
}

/// Refuse a folder whose owner `owner` is not `running`.
fn owned_by(owner: &str, named: &str, role: &str, running: &str) -> Result<(), String> {
    if owner == running {
        return Ok(());
    }
    Err(foreign_folder(named, role, owner, running))
}

/// What a command does with a home, bakery or store that the Administrators group owns.
#[cfg(windows)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum Administrators {
    /// A command that only reads uses the folder as it is.
    Accept,
    /// A command that writes makes this process's user its owner first.
    TakeOver,
}

/// Whether the home, bakery or store `folder`, which `administrators` owns, is one that an elevated command of this
/// user left behind, and so may be used; with [`Administrators::TakeOver`] it then belongs to this process's user. The
/// one place that decides it:
///
/// 1. the folders that hold it pass [`trusted_holders`];
/// 2. it is empty, or [`made_by_oven`] knows its contents;
/// 3. the conditions of `take_over_from` hold, among them that nobody else may change it and that no part of `folder`,
///    as it is written, is a link or a drive that stands for a folder.
///
/// Whatever fails or cannot be read is a no, and the ordinary refusal with its remedy follows. `administrators` is the
/// group's account; a test names the owner its folder has.
#[cfg(windows)]
fn left_by_administrators(folder: &str, role: &str, running: &str, administrators: &str, then: Administrators) -> bool {
    use incan_std_primitives::ownership::{take_over_from, would_take_over_from};

    let path = Path::new(folder);
    if !matches!(role, "home" | "bakery" | "store") || crate::path_owner(folder).ok().as_deref() != Some(administrators)
    {
        return false;
    }
    let holders = std::fs::canonicalize(path).is_ok_and(|resolved| {
        plain(resolved)
            .parent()
            .is_some_and(|holder| trusted_holders(holder, folder, role, running).is_ok())
    });
    holders
        && made_by_oven(path, role).unwrap_or(false)
        && match then {
            Administrators::Accept => would_take_over_from(folder, administrators),
            Administrators::TakeOver => take_over_from(folder, administrators),
        }
        .unwrap_or(false)
}

/// Whether `folder` is empty, as Oven creates a home, a bakery and a store, or holds the entry that marks one:
///
/// - a store, and a bakery whose store is the bakery itself: the file `FORMAT` that its first commit places;
/// - a bakery with stores of later generations: a folder `g<number>` that holds that file;
/// - a home: its default bakery, or the file `HOME`.
#[cfg(windows)]
fn made_by_oven(folder: &Path, role: &str) -> io::Result<bool> {
    let marked = |folder: &Path| starts_with(&folder.join("FORMAT"), b"incan.segment-store/");
    let bakery = |folder: &Path| -> io::Result<bool> {
        for entry in std::fs::read_dir(folder)? {
            let entry = entry?;
            let generation = entry
                .file_name()
                .to_str()
                .and_then(|name| name.strip_prefix('g'))
                .is_some_and(|number| !number.is_empty() && number.bytes().all(|digit| digit.is_ascii_digit()));
            if generation && entry.file_type()?.is_dir() && marked(&entry.path()) {
                return Ok(true);
            }
        }
        Ok(marked(folder))
    };
    if std::fs::read_dir(folder)?.next().is_none() {
        return Ok(true);
    }
    match role {
        "store" => Ok(marked(folder)),
        "bakery" => bakery(folder),
        _ => Ok(starts_with(&folder.join("HOME"), b"incan.home/") || bakery(&folder.join("bakery")).unwrap_or(false)),
    }
}

/// Whether `file` is a regular file, not a link, whose contents start with `start`.
#[cfg(windows)]
fn starts_with(file: &Path, start: &[u8]) -> bool {
    use std::io::Read;

    let mut found = vec![0; start.len()];
    std::fs::symlink_metadata(file).is_ok_and(|found| found.is_file())
        && std::fs::File::open(file).is_ok_and(|mut file| file.read_exact(&mut found).is_ok())
        && found == start
}

/// Refuse the folder at `path`, named `named`, when anyone but its owner may change it. On Unix who may is read from
/// `found`, the observation that gave its kind and owner; on Windows from the folder's access list.
fn only_owner_changes(found: &EntryStatus, path: &str, named: &str, role: &str, running: &str) -> Result<(), String> {
    #[cfg(unix)]
    let others = {
        let fixable = unix_changes::keeps_modes(Path::new(path));
        let others = unix_changes::others_who_may_change(found, running)
            .map_err(|unreadable| unreadable_group(None, named, role, &unreadable, fixable))?;
        if !others.is_empty() && !fixable {
            return Err(modeless_folder(named, role, &others));
        }
        if others.is_empty() {
            only_owner_listed(found, path, None, named, role, running)?;
        }
        others
    };
    #[cfg(not(unix))]
    let others = {
        let _ = (found, running);
        others_who_may_change(path).map_err(|error| format!("cannot read who may change {named}: {error}"))?
    };
    if others.is_empty() {
        Ok(())
    } else {
        Err(writable_folder(named, role, &others))
    }
}

/// Refuse the folder at `path` that `found` observed when its access list gives an account besides its owner rights to
/// it, beyond what its mode says; `holder` names it where it holds the folder `named`. A list that cannot be read
/// refuses. Removing the list is a remedy only for a folder of the running user.
#[cfg(unix)]
fn only_owner_listed(
    found: &EntryStatus,
    path: &str,
    holder: Option<&str>,
    named: &str,
    role: &str,
    running: &str,
) -> Result<(), String> {
    // An owner that is no number is nobody the directory knows.
    let owner = found.owner.parse::<u32>().unwrap_or(u32::MAX);
    match access_list::others_listed(Path::new(path), owner) {
        Ok(false) => Ok(()),
        Ok(true) => Err(listed_access(holder, named, role, found.owner == running)),
        Err(error) => Err(unreadable_access_list(holder, named, role, &error)),
    }
}

/// Judge `lowest` and every folder above it, from the root down, as the folders that hold the folder `named`: each
/// belongs to this user or to the system, and nobody else may replace what it holds. On Unix a folder others may
/// change passes when it is sticky, since there only an entry's owner may replace it, and one only its group may
/// change passes (see the module's text). On Windows everyone may add a folder to a drive's root, so the root passes
/// unless its access list lets others replace what it holds.
fn trusted_holders(lowest: &Path, named: &str, role: &str, running: &str) -> Result<(), String> {
    let chain: Vec<&Path> = lowest.ancestors().collect();
    for holder in chain.into_iter().rev() {
        trusted_holder(holder, named, role, running)?;
    }
    Ok(())
}

/// Judge one folder that holds the folder `named`; see [`trusted_holders`].
fn trusted_holder(holder: &Path, named: &str, role: &str, running: &str) -> Result<(), String> {
    let path = holder.display().to_string();
    let found = entry_status(&path).map_err(|error| format!("cannot read {path}, which holds {named}: {error}"))?;
    if found.status.link {
        return Err(format!(
            "{path}, which holds {named}, changed while this command read it; run the same command again"
        ));
    }
    if !found.status.directory {
        return Err(format!(
            "{path} is not a folder, so this {} {named} cannot be in it",
            role_name(role)
        ));
    }
    if found.owner != running && !system_account(&found.owner) {
        return Err(foreign_holder(&path, named, role, &found.owner, running));
    }
    #[cfg(unix)]
    {
        // `chmod` is a remedy only for a folder of this user on a volume that keeps modes.
        let fixable = found.owner == running && unix_changes::keeps_modes(holder);
        let others = unix_changes::others_who_may_replace(&found, running)
            .map_err(|unreadable| unreadable_group(Some(&path), named, role, &unreadable, fixable))?;
        if others.is_empty() {
            return only_owner_listed(&found, &path, Some(&path), named, role, running);
        }
        if fixable {
            return Err(own_open_holder(&path, named, role, &others));
        }
        Err(open_holder(&path, named, role, &others))
    }
    #[cfg(not(unix))]
    {
        #[cfg(windows)]
        let changers = if holder.parent().is_none() {
            others_who_may_replace
        } else {
            others_who_may_change
        };
        #[cfg(not(windows))]
        let changers = others_who_may_change;
        let others = changers(&path).map_err(|error| format!("cannot read who may change {path}: {error}"))?;
        if others.is_empty() {
            Ok(())
        } else {
            Err(open_holder(&path, named, role, &others))
        }
    }
}

/// Judge, as [`trusted_holders`] does, every folder that holds a link on the way to `folder`, naming `folder` as given:
/// whoever may replace what such a folder holds could point the link, and with it every later use of `folder`, at a
/// folder of theirs after the check, though the folders that hold the target are safe. Elsewhere than on Unix nothing
/// is judged here.
fn trusted_link_holders(folder: &str, role: &str, running: &str) -> Result<(), String> {
    #[cfg(unix)]
    {
        let mut holders = Vec::new();
        let start = if Path::new(folder).is_absolute() {
            PathBuf::from("/")
        } else {
            std::env::current_dir().map_err(|error| format!("cannot resolve {folder}: {error}"))?
        };
        follow_links(start, Path::new(folder), &mut holders, &mut 0)
            .map_err(|error| format!("cannot resolve {folder}: {error}"))?;
        for holder in holders {
            trusted_holders(&holder, folder, role, running)?;
        }
    }
    #[cfg(not(unix))]
    let _ = (folder, role, running);
    Ok(())
}

/// The most links one resolution follows, as Linux's own path walk allows.
#[cfg(unix)]
const MOST_LINKS: u32 = 40;

/// Walk `path` from the resolved folder `at` as the system resolves it, following every link, a link in a link's
/// target included, and add the resolved folder that holds each link met to `holders`; `followed` counts the links
/// across the whole walk. The result is where the walk leads; a part that does not exist is taken as written, since
/// nothing below it is a link.
#[cfg(unix)]
fn follow_links(mut at: PathBuf, path: &Path, holders: &mut Vec<PathBuf>, followed: &mut u32) -> io::Result<PathBuf> {
    use std::path::Component;

    for part in path.components() {
        match part {
            Component::Prefix(_) | Component::RootDir => at = PathBuf::from(part.as_os_str()),
            Component::CurDir => {}
            // `at` holds no link, so its parent is the folder `..` leads to.
            Component::ParentDir => {
                at.pop();
            }
            Component::Normal(name) => {
                let entry = at.join(name);
                if !std::fs::symlink_metadata(&entry).is_ok_and(|found| found.file_type().is_symlink()) {
                    at = entry;
                    continue;
                }
                *followed += 1;
                if *followed > MOST_LINKS {
                    return Err(io::Error::from_raw_os_error(libc::ELOOP));
                }
                let target = std::fs::read_link(&entry)?;
                holders.push(at.clone());
                at = follow_links(at, &target, holders, followed)?;
            }
        }
    }
    Ok(at)
}

/// Whether `owner` is the system's own account: root on Unix; on Windows the system, the Administrators group or the
/// installer service.
fn system_account(owner: &str) -> bool {
    #[cfg(windows)]
    return SYSTEM_ACCOUNTS.contains(&owner);
    #[cfg(not(windows))]
    {
        owner == ROOT
    }
}

/// Create `folder` and its missing parents as the own folders of this process's user; see [`make_folder_as`].
pub fn make_own_folder(folder: &str, role: &str) -> Result<String, String> {
    let running = own_owner().map_err(|error| format!("cannot read the user of this process: {error}"))?;
    make_folder_as(folder, role, &running)
}

/// Create `folder` and its missing parents as the own folders of `running`, one level at a time, so that no caller
/// writes into a folder that was not checked after it came to exist, and return its identity. The test seam of
/// [`make_own_folder`].
///
/// 1. The deepest part of `folder` that exists is found and resolved first: a link there leads where it leads, as
///    `/tmp` does on macOS and a home linked onto another volume does, and a link whose target is missing fails.
///    Nothing that exists is changed, except that on Windows a `folder` the Administrators group owns becomes this
///    user's where `left_by_administrators` allows it.
/// 2. That part and every folder above it, and on Unix the folder that holds each link on the way, must hold the new
///    folder safely, as for [`own_folder`], before anything is created: a process running as root creates nothing below
///    a folder another user owns.
/// 3. The missing levels are created below that resolved place, one at a time, each private from its creation: mode
///    0700 in the creating call on Unix, and on Windows owned by the account with an access list for it alone, also
///    when the process runs elevated. Each is read at once without following, kind and owner in one observation: it
///    must be a folder, not a link, belong to `running`, and nobody else may change it. A level that someone else put
///    in its place meanwhile is refused, and nothing is created below it; one that the same user created meanwhile, as
///    a second command does, is used when it passes the same checks.
/// 4. When nothing was missing, `folder` itself must pass [`own_folder`], judged at its resolved place.
pub fn make_folder_as(folder: &str, role: &str, running: &str) -> Result<String, String> {
    let (present, missing) = deepest_existing(folder)?;
    if missing.is_empty() {
        #[cfg(windows)]
        left_by_administrators(folder, role, running, ADMINISTRATORS, Administrators::TakeOver);
        let identity = own_folder(folder, role, running)?;
        if role == "home" {
            mark_home(folder)?;
        }
        return Ok(identity);
    }
    trusted_holders(&present, folder, role, running)?;
    trusted_link_holders(folder, role, running)?;
    let mut level = present;
    let mut made = String::new();
    for name in missing.iter().rev() {
        level.push(name);
        let named = level.display().to_string();
        let created = match create_level(&level) {
            Ok(()) => true,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => false,
            Err(error) if error.kind() == io::ErrorKind::Unsupported => {
                return Err(without_access_lists(&named, role, &error));
            }
            Err(error) => return Err(format!("cannot create {named}: {error}")),
        };
        #[cfg(unix)]
        let judged = created_level(&named, role, running)
            .map_err(|refused| kept_no_mode(&named, role, created).unwrap_or(refused));
        #[cfg(not(unix))]
        let judged = {
            let _ = created;
            created_level(&named, role, running)
        };
        made = judged?;
    }
    if role == "home" {
        mark_home(&level.display().to_string())?;
    }
    Ok(made)
}

/// The deepest part of `folder` that exists, resolved, and the names of the missing levels below it, deepest first. A
/// link whose target is missing fails.
fn deepest_existing(folder: &str) -> Result<(PathBuf, Vec<std::ffi::OsString>), String> {
    let mut missing: Vec<std::ffi::OsString> = Vec::new();
    let mut present = Path::new(folder);
    while !present.exists() {
        if std::fs::symlink_metadata(present).is_ok() {
            let shown = present.display().to_string();
            return Err(format!(
                "{shown} is a link to {}, which does not exist",
                judged_name(&shown)
            ));
        }
        let (Some(parent), Some(name)) = (present.parent(), present.file_name()) else {
            return Err(format!("cannot create {folder}: no part of it exists"));
        };
        missing.push(name.to_owned());
        present = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
    }
    let resolved =
        std::fs::canonicalize(present).map_err(|error| format!("cannot resolve {}: {error}", present.display()))?;
    Ok((plain(resolved), missing))
}

/// A resolved path in the spelling the developer gave: Windows resolves to the `\\?\` form, which other programs
/// and messages do not use, so a drive path loses that prefix. Elsewhere the path is unchanged.
fn plain(resolved: PathBuf) -> PathBuf {
    #[cfg(windows)]
    if let Some(text) = resolved.to_str()
        && let Some(drive) = text.strip_prefix(r"\\?\")
        && drive.as_bytes().get(1) == Some(&b':')
    {
        return PathBuf::from(drive);
    }
    resolved
}

/// Create one folder whose parent exists, private from its creation: with mode 0700 in the call itself on Unix, owned
/// by the account with an access list for it alone on Windows, also when the process runs elevated. A Windows volume
/// that keeps no access lists is [`io::ErrorKind::Unsupported`].
fn create_level(level: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        let name = level
            .to_str()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "a folder name that is not Unicode"))?;
        incan_std_primitives::ownership::create_private_folder(name)
    }
    #[cfg(not(windows))]
    {
        #[cfg(unix)]
        return std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700).create(level);
        #[cfg(not(unix))]
        std::fs::create_dir(level)
    }
}

/// Check a level this call created, or that appeared in its place, from one observation that does not follow a link:
/// a folder, not a link, of `running`, that nobody else may change. Its identity. On Windows the same observation shows
/// where the level lies: in a folder that others may change, one of them could have put a junction in the place of a
/// level above, and the new level would lie in a folder of theirs. Such a level is refused and left where it is.
fn created_level(name: &str, role: &str, running: &str) -> Result<String, String> {
    #[cfg(windows)]
    let found = {
        let (found, elsewhere) = incan_std_primitives::ownership::entry_and_place(name)
            .map_err(|error| format!("cannot read {name}: {error}"))?;
        if let Some(place) = elsewhere {
            return Err(format!(
                "{name} lies in {}, because a folder on the way was replaced by a link while this command created it; \
                 remove both, then run the same command again",
                place.display()
            ));
        }
        found
    };
    #[cfg(not(windows))]
    let found = entry_status(name).map_err(|error| format!("cannot read {name}: {error}"))?;
    if found.status.link || !found.status.directory {
        return Err(format!(
            "{name} was replaced by a link or a file while this command created it; remove it, then run the same \
             command again"
        ));
    }
    owned_by(&found.owner, name, role, running)?;
    only_owner_changes(&found, name, name, role, running)?;
    Ok(identity(&found.status))
}

/// For a level this call created with mode 0700 that is refused, the refusal that names its cause when the level shows
/// write bits for its group or others: the volume does not keep the mode it was given, so `chmod` cannot help either.
/// None where the level was there already, keeps its mode, or cannot be read.
#[cfg(unix)]
fn kept_no_mode(level: &str, role: &str, created: bool) -> Option<String> {
    let mode = entry_status(level).ok()?.status.mode;
    let words = [(0o020, "its group"), (0o002, "others")]
        .into_iter()
        .filter(|(bit, _)| mode & bit != 0)
        .map(|(_, who)| who.to_owned())
        .collect::<Vec<_>>();
    (created && !words.is_empty()).then(|| modeless_folder(level, role, &words))
}

/// Make [`HOME_MARK`] whole in the home `home` that this user's routine created or judged.
///
/// A mark that is already whole is only read. A missing one, and one whose content is anything else, as an empty one
/// that a process ending midway would have left, is written whole to a private name in the home and moved into place
/// in one step, so a reader finds no mark or the whole one.
fn mark_home(home: &str) -> Result<(), String> {
    let (name, line) = HOME_MARK;
    let mark = Path::new(home).join(name);
    let shown = mark.display().to_string();
    if std::fs::read(&mark).is_ok_and(|found| found == line.as_bytes()) {
        return Ok(());
    }
    let staged = Path::new(home).join(staged_mark_name(name));
    let written = write_staged_mark(&staged, line)
        .and_then(|()| incan_std_primitives::held_files::replace_file_when_free(&staged, &mark));
    written.map_err(|error| {
        let _ = std::fs::remove_file(&staged);
        format!("cannot write {shown}: {error}")
    })
}

/// A private name in the home for a mark being written, apart from any other process's and from this one's others.
fn staged_mark_name(name: &str) -> String {
    static WRITTEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let count = WRITTEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!(".{name}.{}.{count}", std::process::id())
}

/// Write `line` into the new private file `staged`, closed before it is moved.
fn write_staged_mark(staged: &Path, line: &str) -> io::Result<()> {
    let mut file = incan_std_primitives::ownership::create_private(&staged.display().to_string())?;
    std::io::Write::write_all(&mut file, line.as_bytes())
}

#[cfg(all(test, unix))]
mod unix_tests;

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::refusals::{as_root, started_through_sudo};
    #[cfg(unix)]
    use super::writable_folder;
    use super::{
        created_level, folder_identity, foreign_folder, foreign_holder, make_folder_as, make_own_folder, open_holder,
        own_folder, require_own_folder,
    };
    use crate::own_owner;

    pub(super) type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A new folder of this test alone, made private in the call that creates it: one that is already there, which
    /// another user could have put in the shared temporary folder, fails the test instead of being used.
    pub(super) fn fresh_folder(name: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
        let folder = std::env::temp_dir().join(format!("incan-{name}-{}", std::process::id()));
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700).create(&folder)?;
        #[cfg(not(unix))]
        std::fs::create_dir(&folder)?;
        Ok(folder)
    }

    /// Run `body` with a fresh folder and its text, then remove the folder.
    pub(super) fn in_fresh(name: &str, body: impl FnOnce(&Path, &str) -> TestResult) -> TestResult {
        let folder = fresh_folder(name)?;
        let result = folder
            .to_str()
            .ok_or_else(|| "not Unicode".into())
            .and_then(|path| body(&folder, path));
        #[cfg(unix)]
        set_mode(&folder, 0o700)?;
        std::fs::remove_dir_all(&folder)?;
        result
    }

    /// The text of a path.
    pub(super) fn text(path: &Path) -> Result<&str, Box<dyn std::error::Error>> {
        Ok(path.to_str().ok_or("not Unicode")?)
    }

    /// The mode bits of `path`, following a link.
    #[cfg(unix)]
    pub(super) fn mode(path: &Path) -> Result<u32, Box<dyn std::error::Error>> {
        use std::os::unix::fs::PermissionsExt;
        Ok(std::fs::metadata(path)?.permissions().mode() & 0o7777)
    }

    /// Set the mode bits of `path`.
    #[cfg(unix)]
    pub(super) fn set_mode(path: &Path, bits: u32) -> TestResult {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(bits))?;
        Ok(())
    }

    /// A folder of this process's user passes, a missing one in this user's folders passes, and a user that owns
    /// neither is refused with the folder's role and the variable that selects another.
    #[test]
    fn a_folder_of_another_user_is_refused_and_a_missing_one_passes() -> TestResult {
        in_fresh("folder-owner", |_, path| {
            require_own_folder(path, "home")?;
            own_folder(path, "home", &own_owner()?)?;
            assert_eq!(own_folder(&format!("{path}/missing"), "home", &own_owner()?)?, "");
            let refused = own_folder(path, "home", "someone-else")
                .err()
                .ok_or("a folder of another user passed")?;
            assert!(
                refused.starts_with(&format!("this home {path} belongs to the user ")),
                "{refused}"
            );
            assert!(refused.ends_with(", not to someone-else; make it yours, or set INCAN_HOME to a home you own"));
            let store = own_folder(path, "store", "someone-else")
                .err()
                .ok_or("a store of another user passed")?;
            assert!(store.ends_with("set INCAN_BAKERY to a bakery you own"), "{store}");
            Ok(())
        })
    }

    /// A missing home in a folder another ordinary user owns is refused before anything is made, naming that folder
    /// and its owner: that user could replace the home once it exists. The seam names a user that owns none of this
    /// test's folders, so the first folder of the real user on the way down is the one named. Run as root, whose
    /// folders are the system's, it has no such folder and checks nothing.
    #[test]
    fn a_home_in_a_folder_of_another_user_is_refused() -> TestResult {
        in_fresh("foreign-holder", |root, _| {
            let folder = root.join("home");
            let owner = own_owner()?;
            // Root's folders are the system's, which hold a home of any user.
            if owner == "0" {
                return Ok(());
            }
            for refused in [
                own_folder(text(&folder)?, "home", "someone-else"),
                make_folder_as(text(&folder)?, "home", "someone-else"),
            ] {
                let refused = refused.err().ok_or("a home in another user's folder passed")?;
                assert!(refused.starts_with("the folder "), "{refused}");
                assert!(
                    refused.ends_with(&format!(
                        ", which holds this home {}, belongs to the user {owner}, who could replace the home; set \
                         INCAN_HOME to a home in a folder of your own",
                        folder.display()
                    )),
                    "{refused}"
                );
            }
            assert!(!folder.exists(), "a home was created in another user's folder");
            Ok(())
        })
    }

    /// A process running as root creates nothing below a folder another user owns, and says what to do as root.
    #[test]
    fn root_creates_nothing_below_a_folder_of_another_user() -> TestResult {
        in_fresh("root-below-user", |root, _| {
            let owner = own_owner()?;
            if owner == "0" {
                return Ok(());
            }
            let folder = root.join("home").join("bakery");
            let refused = make_folder_as(text(&folder)?, "bakery", "0")
                .err()
                .ok_or("root created below another user's folder")?;
            assert!(
                refused.ends_with(&format!(
                    ", which holds this bakery {}, belongs to the user {owner} and this command runs as root; {}",
                    folder.display(),
                    as_root(started_through_sudo(), "bakery", " in a folder")
                )),
                "{refused}"
            );
            assert!(
                !root.join("home").exists(),
                "root created a level below another user's folder"
            );
            Ok(())
        })
    }

    /// Every level a call creates belongs to this process's user and is private from its creation; making it again
    /// changes nothing, and a final folder that existed keeps its mode. The identity a call returns is the folder's.
    #[test]
    fn a_made_folder_is_this_users_own() -> TestResult {
        in_fresh("made-folder", |root, _| {
            let folder = root.join("home").join("bakery");
            let path = text(&folder)?;
            let made = make_own_folder(path, "bakery")?;
            assert_eq!(make_own_folder(path, "bakery")?, made);
            assert_eq!(folder_identity(path)?, made);
            for level in [root.join("home"), folder.clone()] {
                assert_eq!(crate::path_owner(text(&level)?)?, own_owner()?);
                #[cfg(unix)]
                assert_eq!(mode(&level)?, 0o700, "{}", level.display());
                #[cfg(windows)]
                assert!(crate::only_owner_reaches(text(&level)?)?, "{}", level.display());
            }
            assert_eq!(require_own_folder(path, "bakery")?, made);
            #[cfg(unix)]
            {
                let existing = root.join("existing");
                std::fs::create_dir(&existing)?;
                set_mode(&existing, 0o755)?;
                make_own_folder(text(&existing)?, "home")?;
                assert_eq!(mode(&existing)?, 0o755, "an existing folder's mode was changed");
            }
            Ok(())
        })
    }

    /// A folder put in the place of a checked one has another identity, and a removed one has none.
    #[test]
    fn a_replaced_folder_has_another_identity() -> TestResult {
        in_fresh("replaced-folder", |root, _| {
            let folder = root.join("home");
            let path = text(&folder)?;
            let made = make_own_folder(path, "home")?;
            std::fs::rename(&folder, root.join("aside"))?;
            assert_eq!(folder_identity(path)?, "");
            std::fs::create_dir(&folder)?;
            assert_ne!(folder_identity(path)?, made);
            assert_eq!(folder_identity(text(&root.join("aside"))?)?, made);
            Ok(())
        })
    }

    /// The identity tells an observation with the id of another and another creation time from that other one.
    #[test]
    fn an_id_with_another_creation_time_is_another_identity() -> TestResult {
        in_fresh("folder-created", |root, _| {
            let first = incan_std_primitives::file_status::FileStatus::of_path(root, true)?;
            let mut later = first;
            later.created += 1;
            assert_ne!(super::identity(&later), super::identity(&first));
            let known = incan_std_primitives::file_status::FileStatus {
                file_id: -7,
                file_id_high: -1,
                created: 42,
                ..first
            };
            assert_eq!(super::identity(&known), format!("{}:-7+-1@42", known.volume));
            assert_ne!(super::identity(&known), format!("{}:-7:-1", known.volume));
            let unknown = incan_std_primitives::file_status::FileStatus { created: 0, ..known };
            assert_eq!(super::identity(&unknown), format!("{}:-7+-1", known.volume));
            Ok(())
        })
    }

    /// A folder put in the place of a removed one has another identity even when it has the whole id of that one, which
    /// NTFS gives again after 65,535 folders of one place. The name is the same each time.
    #[cfg(windows)]
    #[test]
    #[ignore = "creates and deletes folders until ids come back, 20 seconds or more"]
    fn a_folder_with_a_reused_id_has_another_identity() -> TestResult {
        in_fresh("reused-folder", |root, _| {
            let folder = root.join("home");
            let path = text(&folder)?;
            let (mut ids, mut identities) = (std::collections::HashSet::new(), std::collections::HashSet::new());
            let mut reused = 0;
            // One place gives its ids again after 65,535 folders, and a new folder can take one of several places.
            for turn in 0..1_000_000 {
                if reused == 1_000 {
                    break;
                }
                std::fs::create_dir(&folder)?;
                let status = incan_std_primitives::file_status::FileStatus::of_path(&folder, true)?;
                let identity = folder_identity(path)?;
                std::fs::remove_dir(&folder)?;
                reused += usize::from(!ids.insert((status.file_id_high, status.file_id)));
                assert!(identities.insert(identity), "turn {turn}");
            }
            assert!(reused > 0, "no id was given twice, so nothing was compared");
            Ok(())
        })
    }

    /// A level that has another owner once created is refused with the routine's text.
    #[test]
    fn a_level_of_another_owner_is_refused() -> TestResult {
        in_fresh("foreign-level", |root, _| {
            let level = root.join("shared");
            std::fs::create_dir(&level)?;
            let refused = created_level(text(&level)?, "home", "someone-else")
                .err()
                .ok_or("a level of another owner was used")?;
            assert!(
                refused.starts_with(&format!("this home {} belongs to the user ", level.display())),
                "{refused}"
            );
            Ok(())
        })
    }

    /// A level that is a link or a file where this call created a folder is refused, read without following.
    #[test]
    fn a_created_level_that_is_a_link_is_refused() -> TestResult {
        in_fresh("linked-level", |root, _| {
            let target = root.join("elsewhere");
            std::fs::create_dir(&target)?;
            let link = root.join("planted");
            link_folder(&target, &link)?;
            let refused = created_level(text(&link)?, "home", &own_owner()?)
                .err()
                .ok_or("a planted link was taken for a created level")?;
            assert!(refused.contains("was replaced by a link or a file"), "{refused}");
            remove_link(&link)?;
            Ok(())
        })
    }

    /// A level that was created through a junction, put in the place of a level above meanwhile, is refused with both
    /// places, and nothing is created below it. The same level at its own place passes, in any spelling of its letters.
    #[cfg(windows)]
    #[test]
    fn a_level_created_through_a_junction_is_refused() -> TestResult {
        in_fresh("junction-gap", |root, _| {
            // The folder as it resolves, which is what a caller builds its levels on.
            let root = super::plain(std::fs::canonicalize(root)?);
            let (holder, theirs) = (root.join("holder"), root.join("theirs"));
            std::fs::create_dir(&holder)?;
            std::fs::create_dir(&theirs)?;
            let level = holder.join("home");
            super::create_level(&level)?;
            created_level(text(&level)?, "home", &own_owner()?)?;
            created_level(&text(&level)?.to_uppercase(), "home", &own_owner()?)?;
            std::fs::remove_dir(&level)?;
            std::fs::remove_dir(&holder)?;
            link_folder(&theirs, &holder)?;
            super::create_level(&level)?;
            let refused = created_level(text(&level)?, "home", &own_owner()?)
                .err()
                .ok_or("a level in another folder was used")?;
            let place = theirs.join("home");
            assert!(
                refused.starts_with(&format!("{} lies in {}, ", level.display(), place.display())),
                "{refused}"
            );
            assert!(place.is_dir());
            remove_link(&holder)
        })
    }

    /// On Windows a folder whose access list lets another account change it is refused, also when this user owns it
    /// and made it by hand.
    #[cfg(windows)]
    #[test]
    fn a_folder_others_can_change_is_refused() -> TestResult {
        in_fresh("changed-folder", |root, _| {
            let folder = root.join("home");
            std::fs::create_dir(&folder)?;
            let granted = std::process::Command::new("icacls")
                .arg(&folder)
                .args(["/grant", "*S-1-1-0:(OI)(CI)M"])
                .output()?;
            assert!(granted.status.success());
            let refused = own_folder(text(&folder)?, "home", &own_owner()?)
                .err()
                .ok_or("a folder everyone may change passed")?;
            assert!(refused.contains("can be changed by the accounts S-1-1-0"), "{refused}");
            assert!(refused.contains("run `icacls "), "{refused}");
            Ok(())
        })
    }

    /// On Windows a home, bakery or store that the Administrators group owns is used, and by a writing command taken
    /// over, only where it is empty or holds what Oven puts there, and only by its own path. A reading command
    /// changes nothing.
    #[cfg(windows)]
    #[test]
    fn a_folder_of_the_administrators_is_used_only_where_it_is_ovens() -> TestResult {
        use super::Administrators::{Accept, TakeOver};

        in_fresh("administrators", |root, _| {
            let running = own_owner()?;
            // The owner of the test's folders stands in for the group.
            let left = |path: &Path, role: &str, then| -> Result<bool, Box<dyn std::error::Error>> {
                Ok(super::left_by_administrators(
                    text(path)?,
                    role,
                    &running,
                    &running,
                    then,
                ))
            };
            let changed = |path: &Path| -> std::io::Result<(i64, i64)> {
                let status = incan_std_primitives::file_status::FileStatus::of_path(path, false)?;
                Ok((status.changed_seconds, status.changed_nanos))
            };
            let made = |name: &str, entries: &[(&str, &str)]| -> Result<PathBuf, Box<dyn std::error::Error>> {
                let folder = root.join(name);
                std::fs::create_dir(&folder)?;
                for (entry, contents) in entries {
                    let path = folder.join(entry);
                    std::fs::create_dir_all(path.parent().ok_or("no folder")?)?;
                    std::fs::write(path, contents)?;
                }
                Ok(folder)
            };
            let store = "incan.segment-store/4\n";
            for (name, entries, roles) in [
                ("empty", &[][..], &["home", "bakery", "store"][..]),
                ("app", &[("app.exe", "MZ"), ("bin/incan.exe", "MZ")], &[]),
                ("format", &[("FORMAT", "another program's")], &[]),
                ("store", &[("FORMAT", store), ("CURRENT", "1")], &["bakery", "store"]),
                ("generations", &[("g7/FORMAT", store)], &["bakery"]),
                ("other-g", &[("gx/FORMAT", store)], &[]),
                ("home", &[("bakery/FORMAT", store)], &["home"]),
                ("marked", &[("HOME", "incan.home/1\n")], &["home"]),
            ] {
                let folder = made(name, entries)?;
                for role in ["home", "bakery", "store", "folder"] {
                    let before = changed(&folder)?;
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    assert_eq!(left(&folder, role, Accept)?, roles.contains(&role), "{name} as {role}");
                    assert_eq!(changed(&folder)?, before, "{name}: reading changed the folder");
                    assert_eq!(
                        left(&folder, role, TakeOver)?,
                        roles.contains(&role),
                        "{name} as {role}"
                    );
                    assert_eq!(changed(&folder)? != before, roles.contains(&role), "{name} as {role}");
                }
            }
            // The same home through a junction, as its last part and before it.
            let link = root.join("link");
            link_folder(root, &link)?;
            assert!(!left(&link.join("home"), "home", TakeOver)?);
            remove_link(&link)?;
            link_folder(&root.join("home"), &link)?;
            assert!(!left(&link, "home", TakeOver)? && !left(&link, "home", Accept)?);
            remove_link(&link)?;
            // Another account may not own a folder that holds it.
            assert!(!super::left_by_administrators(
                text(&root.join("home"))?,
                "home",
                "someone-else",
                &running,
                TakeOver
            ));
            Ok(())
        })
    }

    /// On Windows a folder made by hand at a drive's root lets every signed-in account change it, and so does a build
    /// machine's work folder. A home in one is refused before anything is created, also when the home itself is
    /// private, and the refusal names a place that works. A home directly at the root of a drive passes where only the
    /// system can replace what the root holds.
    #[cfg(windows)]
    #[test]
    fn a_home_in_a_folder_every_account_can_change_is_refused() -> TestResult {
        in_fresh("shared-holder", |root, _| {
            let holder = root.join("a");
            std::fs::create_dir(&holder)?;
            let granted = std::process::Command::new("icacls")
                .arg(&holder)
                .args(["/grant", "*S-1-5-11:(OI)(CI)M"])
                .output()?;
            assert!(granted.status.success());
            let (home, running) = (holder.join("home"), own_owner()?);
            let expected = open_holder(text(&holder)?, text(&home)?, "home", &["S-1-5-11".to_owned()]);
            assert_eq!(make_own_folder(text(&home)?, "home"), Err(expected.clone()));
            assert!(!home.exists());
            incan_std_primitives::ownership::create_private_folder(text(&home)?)?;
            assert!(
                crate::only_owner_reaches(text(&home)?)?,
                "the shared folder was passed on"
            );
            assert_eq!(own_folder(text(&home)?, "home", &running), Err(expected));
            let at_root = format!(
                r"{}\incan-{}-missing",
                std::env::var("SystemDrive")?,
                std::process::id()
            );
            assert_eq!(own_folder(&at_root, "home", &running), Ok(String::new()));
            Ok(())
        })
    }

    /// On Windows a drive's root is no home or bakery, and the refusal names no command that would change the drive.
    #[cfg(windows)]
    #[test]
    fn a_drive_root_is_no_home() -> TestResult {
        let root = format!(r"{}\", std::env::var("SystemDrive")?);
        let refused = own_folder(&root, "home", &own_owner()?)
            .err()
            .ok_or("a drive's root passed")?;
        assert_eq!(
            refused,
            format!("this home {root} is the root of a drive; set INCAN_HOME to a folder on the drive")
        );
        Ok(())
    }

    /// A home whose last component is a link is judged at its target: refused, naming the target, when another user
    /// owns it, admitted when this user does, and a link that leads nowhere is refused and never created through.
    #[test]
    fn a_linked_folder_is_judged_at_its_target() -> TestResult {
        in_fresh("linked-folder", |root, _| {
            let target = root.join("volume-home");
            let link = root.join("home");
            let dangling = root.join("nowhere");
            std::fs::create_dir(&target)?;
            link_folder(&target, &link)?;
            link_folder(&root.join("missing"), &dangling)?;
            let path = text(&link)?;
            own_folder(path, "home", &own_owner()?)?;
            make_own_folder(path, "home")?;
            assert!(std::fs::symlink_metadata(&link)?.file_type().is_symlink());
            let refused = own_folder(path, "home", "someone-else")
                .err()
                .ok_or("a linked home of another user passed")?;
            // The target is named, in the spelling the link records, never the link.
            assert!(refused.starts_with("this home ") && !refused.starts_with(&format!("this home {path} ")));
            assert!(refused.contains("volume-home belongs to the user "), "{refused}");
            let nowhere = text(&dangling)?;
            assert!(own_folder(nowhere, "home", &own_owner()?).is_err());
            assert!(make_own_folder(nowhere, "home").is_err());
            assert!(!root.join("missing").exists(), "a folder was created through a link");
            for made in [&link, &dangling] {
                remove_link(made)?;
            }
            Ok(())
        })
    }

    /// Make `link` lead to `folder`: a symbolic link on Unix, a junction on Windows, which needs no privilege.
    fn link_folder(folder: &Path, link: &Path) -> TestResult {
        #[cfg(unix)]
        std::os::unix::fs::symlink(folder, link)?;
        #[cfg(windows)]
        {
            let made = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .args([link, folder])
                .stdout(std::process::Stdio::null())
                .status()?;
            if !made.success() {
                return Err("mklink failed".into());
            }
        }
        Ok(())
    }

    /// Remove `link` itself, never what it leads to; a missing one is already gone.
    fn remove_link(link: &Path) -> TestResult {
        if std::fs::symlink_metadata(link).is_err() {
            return Ok(());
        }
        #[cfg(unix)]
        std::fs::remove_file(link)?;
        #[cfg(windows)]
        std::fs::remove_dir(link)?;
        Ok(())
    }

    /// The two directions differ because their causes do, and an elevated process's folder says so on Windows.
    #[test]
    fn the_refusal_names_its_cause_and_remedy() {
        let sudo = started_through_sudo();
        assert_eq!(
            foreign_folder("/Users/dev/.incan", "home", "501", "0"),
            format!(
                "this home /Users/dev/.incan belongs to the user 501 and this command runs as root; {}",
                as_root(sudo, "home", "")
            )
        );
        assert_eq!(
            foreign_folder("/srv/bakery", "bakery", "0", "501"),
            "this bakery /srv/bakery belongs to the user 0, not to 501; make it yours, or set INCAN_BAKERY to a bakery \
             you own"
        );
        let elevated = foreign_folder(r"C:\Users\dev\.incan", "home", "S-1-5-32-544", "S-1-5-21-1-2-3-1001");
        assert!(elevated.starts_with(r"this home C:\Users\dev\.incan belongs to the Administrators group"));
        assert!(elevated.contains(
            r#"remove it, or make your account its owner with `takeown /F "C:\Users\dev\.incan" /R /SKIPSL`"#
        ));
        let ended = foreign_folder(r"D:/work\bakery\", "bakery", "S-1-5-32-544", "S-1-5-21-1-2-3-1001");
        assert!(ended.contains(r#"/F "D:\work\bakery" /R"#), "{ended}");
        assert!(!elevated.contains("without elevation"), "{elevated}");
        assert!(foreign_folder("/x", "", "1", "2").starts_with("this folder /x belongs"));
        assert_eq!(
            foreign_holder("/Users/dev", "/Users/dev/.incan", "home", "501", "0"),
            format!(
                "the folder /Users/dev, which holds this home /Users/dev/.incan, belongs to the user 501 and this \
                 command runs as root; {}",
                as_root(sudo, "home", " in a folder")
            )
        );
        assert_eq!(
            foreign_holder("/tmp/x", "/tmp/x/bakery", "bakery", "502", "501"),
            "the folder /tmp/x, which holds this bakery /tmp/x/bakery, belongs to the user 502, who could replace the \
             bakery; set INCAN_BAKERY to a bakery in a folder of your own"
        );
        #[cfg(unix)]
        {
            let staff = super::unix_changes::group_word("staff");
            assert_eq!(
                writable_folder("/tmp/home", "home", &[staff, "others".to_owned()]),
                "this home /tmp/home can be changed by the other members of its group staff and others, so it is not \
                 only yours; run `chmod go-w /tmp/home`, or set INCAN_HOME to a home only you can change"
            );
            assert_eq!(
                open_holder("/shared", "/shared/home", "home", &["others".to_owned()]),
                "the folder /shared, which holds this home /shared/home, can be changed by others, who could replace \
                 the home; set INCAN_HOME to a home in a folder that only you and the system can change"
            );
            // A path the shell would split or read is quoted, so the remedy runs as it is written.
            let spaced = "/Users/dev/Library/Application Support/dev's incan";
            assert!(
                writable_folder(spaced, "home", &["others".to_owned()])
                    .contains(r"run `chmod o-w '/Users/dev/Library/Application Support/dev'\''s incan'`, or "),
                "{spaced}"
            );
        }
    }
}
