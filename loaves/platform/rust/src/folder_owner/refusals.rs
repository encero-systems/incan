//! The refusals of the folder rule: each names the folder, the cause and a remedy that works where the command meets
//! it. A `chmod` is offered only for a folder of the running user on a volume that keeps Unix modes, with the folder
//! quoted where a shell would split or read its path; "without sudo" only to a process that `sudo` started.

#[cfg(not(windows))]
use std::borrow::Cow;
use std::io;

use super::{ADMINISTRATORS, ROOT};

/// Why a folder that others may change is not its owner's alone, and what to do. `others` are the ones
/// `others_who_may_change` names.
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

/// Why a folder that others may change, on a volume that keeps no Unix modes, cannot be made its owner's alone, and
/// where to go instead: `chmod` changes nothing there.
#[cfg(unix)]
pub(super) fn modeless_folder(folder: &str, role: &str, others: &[String]) -> String {
    format!(
        "this {} {folder} can be changed by {}, and its volume keeps no Unix modes, so nothing on it is only yours; \
         set {} to a {} on another volume",
        role_name(role),
        who(others),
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
        let bits = if others.is_empty() {
            "go-w".to_owned()
        } else {
            super::unix_changes::cleared_bits(others)
        };
        format!("run `chmod {bits} {}`, or ", shell_word(folder))
    }
}

/// `path` as one word of a POSIX shell command: as it is where every character is one the shell reads as itself, and
/// otherwise in single quotes, each quote in it written as `'\''`.
#[cfg(not(windows))]
fn shell_word(path: &str) -> Cow<'_, str> {
    let plain = |character: char| character.is_ascii_alphanumeric() || "/._-+,:=@%".contains(character);
    if !path.is_empty() && path.chars().all(plain) {
        return Cow::Borrowed(path);
    }
    Cow::Owned(format!("'{}'", path.replace('\'', r"'\''")))
}

/// The others a folder lets change it, in words: the other members of its group and `others` on Unix, the accounts
/// by their identifiers on Windows.
fn who(others: &[String]) -> String {
    #[cfg(windows)]
    return format!("the accounts {}", others.join(", "));
    #[cfg(not(windows))]
    others.join(" and ")
}

/// Why a folder that holds the folder `folder` and that `owner` owns is not safe for `running`, and what to do: its
/// owner could replace what it holds. A process running as root is told to run without sudo where sudo started it,
/// and otherwise to select a folder of root's own.
pub fn foreign_holder(holder: &str, folder: &str, role: &str, owner: &str, running: &str) -> String {
    let name = role_name(role);
    if running == ROOT {
        return format!(
            "the folder {holder}, which holds this {name} {folder}, belongs to the user {owner} and this command runs \
             as root; {}",
            as_root(started_through_sudo(), role, " in a folder")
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

/// [`open_holder`] for a folder of the running user on a volume that keeps Unix modes, where `chmod` ends it.
#[cfg(unix)]
pub(super) fn own_open_holder(holder: &str, folder: &str, role: &str, others: &[String]) -> String {
    let name = role_name(role);
    format!(
        "the folder {holder}, which holds this {name} {folder}, can be changed by {}, who could replace the {name}; \
         run `chmod {} {}`, or set {} to a {} in a folder only you can change",
        who(others),
        super::unix_changes::cleared_bits(others),
        shell_word(holder),
        role_variable(role),
        role_selected(role)
    )
}

/// Why the folder `folder`, or the folder `holder` that holds it, is refused when its group may change it and who
/// belongs to that group cannot be read. `chmod` is offered where `fixable`.
#[cfg(unix)]
pub(super) fn unreadable_group(
    holder: Option<&str>,
    folder: &str,
    role: &str,
    unreadable: &super::unix_changes::UnreadableGroup,
    fixable: bool,
) -> String {
    let (subject, changed, place) = subject(holder, folder, role);
    let chmod = if fixable {
        format!("run `chmod g-w {}`, or ", shell_word(changed))
    } else {
        String::new()
    };
    format!(
        "{subject} can be changed by its group {}, and who belongs to that group cannot be read ({}); {chmod}set {} to \
         a {}{place} only you can change",
        unreadable.group,
        unreadable.error,
        role_variable(role),
        role_selected(role)
    )
}

/// Why the folder `folder`, or the folder `holder` that holds it, is refused when its access list gives other accounts
/// rights to it. Removing the list is offered where `fixable`.
#[cfg(unix)]
pub(super) fn listed_access(holder: Option<&str>, folder: &str, role: &str, fixable: bool) -> String {
    let (subject, changed, place) = subject(holder, folder, role);
    let remedy = if !fixable {
        String::new()
    } else if cfg!(target_os = "macos") {
        format!("run `chmod -N {}` to remove the list, or ", shell_word(changed))
    } else {
        format!(
            "run `setfacl -b {}` to remove the entries beyond its mode, or ",
            shell_word(changed)
        )
    };
    format!(
        "{subject} has an access list that gives other accounts rights to it, so it is not only yours; {remedy}set {} \
         to a {}{place} only you can change",
        role_variable(role),
        role_selected(role)
    )
}

/// Why the folder `folder`, or the folder `holder` that holds it, is refused when its access list cannot be read.
#[cfg(unix)]
pub(super) fn unreadable_access_list(holder: Option<&str>, folder: &str, role: &str, error: &io::Error) -> String {
    let (subject, _, place) = subject(holder, folder, role);
    format!(
        "the access list of {subject} cannot be read ({error}), so who may change it is unknown; set {} to a {}{place} \
         only you can change",
        role_variable(role),
        role_selected(role)
    )
}

/// The words for the folder a refusal is about, the folder a remedy changes, and where another folder goes: the folder
/// `folder` of `role`, or the folder `holder` that holds it.
#[cfg(unix)]
fn subject<'a>(holder: Option<&'a str>, folder: &'a str, role: &str) -> (String, &'a str, &'static str) {
    let name = role_name(role);
    match holder {
        Some(holder) => (
            format!("the folder {holder}, which holds this {name} {folder},"),
            holder,
            " in a folder",
        ),
        None => (format!("this {name} {folder}"), folder, ""),
    }
}

/// Why a drive's root is no home or bakery on Windows: its access list lets every account add to it.
#[cfg(windows)]
pub(super) fn drive_root(folder: &str, role: &str) -> String {
    format!(
        "this {} {folder} is the root of a drive; set {} to a folder on the drive",
        role_name(role),
        role_variable(role)
    )
}

/// Why a folder on a volume that keeps no access lists cannot be private, and what to do.
pub(super) fn without_access_lists(folder: &str, role: &str, error: &io::Error) -> String {
    format!(
        "cannot create {folder}: {error}; this volume keeps no access lists, so nothing on it is only yours: set {} to \
         a {} on another volume",
        role_variable(role),
        role_selected(role)
    )
}

/// Why `running` may not use `folder`, which `owner` owns, and what to do, in the developer's terms. A privileged
/// process over another user's folder is told to run without sudo where sudo started it, and otherwise that the
/// folder is that user's and to select one of root's own; an ordinary user over a folder another user or root owns
/// is told to take a folder of its own. A Windows folder that the Administrators group owns was made by an elevated
/// process: removing it, or taking it over with the system's own `takeown`, works whether or not the developer's
/// processes run elevated.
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
            "this {name} {folder} belongs to the user {owner} and this command runs as root; {}",
            as_root(started_through_sudo(), role, "")
        );
    }
    format!(
        "this {name} {folder} belongs to the user {owner}, not to {running}; make it yours, or set {} to a {} you own",
        role_variable(role),
        role_selected(role)
    )
}

/// The remedy for a process running as root over another user's folder: without sudo where sudo started it, else a
/// folder of root's own, `place` (empty, or ` in a folder`) saying whether the selected folder or its holder must be.
pub(super) fn as_root(sudo: bool, role: &str, place: &str) -> String {
    if sudo {
        return "run it again without sudo".to_owned();
    }
    format!(
        "that {} is not root's to use; set {} to a {}{place} that root owns",
        if place.is_empty() { role_name(role) } else { "folder" },
        role_variable(role),
        role_selected(role)
    )
}

/// Whether `sudo` started this process: it sets `SUDO_USER` to the user who ran it.
pub(super) fn started_through_sudo() -> bool {
    std::env::var_os("SUDO_USER").is_some_and(|user| !user.is_empty())
}

/// The word for `role` in a refusal: a folder of no named role is a folder.
pub(super) fn role_name(role: &str) -> &str {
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
