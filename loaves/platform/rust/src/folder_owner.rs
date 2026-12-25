//! A home, a bakery and every folder in them are used by the user who owns them, checked in one place.
//!
//! A process whose user does not own its home would either change another user's files (a privileged process, which
//! leaves files that user can no longer change) or fail midway at the first folder it may not change. Both are refused
//! before anything is read or started, with the cause and the remedy. A folder that does not exist yet passes: the
//! first command that writes into it creates it through [`make_own_folder`], so its user owns it, even on Windows where
//! everything an elevated process creates belongs to the Administrators group.
//!
//! Whoever may replace a folder on the way to it could swap the whole home after the check, so the folders that hold
//! it are judged too, as ssh judges the folders that hold a user's keys: each belongs to this user or to the system,
//! and none lets others replace what it holds. A folder that only its group may change is accepted there, since
//! refusing it would refuse every folder made under a umask of 002; the caller remembers the identity a check returns
//! and compares it at its next resolution, so a folder swapped meanwhile is refused at its next use.

use std::io;
use std::path::{Path, PathBuf};

use incan_std_primitives::file_status::FileStatus;
use incan_std_primitives::ownership::others_who_may_change;
#[cfg(windows)]
use incan_std_primitives::ownership::others_who_may_replace;

use crate::{entry_status, own_owner};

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
/// The sticky bit of a Unix mode: only an entry's owner may rename or remove it.
#[cfg(unix)]
const STICKY: i64 = 0o1000;
/// The name [`others_who_may_change`] gives the group of a Unix folder.
#[cfg(unix)]
const GROUP: &str = "group";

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
/// folder through it. A home, bakery or store that anyone but its owner may change is refused, as ssh refuses such a
/// folder of its own; on Windows one the Administrators group owns passes unchanged where
/// `left_by_administrators` allows it, and a drive's root is refused. A missing folder is judged by the folders
/// that would hold it.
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

/// The volume and file number of an observation, as one text.
fn identity(status: &FileStatus) -> String {
    format!("{}:{}:{}", status.volume, status.file_id, status.file_id_high)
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
        only_owner_changes(&path, named, role)?;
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

/// Refuse the folder at `path`, named `named`, when anyone but its owner may change it.
fn only_owner_changes(path: &str, named: &str, role: &str) -> Result<(), String> {
    let others = others_who_may_change(path).map_err(|error| format!("cannot read who may change {named}: {error}"))?;
    if others.is_empty() {
        Ok(())
    } else {
        Err(writable_folder(named, role, &others))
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
    #[cfg(windows)]
    let changers = if holder.parent().is_none() {
        others_who_may_replace
    } else {
        others_who_may_change
    };
    #[cfg(not(windows))]
    let changers = others_who_may_change;
    let others = changers(&path).map_err(|error| format!("cannot read who may change {path}: {error}"))?;
    #[cfg(unix)]
    let others: Vec<String> = if found.status.mode & STICKY != 0 {
        Vec::new()
    } else {
        others.into_iter().filter(|who| who != GROUP).collect()
    };
    if others.is_empty() {
        Ok(())
    } else {
        Err(open_holder(&path, named, role, &others))
    }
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
/// 2. That part and every folder above it must hold the new folder safely, as for [`own_folder`], before anything is
///    created: a process running as root creates nothing below a folder another user owns.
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
        return own_folder(folder, role, running);
    }
    trusted_holders(&present, folder, role, running)?;
    let mut level = present;
    let mut made = String::new();
    for name in missing.iter().rev() {
        level.push(name);
        let named = level.display().to_string();
        match create_level(&level) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) if error.kind() == io::ErrorKind::Unsupported => {
                return Err(without_access_lists(&named, role, &error));
            }
            Err(error) => return Err(format!("cannot create {named}: {error}")),
        }
        made = created_level(&named, role, running)?;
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
    only_owner_changes(name, name, role)?;
    Ok(identity(&found.status))
}

/// Why a folder that others may change is not its owner's alone, and what to do. `others` are the ones
/// [`others_who_may_change`] names.
pub fn writable_folder(folder: &str, role: &str, others: &[String]) -> String {
    format!(
        "this {} {folder} can be changed by {}, so it is not only yours; {}set {} to a {} only you can change",
        role_name(role),
        who(others),
        repair(folder, others),
        role_variable(role),
        role_selected(role)
    )
}

/// The command that leaves only the owner able to change `folder`, as the first remedy, followed by `, or `.
fn repair(folder: &str, others: &[String]) -> String {
    #[cfg(windows)]
    return incan_std_primitives::ownership::private_command(folder, others)
        .map(|command| format!("run `{command}`, or "))
        .unwrap_or_default();
    #[cfg(not(windows))]
    {
        let _ = others;
        format!("run `chmod go-w {folder}`, or ")
    }
}

/// The others a folder lets change it, in words: `its group` and `others` on Unix, the accounts by their identifiers
/// on Windows.
fn who(others: &[String]) -> String {
    #[cfg(windows)]
    return format!("the accounts {}", others.join(", "));
    #[cfg(not(windows))]
    {
        others
            .iter()
            .map(|other| if other == "group" { "its group" } else { other.as_str() })
            .collect::<Vec<_>>()
            .join(" and ")
    }
}

/// Why a folder that holds the folder `folder` and that `owner` owns is not safe for `running`, and what to do: its
/// owner could replace what it holds. A process running as root is told to run without its privilege.
pub fn foreign_holder(holder: &str, folder: &str, role: &str, owner: &str, running: &str) -> String {
    let name = role_name(role);
    if running == ROOT {
        return format!(
            "the folder {holder}, which holds this {name} {folder}, belongs to the user {owner} and this command runs \
             as root; run it again without sudo"
        );
    }
    format!(
        "the folder {holder}, which holds this {name} {folder}, belongs to the user {owner}, who could replace the \
         {name}; set {} to a {} in a folder of your own",
        role_variable(role),
        role_selected(role)
    )
}

/// Why a folder that holds the folder `folder` and that `others` may change is not safe, and what to do.
pub fn open_holder(holder: &str, folder: &str, role: &str, others: &[String]) -> String {
    let name = role_name(role);
    let place = if cfg!(windows) {
        ", such as your profile folder"
    } else {
        ""
    };
    format!(
        "the folder {holder}, which holds this {name} {folder}, can be changed by {}, who could replace the {name}; \
         set {} to a {} in a folder that only you and the system can change{place}",
        who(others),
        role_variable(role),
        role_selected(role)
    )
}

/// Why a drive's root is no home or bakery on Windows: its access list lets every account add to it.
#[cfg(windows)]
fn drive_root(folder: &str, role: &str) -> String {
    format!(
        "this {} {folder} is the root of a drive; set {} to a folder on the drive",
        role_name(role),
        role_variable(role)
    )
}

/// Why a folder on a volume that keeps no access lists cannot be private, and what to do.
fn without_access_lists(folder: &str, role: &str, error: &io::Error) -> String {
    format!(
        "cannot create {folder}: {error}; this volume keeps no access lists, so nothing on it is only yours: set {} to \
         a {} on another volume",
        role_variable(role),
        role_selected(role)
    )
}

/// Why `running` may not use `folder`, which `owner` owns, and what to do, in the developer's terms. A privileged
/// process over another user's folder is told to run without its privilege; an ordinary user over a folder another
/// user or root owns is told to take a folder of its own. A Windows folder that the Administrators group owns was made
/// by an elevated process: removing it, or taking it over with the system's own `takeown`, works whether or not the
/// developer's processes run elevated.
///
/// The `takeown` line gives the account that runs it the whole tree. `/SKIPSL` keeps it from following a link in the
/// tree to folders outside. It has no `/D`, whose answer is a letter of the Windows language; without it Windows asks
/// where it needs an answer. `takeown` finds no folder whose name has `/` or ends with `\`, so the line has neither.
pub fn foreign_folder(folder: &str, role: &str, owner: &str, running: &str) -> String {
    let name = role_name(role);
    if owner == ADMINISTRATORS {
        let named = folder.replace('/', r"\");
        let named = named.trim_end_matches('\\');
        return format!(
            "this {name} {folder} belongs to the Administrators group, because an elevated program created it; \
             remove it, or make your account its owner with `takeown /F \"{named}\" /R /SKIPSL` in an administrator \
             Command Prompt that runs as your account, then run the same command again"
        );
    }
    if running == ROOT {
        return format!(
            "this {name} {folder} belongs to the user {owner} and this command runs as root; run it again without sudo"
        );
    }
    format!(
        "this {name} {folder} belongs to the user {owner}, not to {running}; make it yours, or set {} to a {} you own",
        role_variable(role),
        role_selected(role)
    )
}

/// The word for `role` in a refusal: a folder of no named role is a folder.
fn role_name(role: &str) -> &str {
    if role.is_empty() { "folder" } else { role }
}

/// The variable that selects another folder of `role`: the bakery for a bakery or its store, the home otherwise.
fn role_variable(role: &str) -> &'static str {
    if matches!(role, "bakery" | "store") {
        "INCAN_BAKERY"
    } else {
        "INCAN_HOME"
    }
}

/// The folder that variable selects.
fn role_selected(role: &str) -> &'static str {
    if matches!(role, "bakery" | "store") {
        "bakery"
    } else {
        "home"
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    #[cfg(unix)]
    use super::writable_folder;
    use super::{
        created_level, folder_identity, foreign_folder, foreign_holder, make_folder_as, make_own_folder, open_holder,
        own_folder, require_own_folder,
    };
    use crate::own_owner;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A new folder of this test alone, made private in the call that creates it: one that is already there, which
    /// another user could have put in the shared temporary folder, fails the test instead of being used.
    fn fresh_folder(name: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
        let folder = std::env::temp_dir().join(format!("incan-{name}-{}", std::process::id()));
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700).create(&folder)?;
        #[cfg(not(unix))]
        std::fs::create_dir(&folder)?;
        Ok(folder)
    }

    /// Run `body` with a fresh folder and its text, then remove the folder.
    fn in_fresh(name: &str, body: impl FnOnce(&Path, &str) -> TestResult) -> TestResult {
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
    fn text(path: &Path) -> Result<&str, Box<dyn std::error::Error>> {
        Ok(path.to_str().ok_or("not Unicode")?)
    }

    /// The mode bits of `path`, following a link.
    #[cfg(unix)]
    fn mode(path: &Path) -> Result<u32, Box<dyn std::error::Error>> {
        use std::os::unix::fs::PermissionsExt;
        Ok(std::fs::metadata(path)?.permissions().mode() & 0o7777)
    }

    /// Set the mode bits of `path`.
    #[cfg(unix)]
    fn set_mode(path: &Path, bits: u32) -> TestResult {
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
    /// test's folders, so the first folder of the real user on the way down is the one named.
    #[test]
    fn a_home_in_a_folder_of_another_user_is_refused() -> TestResult {
        in_fresh("foreign-holder", |root, _| {
            let folder = root.join("home");
            let owner = own_owner()?;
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

    /// A process running as root creates nothing below a folder another user owns, and says to run without sudo.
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
                    ", which holds this bakery {}, belongs to the user {owner} and this command runs as root; run it \
                     again without sudo",
                    folder.display()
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

    /// A folder that others may change and that is not sticky is refused as a holder, before anything is made in it; a
    /// sticky one passes, as `/tmp` does, and so does one only its group may change.
    #[cfg(unix)]
    #[test]
    fn a_holder_others_can_change_is_refused_unless_sticky() -> TestResult {
        in_fresh("open-holder", |root, _| {
            let holder = root.join("open");
            std::fs::create_dir(&holder)?;
            let folder = holder.join("home");
            let named = text(&folder)?;
            set_mode(&holder, 0o777)?;
            let refused = make_own_folder(named, "home")
                .err()
                .ok_or("a home in an open folder passed")?;
            let resolved = std::fs::canonicalize(&holder)?;
            let others = ["others".to_owned()];
            assert_eq!(refused, open_holder(text(&resolved)?, named, "home", &others));
            assert!(!folder.exists(), "a home was created in a folder others can change");
            assert!(
                require_own_folder(named, "home").is_err(),
                "a missing home in an open folder passed"
            );
            for bits in [0o1777, 0o775] {
                set_mode(&holder, bits)?;
                make_own_folder(named, "home")?;
                require_own_folder(named, "home")?;
                std::fs::remove_dir(&folder)?;
            }
            set_mode(&holder, 0o755)?;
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

    /// A level that appeared in place of one this call creates is held to the same checks as a created one: one that
    /// others may change is refused, though this user owns it.
    #[cfg(unix)]
    #[test]
    fn a_level_others_can_change_is_refused_when_it_was_already_there() -> TestResult {
        in_fresh("open-level", |root, _| {
            let level = root.join("raced");
            std::fs::create_dir(&level)?;
            set_mode(&level, 0o777)?;
            let refused = created_level(text(&level)?, "home", &own_owner()?)
                .err()
                .ok_or("a level others can change was used")?;
            assert_eq!(
                refused,
                writable_folder(text(&level)?, "home", &["group".to_owned(), "others".to_owned()])
            );
            set_mode(&level, 0o700)?;
            created_level(text(&level)?, "home", &own_owner()?)?;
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

    /// On Unix a home, bakery or store that its group or others can write is refused, naming who and the remedy;
    /// 0755 and 0700 pass, and a folder of no such role is not judged by its mode here.
    #[cfg(unix)]
    #[test]
    fn a_folder_others_can_write_is_refused() -> TestResult {
        in_fresh("writable-folder", |root, path| {
            let running = own_owner()?;
            for (bits, who) in [
                (0o775, &["group"][..]),
                (0o757, &["others"]),
                (0o777, &["group", "others"]),
            ] {
                set_mode(root, bits)?;
                let refused = own_folder(path, "home", &running)
                    .err()
                    .ok_or("a folder others can write passed")?;
                let others: Vec<String> = who.iter().map(|&other| other.to_owned()).collect();
                assert_eq!(refused, writable_folder(path, "home", &others));
                assert!(refused.contains(&format!("`chmod go-w {path}`")), "{refused}");
                own_folder(path, "folder", &running)?;
            }
            for bits in [0o755, 0o700] {
                set_mode(root, bits)?;
                own_folder(path, "store", &running)?;
            }
            Ok(())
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
        assert_eq!(
            foreign_folder("/Users/dev/.incan", "home", "501", "0"),
            "this home /Users/dev/.incan belongs to the user 501 and this command runs as root; run it again without sudo"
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
            "the folder /Users/dev, which holds this home /Users/dev/.incan, belongs to the user 501 and this command \
             runs as root; run it again without sudo"
        );
        assert_eq!(
            foreign_holder("/tmp/x", "/tmp/x/bakery", "bakery", "502", "501"),
            "the folder /tmp/x, which holds this bakery /tmp/x/bakery, belongs to the user 502, who could replace the \
             bakery; set INCAN_BAKERY to a bakery in a folder of your own"
        );
        #[cfg(unix)]
        {
            assert_eq!(
                writable_folder("/tmp/home", "home", &["group".to_owned(), "others".to_owned()]),
                "this home /tmp/home can be changed by its group and others, so it is not only yours; run \
                 `chmod go-w /tmp/home`, or set INCAN_HOME to a home only you can change"
            );
            assert_eq!(
                open_holder("/shared", "/shared/home", "home", &["others".to_owned()]),
                "the folder /shared, which holds this home /shared/home, can be changed by others, who could replace \
                 the home; set INCAN_HOME to a home in a folder that only you and the system can change"
            );
        }
    }
}
