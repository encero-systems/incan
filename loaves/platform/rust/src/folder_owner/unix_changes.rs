//! Who besides its owner may change a folder on Unix, read from the one observation that also gave its kind and owner:
//! its write bits, its sticky bit and its group. A group counts unless no account besides the running user and root is
//! found in it, on a host whose account sources can all be listed or in the user's private group, so such a folder is
//! that user's alone.

use std::io;
use std::path::Path;

use crate::EntryStatus;

use super::group_members::{GroupReach, others_in_group};

/// The write bit of the group.
const GROUP_WRITES: i64 = 0o020;
/// The write bit of every other account.
const OTHERS_WRITE: i64 = 0o002;
/// The sticky bit: only an entry's owner may rename or remove it.
const STICKY: i64 = 0o1000;
/// The word for every other account.
pub(super) const OTHERS: &str = "others";

/// A group whose members could not be read, and why.
#[derive(Debug)]
pub(super) struct UnreadableGroup {
    /// The group, by name where it could be read, else by number.
    pub(super) group: String,
    /// What the account directory answered.
    pub(super) error: io::Error,
}

/// Who besides `running` may change the folder `found` observed, add to it or replace what it holds, in words: the
/// other members of its group where the group may write and may hold an account besides `running` and root, and
/// `others` where every account may write. Empty when nobody else may.
pub(super) fn others_who_may_change(found: &EntryStatus, running: &str) -> Result<Vec<String>, UnreadableGroup> {
    let mode = found.status.mode;
    let mut others = Vec::new();
    if mode & GROUP_WRITES != 0 {
        let gid = found.group.parse::<u32>().map_err(|_| UnreadableGroup {
            group: found.group.clone(),
            error: io::Error::new(io::ErrorKind::InvalidData, "the group is not a number"),
        })?;
        // A seam user that is no number is nobody the directory knows.
        let user = running.parse::<u32>().unwrap_or(u32::MAX);
        let (name, reach) = others_in_group(gid, user).map_err(|error| UnreadableGroup {
            group: found.group.clone(),
            error,
        })?;
        match reach {
            GroupReach::Alone => {}
            GroupReach::Members => others.push(group_word(&name)),
            GroupReach::Unlisted => others.push(unlisted_group_word(&name)),
        }
    }
    if mode & OTHERS_WRITE != 0 {
        others.push(OTHERS.to_owned());
    }
    Ok(others)
}

/// Who besides `running` may replace what the folder `found` observed holds, or rename it away: as
/// [`others_who_may_change`], except that nobody may in a sticky folder, where others can only add their own entries.
pub(super) fn others_who_may_replace(found: &EntryStatus, running: &str) -> Result<Vec<String>, UnreadableGroup> {
    if found.status.mode & STICKY != 0 {
        return Ok(Vec::new());
    }
    others_who_may_change(found, running)
}

/// The words for the other members of the group `name`.
pub(super) fn group_word(name: &str) -> String {
    format!("the other members of its group {name}")
}

/// The words for the members of the group `name` that a directory service of the host may hold without listing them.
pub(super) fn unlisted_group_word(name: &str) -> String {
    format!(
        "{} (this host has account sources whose accounts cannot all be listed)",
        group_word(name)
    )
}

/// The `chmod` argument that ends what `others` may do: `g-w`, `o-w` or `go-w`.
pub(super) fn cleared_bits(others: &[String]) -> String {
    let group = others.iter().any(|other| other != OTHERS);
    let rest = others.iter().any(|other| other == OTHERS);
    let mut bits = String::new();
    if group {
        bits.push('g');
    }
    if rest {
        bits.push('o');
    }
    format!("{bits}-w")
}

/// Whether `chmod` can change who may write the folder at `path`: false on a volume of a kind that keeps no Unix modes
/// of its own and shows every entry with fixed ones, such as a Windows drive seen from WSL (9p or drvfs), FAT, exFAT,
/// NTFS through FUSE, VirtualBox shared folders and SMB shares. A volume that cannot be read is taken to keep them.
pub(super) fn keeps_modes(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;

    let Ok(name) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return true;
    };
    // SAFETY: an all-zero `statfs` is a valid value of a plain C structure; `statfs` fills it.
    let mut volume: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: the path is a terminated string and `volume` is writable.
    if unsafe { libc::statfs(name.as_ptr(), &mut volume) } != 0 {
        return true;
    }
    keeps_modes_of(&volume)
}

/// [`keeps_modes`] by the macOS volume's kind name.
#[cfg(target_os = "macos")]
fn keeps_modes_of(volume: &libc::statfs) -> bool {
    const WITHOUT_MODES: [&[u8]; 5] = [b"msdos", b"exfat", b"ntfs", b"smbfs", b"webdav"];
    let kind: Vec<u8> = volume
        .f_fstypename
        .iter()
        .take_while(|&&byte| byte != 0)
        .map(|&byte| byte as u8)
        .collect();
    !WITHOUT_MODES.contains(&kind.as_slice())
}

/// [`keeps_modes`] by the Linux volume's kind number.
#[cfg(not(target_os = "macos"))]
fn keeps_modes_of(volume: &libc::statfs) -> bool {
    /// 9p (a Windows drive in WSL 2), FAT, exFAT, FUSE block volumes (NTFS-3G), NTFS, NTFS3, VirtualBox shared
    /// folders, SMB, CIFS and SMB2.
    const WITHOUT_MODES: [u64; 10] = [
        0x0102_1997,
        0x4d44,
        0x2011_bab0,
        0x6573_5546,
        0x5346_544e,
        0x7366_746e,
        0x786f_4256,
        0x517b,
        0xff53_4d42,
        0xfe53_4d42,
    ];
    let kind = volume.f_type as u64 & 0xffff_ffff;
    !WITHOUT_MODES.contains(&kind)
}
