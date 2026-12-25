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
/// folder through it. On Unix a home, bakery or store that its group or others can write is refused too, as ssh
/// refuses such a folder of its own: others could change what it holds.
pub fn own_folder(folder: &str, role: &str, running: &str) -> Result<(), String> {
    let target = link_target(folder);
    let judged = target
        .as_ref()
        .map_or_else(|| folder.to_owned(), |target| target.display().to_string());
    match path_owner(folder) {
        Ok(owner) if owner == running => only_owner_writes(folder, &judged, role),
        Ok(owner) => Err(foreign_folder(&judged, role, &owner, running)),
        Err(error) if error.kind() == io::ErrorKind::NotFound && target.is_some() => {
            Err(format!("{folder} is a link to {judged}, which does not exist"))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("cannot read the owner of {folder}: {error}")),
    }
}

/// Refuse a home, bakery or store at `folder` (named `judged`) that its group or others can write, on Unix; any other
/// folder, and every folder on Windows, passes here.
fn only_owner_writes(folder: &str, judged: &str, role: &str) -> Result<(), String> {
    #[cfg(unix)]
    if matches!(role, "home" | "bakery" | "store") {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(folder)
            .map_err(|error| format!("cannot read the mode of {judged}: {error}"))?
            .permissions()
            .mode();
        if mode & 0o022 != 0 {
            return Err(writable_folder(judged, role, mode & 0o7777));
        }
    }
    #[cfg(not(unix))]
    let _ = (folder, judged, role);
    Ok(())
}

/// Why a folder that others can write is not its owner's alone, and what to do.
pub fn writable_folder(folder: &str, role: &str, mode: u32) -> String {
    format!(
        "this {} {folder} can be changed by its group or by others (mode {mode:04o}), so it is not only yours; run \
         `chmod go-w {folder}`, or set {} to a {} only you can write",
        role_name(role),
        role_variable(role),
        role_selected(role)
    )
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

/// Create `folder` and its missing parents as the own folders of this process's user; see [`make_folder_as`].
pub fn make_own_folder(folder: &str, role: &str) -> Result<(), String> {
    let running = own_owner().map_err(|error| format!("cannot read the user of this process: {error}"))?;
    make_folder_as(folder, role, &running)
}

/// Create `folder` and its missing parents as the own folders of `running`, one level at a time, so that no caller
/// writes into a folder that was not checked after it came to exist. The test seam of [`make_own_folder`].
///
/// 1. The deepest part of `folder` that exists is found and resolved first: a link there leads where it leads, as
///    `/tmp` does on macOS and a home linked onto another volume does, and a link whose target is missing fails.
///    Nothing that exists is taken over or changed.
/// 2. The missing levels are created below that resolved place, one at a time, each private from its creation: mode
///    0700 in the creating call on Unix, and on Windows owned by the account with an access list for it alone, also
///    when the process runs elevated. Each is read at once without following: it must be a folder, not a link, and
///    belong to `running`. A level that someone else put in its place meanwhile is refused, and nothing is created
///    below it; one that the same user created meanwhile, as a second command does, is used.
/// 3. When nothing was missing, `folder` itself must pass [`own_folder`], judged at its resolved place.
pub fn make_folder_as(folder: &str, role: &str, running: &str) -> Result<(), String> {
    let mut missing: Vec<std::ffi::OsString> = Vec::new();
    let mut present = Path::new(folder);
    while !present.exists() {
        if std::fs::symlink_metadata(present).is_ok() {
            let target = link_target(&present.display().to_string());
            let named = target.map_or_else(|| present.display().to_string(), |target| target.display().to_string());
            return Err(format!(
                "{} is a link to {named}, which does not exist",
                present.display()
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
    if missing.is_empty() {
        return own_folder(folder, role, running);
    }
    let mut level = plain(
        std::fs::canonicalize(present).map_err(|error| format!("cannot resolve {}: {error}", present.display()))?,
    );
    for name in missing.iter().rev() {
        level.push(name);
        let named = level.display().to_string();
        match create_level(&level) {
            Ok(()) => created_level(&named, role, running)?,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => created_level(&named, role, running)?,
            Err(error) => return Err(format!("cannot create {named}: {error}")),
        }
    }
    Ok(())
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
/// by the account with an access list for it alone on Windows, also when the process runs elevated.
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

/// Check a level this call created, or that appeared in its place, read without following: a folder, not a link, of
/// `running`.
fn created_level(name: &str, role: &str, running: &str) -> Result<(), String> {
    let found = std::fs::symlink_metadata(name).map_err(|error| format!("cannot read {name}: {error}"))?;
    if found.file_type().is_symlink() || !found.is_dir() {
        return Err(format!(
            "{name} was replaced by a link or a file while this command created it; remove it, then run the same \
             command again"
        ));
    }
    let owner = path_owner(name).map_err(|error| format!("cannot read the owner of {name}: {error}"))?;
    if owner != running {
        return Err(foreign_folder(name, role, &owner, running));
    }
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
    use std::path::{Path, PathBuf};

    use super::{
        created_level, foreign_folder, make_folder_as, make_own_folder, own_folder, require_own_folder, writable_folder,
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
        std::fs::remove_dir_all(&folder)?;
        result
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

    /// A folder of this process's user passes, a missing one passes, and a user that owns neither is refused with
    /// the folder's role and the variable that selects another.
    #[test]
    fn a_folder_of_another_user_is_refused_and_a_missing_one_passes() -> TestResult {
        in_fresh("folder-owner", |_, path| {
            require_own_folder(path, "home")?;
            own_folder(path, "home", &own_owner()?)?;
            own_folder(&format!("{path}/missing"), "home", "someone-else")?;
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

    /// Every level a call creates belongs to this process's user and is private from its creation (0700 on Unix);
    /// making it again changes nothing, and a final folder that existed keeps its mode.
    #[test]
    fn a_made_folder_is_this_users_own() -> TestResult {
        in_fresh("made-folder", |root, _| {
            let folder = root.join("home").join("bakery");
            let path = folder.to_str().ok_or("not Unicode")?;
            make_own_folder(path, "bakery")?;
            make_own_folder(path, "bakery")?;
            for level in [root.join("home"), folder.clone()] {
                assert_eq!(crate::path_owner(level.to_str().ok_or("not Unicode")?)?, own_owner()?);
                #[cfg(unix)]
                assert_eq!(mode(&level)?, 0o700, "{}", level.display());
            }
            require_own_folder(path, "bakery")?;
            #[cfg(unix)]
            {
                let existing = root.join("existing");
                std::fs::create_dir(&existing)?;
                set_mode(&existing, 0o755)?;
                make_own_folder(existing.to_str().ok_or("not Unicode")?, "home")?;
                assert_eq!(mode(&existing)?, 0o755, "an existing folder's mode was changed");
            }
            Ok(())
        })
    }

    /// A level that turns out to have another owner once created is refused with the routine's text, and nothing is
    /// created below it; the seam names the user the folders should belong to.
    #[test]
    fn a_level_of_another_owner_is_refused_and_nothing_is_made_below_it() -> TestResult {
        in_fresh("foreign-level", |root, _| {
            let folder = root.join("shared").join("home");
            let refused = make_folder_as(folder.to_str().ok_or("not Unicode")?, "home", "someone-else")
                .err()
                .ok_or("a level of another owner was used")?;
            let level = root.join("shared");
            assert!(
                refused.starts_with(&format!("this home {} belongs to the user ", level.display())),
                "{refused}"
            );
            assert!(!folder.exists(), "a folder was created below a level of another owner");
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
            let refused = created_level(link.to_str().ok_or("not Unicode")?, "home", &own_owner()?)
                .err()
                .ok_or("a planted link was taken for a created level")?;
            assert!(refused.contains("was replaced by a link or a file"), "{refused}");
            remove_link(&link)?;
            Ok(())
        })
    }

    /// On Unix a home, bakery or store that its group or others can write is refused with its mode and the remedy;
    /// 0755 and 0700 pass, and a folder of no such role is not judged by its mode here.
    #[cfg(unix)]
    #[test]
    fn a_folder_others_can_write_is_refused() -> TestResult {
        in_fresh("writable-folder", |root, path| {
            let running = own_owner()?;
            for bits in [0o775, 0o757, 0o777] {
                set_mode(root, bits)?;
                let refused = own_folder(path, "home", &running)
                    .err()
                    .ok_or("a folder others can write passed")?;
                assert_eq!(refused, writable_folder(path, "home", bits));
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
            let path = link.to_str().ok_or("not Unicode")?;
            own_folder(path, "home", &own_owner()?)?;
            make_own_folder(path, "home")?;
            assert!(std::fs::symlink_metadata(&link)?.file_type().is_symlink());
            let refused = own_folder(path, "home", "someone-else")
                .err()
                .ok_or("a linked home of another user passed")?;
            // The target is named, in the spelling the link records, never the link.
            assert!(refused.starts_with("this home ") && !refused.starts_with(&format!("this home {path} ")));
            assert!(refused.contains("volume-home belongs to the user "), "{refused}");
            let nowhere = dangling.to_str().ok_or("not Unicode")?;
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
            writable_folder("/tmp/home", "home", 0o777),
            "this home /tmp/home can be changed by its group or by others (mode 0777), so it is not only yours; run \
             `chmod go-w /tmp/home`, or set INCAN_HOME to a home only you can write"
        );
    }
}
