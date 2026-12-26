//! The folder rule on Unix: who may change a folder, read from one observation, with a group counted unless it is
//! found to hold only the user; the texts that fit what a command meets; and the mark a created home carries.

use std::path::Path;

use super::group_members::{GroupReach, others_in_group};
use super::refusals::{as_root, modeless_folder, own_open_holder, unreadable_group};
use super::tests::{TestResult, in_fresh, mode, set_mode, text};
use super::unix_changes::{
    OTHERS, group_word, keeps_modes, others_who_may_change, others_who_may_replace, unlisted_group_word,
};
use super::{
    HOME_MARK, foreign_folder, kept_no_mode, make_own_folder, own_folder, require_own_folder, writable_folder,
};
use crate::{entry_status, own_owner};

/// The group of `path`, by number.
fn group_of(path: &Path) -> Result<u32, Box<dyn std::error::Error>> {
    Ok(entry_status(text(path)?)?.group.parse()?)
}

/// A group of this process that counts as others, by number and the words a refusal names it with; none on a host where
/// every group of the process is its own.
fn shared_group() -> Result<Option<(u32, String)>, Box<dyn std::error::Error>> {
    let running: u32 = own_owner()?.parse()?;
    // SAFETY: a null list with size 0 asks only for the count.
    let count = unsafe { libc::getgroups(0, std::ptr::null_mut()) };
    let mut groups = vec![0 as libc::gid_t; usize::try_from(count)?];
    // SAFETY: the list holds `count` writable entries.
    let read = unsafe { libc::getgroups(count, groups.as_mut_ptr()) };
    groups.truncate(usize::try_from(read)?);
    for gid in groups {
        match others_in_group(gid, running) {
            Ok((name, GroupReach::Members)) => return Ok(Some((gid, group_word(&name)))),
            Ok((name, GroupReach::Unlisted)) => return Ok(Some((gid, unlisted_group_word(&name)))),
            _ => {}
        }
    }
    Ok(None)
}

/// Give `path` the group `gid`, which this process belongs to.
fn set_group(path: &Path, gid: u32) -> TestResult {
    std::os::unix::fs::chown(path, None, Some(gid))?;
    Ok(())
}

/// A folder that holds a home and that a shared group may change is refused before anything is made, naming the
/// folder, its group and `chmod g-w`; sticky, it passes, since others may only add there. The same folder in a group
/// that holds only this user passes, as a folder made under a umask of 002 does.
#[test]
fn a_holder_a_shared_group_can_change_is_refused() -> TestResult {
    let Some((shared, words)) = shared_group()? else {
        eprintln!("no group of this process counts as others; the refusal is covered through the seam only");
        return Ok(());
    };
    in_fresh("shared-holder", |root, _| {
        let holder = root.join("shared");
        std::fs::create_dir(&holder)?;
        let own_group = group_of(&holder)?;
        let folder = holder.join("home");
        let named = text(&folder)?;
        set_group(&holder, shared)?;
        set_mode(&holder, 0o775)?;
        let resolved = std::fs::canonicalize(&holder)?;
        let expected = own_open_holder(text(&resolved)?, named, "home", &[words]);
        assert_eq!(make_own_folder(named, "home"), Err(expected.clone()));
        assert!(
            expected.contains(&format!("run `chmod g-w {}`", resolved.display())),
            "{expected}"
        );
        assert!(
            !folder.exists(),
            "a home was created in a folder a shared group can change"
        );
        assert_eq!(require_own_folder(named, "home"), Err(expected));
        set_mode(&holder, 0o1775)?;
        make_own_folder(named, "home")?;
        std::fs::remove_dir_all(&folder)?;
        set_mode(&holder, 0o775)?;
        let running: u32 = own_owner()?.parse()?;
        if others_in_group(own_group, running)?.1 == GroupReach::Alone {
            set_group(&holder, own_group)?;
            make_own_folder(named, "home")?;
            require_own_folder(named, "home")?;
        }
        set_mode(&holder, 0o755)?;
        Ok(())
    })
}

/// A folder that others may change and that is not sticky is refused as a holder, naming `chmod` for a folder of this
/// user; a sticky one passes, as `/tmp` does.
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
        let others =
            others_who_may_change(&entry_status(text(&resolved)?)?, &own_owner()?).map_err(|group| group.error)?;
        assert!(others.contains(&OTHERS.to_owned()), "{others:?}");
        assert_eq!(refused, own_open_holder(text(&resolved)?, named, "home", &others));
        assert!(!folder.exists(), "a home was created in a folder others can change");
        assert!(require_own_folder(named, "home").is_err());
        set_mode(&holder, 0o1777)?;
        make_own_folder(named, "home")?;
        require_own_folder(named, "home")?;
        set_mode(&holder, 0o755)?;
        Ok(())
    })
}

/// A home, bakery or store that others, or a shared group, can write is refused with the `chmod` that ends it; one its
/// group can write passes where no other account is found in the group and that answer can be trusted. A folder of no
/// such role is not judged by its mode here.
#[test]
fn a_folder_others_can_write_is_refused() -> TestResult {
    in_fresh("writable-folder", |root, path| {
        let running = own_owner()?;
        let private = others_in_group(group_of(root)?, running.parse()?)?.1 == GroupReach::Alone;
        for bits in [0o775, 0o757, 0o777] {
            set_mode(root, bits)?;
            let others = others_who_may_change(&entry_status(path)?, &running).map_err(|group| group.error)?;
            let judged = own_folder(path, "home", &running);
            if others.is_empty() {
                assert!(private && bits == 0o775, "{bits:o}");
                assert!(judged.is_ok(), "{judged:?}");
            } else {
                assert_eq!(judged, Err(writable_folder(path, "home", &others)));
            }
            own_folder(path, "folder", &running)?;
        }
        set_mode(root, 0o757)?;
        assert!(
            own_folder(path, "home", &running).is_err_and(|refused| refused.contains(&format!("`chmod o-w {path}`")))
        );
        for bits in [0o755, 0o700] {
            set_mode(root, bits)?;
            own_folder(path, "store", &running)?;
        }
        Ok(())
    })
}

/// Who may change a folder comes from the observation that gave its kind and owner: a mode changed after it does not
/// change the answer, and the next observation shows it. A sticky folder lets nobody replace what it holds.
#[test]
fn who_may_change_is_read_from_the_one_observation() -> TestResult {
    in_fresh("one-observation", |root, path| {
        let running = own_owner()?;
        let observed = entry_status(path)?;
        set_mode(root, 0o757)?;
        assert!(
            others_who_may_change(&observed, &running)
                .map_err(|group| group.error)?
                .is_empty()
        );
        let later = entry_status(path)?;
        assert_eq!(
            others_who_may_change(&later, &running).map_err(|group| group.error)?,
            [OTHERS]
        );
        set_mode(root, 0o1757)?;
        assert!(
            others_who_may_replace(&entry_status(path)?, &running)
                .map_err(|group| group.error)?
                .is_empty()
        );
        set_mode(root, 0o700)?;
        Ok(())
    })
}

/// A folder whose group may change it and whose group the account directory cannot name is refused, with the group
/// and the reason; where only add is allowed (sticky) nothing needs reading.
#[test]
fn a_group_whose_members_cannot_be_read_is_refused() -> TestResult {
    in_fresh("unread-group", |_, path| {
        let running = own_owner()?;
        let mut observed = entry_status(path)?;
        observed.group = "2147483646".to_owned();
        observed.status.mode = 0o40775;
        let unreadable = others_who_may_change(&observed, &running)
            .err()
            .ok_or("a group nobody can read passed")?;
        assert_eq!(unreadable.group, "2147483646");
        let refused = unreadable_group(Some("/shared"), "/shared/home", "home", &unreadable, true);
        assert!(
            refused.starts_with(
                "the folder /shared, which holds this home /shared/home, can be changed by its group 2147483646, and \
                 who belongs to that group cannot be read ("
            ),
            "{refused}"
        );
        assert!(
            refused
                .ends_with("); run `chmod g-w /shared`, or set INCAN_HOME to a home in a folder only you can change"),
            "{refused}"
        );
        let unfixable = unreadable_group(None, "/mnt/home", "bakery", &unreadable, false);
        assert!(
            unfixable.ends_with("); set INCAN_BAKERY to a bakery only you can change"),
            "{unfixable}"
        );
        observed.status.mode = 0o41775;
        assert!(
            others_who_may_replace(&observed, &running)
                .map_err(|group| group.error)?
                .is_empty()
        );
        Ok(())
    })
}

/// The routine that creates a home writes its mark into it, private; a bakery gets none. An existing home without
/// the mark is not refused for it: a reading check leaves it as it is, and the next writing call adds it.
#[test]
fn a_created_home_says_it_is_one() -> TestResult {
    in_fresh("home-mark", |root, _| {
        let (name, line) = HOME_MARK;
        let home = root.join("made").join("home");
        make_own_folder(text(&home)?, "home")?;
        assert_eq!(std::fs::read_to_string(home.join(name))?, line);
        assert_eq!(mode(&home.join(name))?, 0o600);
        let bakery = root.join("bakery");
        make_own_folder(text(&bakery)?, "bakery")?;
        assert!(!bakery.join(name).exists(), "a bakery was marked as a home");
        let existing = root.join("existing");
        std::fs::create_dir(&existing)?;
        set_mode(&existing, 0o700)?;
        require_own_folder(text(&existing)?, "home")?;
        assert!(!existing.join(name).exists(), "a reading check wrote into a home");
        make_own_folder(text(&existing)?, "home")?;
        assert_eq!(std::fs::read_to_string(existing.join(name))?, line);
        make_own_folder(text(&existing)?, "home")?;
        Ok(())
    })
}

/// A mark is whole or absent: an empty one, as a process that ended midway would have left, and one with other content
/// are replaced whole by the next writing call and left as they are by a reading one; a whole mark is only read.
#[test]
fn a_home_mark_is_made_whole_and_a_whole_one_is_not_rewritten() -> TestResult {
    use std::os::unix::fs::MetadataExt;
    in_fresh("home-mark-whole", |root, _| {
        let (name, line) = HOME_MARK;
        let home = root.join("home");
        std::fs::create_dir(&home)?;
        set_mode(&home, 0o700)?;
        let mark = home.join(name);
        for found in ["", "incan.home/0\n", "incan.home/1"] {
            std::fs::write(&mark, found)?;
            require_own_folder(text(&home)?, "home")?;
            assert_eq!(
                std::fs::read_to_string(&mark)?,
                found,
                "a reading check changed the mark"
            );
            make_own_folder(text(&home)?, "home")?;
            assert_eq!(
                std::fs::read_to_string(&mark)?,
                line,
                "the mark {found:?} was not made whole"
            );
            assert_eq!(mode(&mark)?, 0o600);
        }
        let whole = std::fs::metadata(&mark)?;
        make_own_folder(text(&home)?, "home")?;
        let after = std::fs::metadata(&mark)?;
        assert_eq!(
            (after.ino(), after.mtime(), after.mtime_nsec()),
            (whole.ino(), whole.mtime(), whole.mtime_nsec())
        );
        let names = std::fs::read_dir(&home)?
            .map(|entry| Ok(entry?.file_name()))
            .collect::<std::io::Result<Vec<_>>>()?;
        assert_eq!(
            names,
            [std::ffi::OsString::from(name)],
            "a staged mark was left in the home"
        );
        Ok(())
    })
}

/// Root is told to run without sudo only when sudo started it; started otherwise, it is told that the folder is
/// another user's and to select one of root's own.
#[test]
fn root_is_told_without_sudo_only_where_sudo_started_it() {
    assert_eq!(as_root(true, "home", ""), "run it again without sudo");
    assert_eq!(
        as_root(false, "home", ""),
        "that home is not root's to use; set INCAN_HOME to a home that root owns"
    );
    assert_eq!(
        as_root(false, "bakery", " in a folder"),
        "that folder is not root's to use; set INCAN_BAKERY to a bakery in a folder that root owns"
    );
    if std::env::var_os("SUDO_USER").is_none() {
        assert_eq!(
            foreign_folder("/github/home/.incan", "home", "1001", "0"),
            "this home /github/home/.incan belongs to the user 1001 and this command runs as root; that home is not \
             root's to use; set INCAN_HOME to a home that root owns"
        );
    }
}

/// A level this call created with mode 0700 that shows write bits for others lies on a volume that keeps no modes:
/// its refusal names another volume, not a `chmod` that changes nothing. A level that was there already keeps the
/// ordinary refusal, and this test's own volume keeps modes.
#[test]
fn a_level_on_a_volume_without_modes_names_another_volume() -> TestResult {
    in_fresh("no-modes", |root, path| {
        assert!(keeps_modes(root));
        let level = root.join("level");
        std::fs::create_dir(&level)?;
        set_mode(&level, 0o777)?;
        let named = text(&level)?;
        let words = ["its group".to_owned(), OTHERS.to_owned()];
        assert_eq!(
            kept_no_mode(named, "home", true),
            Some(modeless_folder(named, "home", &words))
        );
        assert_eq!(kept_no_mode(named, "home", false), None);
        assert!(modeless_folder(path, "home", &[OTHERS.to_owned()]).ends_with(
            "can be changed by others, and its volume keeps no Unix modes, so nothing on it is only yours; set \
                 INCAN_HOME to a home on another volume"
        ));
        set_mode(&level, 0o700)?;
        Ok(())
    })
}
