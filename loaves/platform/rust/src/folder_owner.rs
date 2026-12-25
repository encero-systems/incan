//! A home, a bakery and every folder in them are used by the user who owns them, checked in one place.
//!
//! A process whose user does not own its home would either change another user's files (a privileged process, which
//! leaves files that user can no longer change) or fail midway at the first folder it may not change. Both are refused
//! before anything is read or started, with the cause and the remedy. A folder that does not exist yet passes: this
//! process creates it through [`make_own_folder`], so its user owns it, even on Windows where everything an elevated
//! process creates belongs to the Administrators group.

use std::io;
use std::path::{Path, PathBuf};

use crate::{own_owner, path_owner};

/// The Windows group that owns what an elevated process creates (`DOMAIN_ALIAS_RID_ADMINS`).
const ADMINISTRATORS: &str = "S-1-5-32-544";
/// The user id of root on Unix.
const ROOT: &str = "0";

/// Refuse `folder` unless this process's user owns it or it does not exist yet. `role` names it to the developer:
/// `home`, `bakery`, `store`, or any other folder in them.
pub fn require_own_folder(folder: &str, role: &str) -> Result<(), String> {
    let running = own_owner().map_err(|error| format!("cannot read the user of this process: {error}"))?;
    own_folder(folder, role, &running)
}

/// Refuse `folder` unless `running` owns it or it does not exist yet. The test seam of [`require_own_folder`]: a test
/// names a user that owns none of its folders without running as another user.
///
/// A folder whose last component is a link is judged at its target, as a home linked onto another volume is an
/// ordinary setup, and a refusal names the target. A link whose target is missing is refused: nothing creates a
/// folder through it.
pub fn own_folder(folder: &str, role: &str, running: &str) -> Result<(), String> {
    let target = link_target(folder);
    let judged = target
        .as_ref()
        .map_or_else(|| folder.to_owned(), |target| target.display().to_string());
    match path_owner(folder) {
        Ok(owner) if owner == running => Ok(()),
        Ok(owner) => Err(foreign_folder(&judged, role, &owner, running)),
        Err(error) if error.kind() == io::ErrorKind::NotFound && target.is_some() => {
            Err(format!("{folder} is a link to {judged}, which does not exist"))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("cannot read the owner of {folder}: {error}")),
    }
}

/// Where `folder` leads when its last component is a link, relative targets read from the link's own folder; none
/// when it is no link.
fn link_target(folder: &str) -> Option<PathBuf> {
    let path = Path::new(folder);
    if !std::fs::symlink_metadata(path).ok()?.file_type().is_symlink() {
        return None;
    }
    let target = std::fs::read_link(path).ok()?;
    Some(
        path.parent()
            .map_or_else(|| target.clone(), |parent| parent.join(&target)),
    )
}

/// Create `folder` and its missing parents as this process's user's own. On Windows an elevated process's new
/// folders belong to the Administrators group, so each folder this call created is taken over by the account, which
/// lets a machine whose every process is elevated use what Oven creates; a folder that existed is left as it is, and
/// one another account created meanwhile is refused. Elsewhere the creating user owns a new folder already. A link in
/// `folder`'s place is never replaced or created: one that leads to a folder is that folder, and one whose target is
/// missing fails.
pub fn make_own_folder(folder: &str) -> io::Result<()> {
    let mut created: Vec<PathBuf> = Vec::new();
    let mut missing = Some(Path::new(folder));
    while let Some(path) = missing.filter(|path| !path.as_os_str().is_empty() && !path.exists()) {
        created.push(path.to_owned());
        missing = path.parent();
    }
    std::fs::create_dir_all(folder)?;
    #[cfg(windows)]
    for path in created.iter().rev() {
        let name = path
            .to_str()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "a folder name that is not Unicode"))?;
        crate::restrict_to_owner(name)?;
    }
    #[cfg(not(windows))]
    drop(created);
    Ok(())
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
    use super::{foreign_folder, make_own_folder, own_folder, require_own_folder};
    use crate::own_owner;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A folder of this process's user passes, a missing one passes, and a user that owns neither is refused with
    /// the folder's role and the variable that selects another.
    #[test]
    fn a_folder_of_another_user_is_refused_and_a_missing_one_passes() -> TestResult {
        let folder = std::env::temp_dir().join(format!("incan-folder-owner-{}", std::process::id()));
        std::fs::create_dir_all(&folder)?;
        let path = folder.to_str().ok_or("not Unicode")?.to_owned();
        let result = (|| -> TestResult {
            require_own_folder(&path, "home")?;
            own_folder(&path, "home", &own_owner()?)?;
            own_folder(&format!("{path}/missing"), "home", "someone-else")?;
            let refused = own_folder(&path, "home", "someone-else")
                .err()
                .ok_or("a folder of another user passed")?;
            assert!(
                refused.starts_with(&format!("this home {path} belongs to the user ")),
                "{refused}"
            );
            assert!(refused.ends_with(", not to someone-else; make it yours, or set INCAN_HOME to a home you own"));
            let store = own_folder(&path, "store", "someone-else")
                .err()
                .ok_or("a store of another user passed")?;
            assert!(store.ends_with("set INCAN_BAKERY to a bakery you own"), "{store}");
            Ok(())
        })();
        std::fs::remove_dir_all(&folder)?;
        result
    }

    /// A folder made with its parents belongs to this process's user, every new level of it, and making it again
    /// changes nothing.
    #[test]
    fn a_made_folder_is_this_users_own() -> TestResult {
        let root = std::env::temp_dir().join(format!("incan-made-folder-{}", std::process::id()));
        let folder = root.join("home").join("bakery");
        let path = folder.to_str().ok_or("not Unicode")?.to_owned();
        let result = (|| -> TestResult {
            make_own_folder(&path)?;
            make_own_folder(&path)?;
            for level in [&root, &root.join("home"), &folder] {
                assert_eq!(crate::path_owner(level.to_str().ok_or("not Unicode")?)?, own_owner()?);
            }
            require_own_folder(&path, "bakery")?;
            Ok(())
        })();
        std::fs::remove_dir_all(&root)?;
        result
    }

    /// A home whose last component is a link is judged at its target: refused, naming the target, when another user
    /// owns it, admitted when this user does, and a link that leads nowhere is refused and never created through.
    #[test]
    fn a_linked_folder_is_judged_at_its_target() -> TestResult {
        let root = std::env::temp_dir().join(format!("incan-linked-folder-{}", std::process::id()));
        let target = root.join("volume-home");
        let link = root.join("home");
        let dangling = root.join("nowhere");
        std::fs::create_dir_all(&target)?;
        let result = (|| -> TestResult {
            link_folder(&target, &link)?;
            link_folder(&root.join("missing"), &dangling)?;
            let path = link.to_str().ok_or("not Unicode")?;
            own_folder(path, "home", &own_owner()?)?;
            make_own_folder(path)?;
            assert!(std::fs::symlink_metadata(&link)?.file_type().is_symlink());
            let refused = own_folder(path, "home", "someone-else")
                .err()
                .ok_or("a linked home of another user passed")?;
            // The target is named, in the spelling the link records, never the link.
            assert!(refused.starts_with("this home ") && !refused.starts_with(&format!("this home {path} ")));
            assert!(refused.contains("volume-home belongs to the user "), "{refused}");
            let nowhere = dangling.to_str().ok_or("not Unicode")?;
            assert!(own_folder(nowhere, "home", &own_owner()?).is_err());
            assert!(make_own_folder(nowhere).is_err());
            assert!(!root.join("missing").exists(), "a folder was created through a link");
            Ok(())
        })();
        for made in [&link, &dangling] {
            remove_link(made)?;
        }
        std::fs::remove_dir_all(&root)?;
        result
    }

    /// Make `link` lead to `folder`: a symbolic link on Unix, a junction on Windows, which needs no privilege.
    fn link_folder(folder: &std::path::Path, link: &std::path::Path) -> TestResult {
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
    fn remove_link(link: &std::path::Path) -> TestResult {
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
    }
}
