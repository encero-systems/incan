//! Whether a folder's access list gives accounts besides its owner rights to it, beyond what its mode says.
//!
//! On Linux a folder with an extended POSIX access list shows the list's mask in its group bits, not its owning
//! group's rights, so the mode alone cannot tell who may change it. Any entry beyond the owner, owning group and others
//! counts, in the access list and in the default list that new entries inherit. The lists are read from the
//! `system.posix_acl_access` and `system.posix_acl_default` attributes; a volume that keeps no access lists has none.
//!
//! On macOS access lists never show in the mode. An entry that allows anyone but the owner a right that changes the
//! folder or what it holds counts; deny entries do not, since macOS puts them on ordinary user folders. The list is
//! read with the public `acl_get_link_np` routines.
//!
//! An access list that cannot be read counts: the caller refuses.

use std::io;
use std::path::Path;

/// Whether the access list of the folder at `path`, which the account `owner` owns, gives another account rights to it.
pub(super) fn others_listed(path: &Path, owner: u32) -> io::Result<bool> {
    #[cfg(target_os = "macos")]
    return macos::others_allowed(path, owner);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = owner;
        Ok(posix::extra_entries(path, posix::ACCESS)? || posix::extra_entries(path, posix::DEFAULT)?)
    }
}

/// The POSIX access lists of Linux, as the kernel stores them in extended attributes.
#[cfg(any(not(target_os = "macos"), test))]
mod posix {
    use std::io;

    /// The attribute of the access list.
    #[cfg(not(target_os = "macos"))]
    pub(super) const ACCESS: &str = "system.posix_acl_access";
    /// The attribute of the default list that new entries inherit.
    #[cfg(not(target_os = "macos"))]
    pub(super) const DEFAULT: &str = "system.posix_acl_default";

    /// The version of the stored list.
    const VERSION: u32 = 2;
    /// The bytes of the version before the entries.
    const HEADER: usize = 4;
    /// The bytes of one entry: tag, rights and the account or group it names.
    const ENTRY: usize = 8;
    /// The tags of the three base entries: the owner, the owning group and everyone else.
    const BASE_TAGS: [u16; 3] = [0x01, 0x04, 0x20];

    /// Whether the list stored in the attribute `attribute` of `path` has an entry beyond the three base ones. A file
    /// without the attribute, or on a volume that keeps no access lists, has none.
    #[cfg(not(target_os = "macos"))]
    pub(super) fn extra_entries(path: &std::path::Path, attribute: &str) -> io::Result<bool> {
        use std::os::unix::ffi::OsStrExt;

        let named = std::ffi::CString::new(path.as_os_str().as_bytes())?;
        let key = std::ffi::CString::new(attribute)?;
        loop {
            // SAFETY: both names are terminated strings; a null buffer of size 0 asks only for the size.
            let size = unsafe { libc::lgetxattr(named.as_ptr(), key.as_ptr(), std::ptr::null_mut(), 0) };
            if size < 0 {
                let error = io::Error::last_os_error();
                return match error.raw_os_error() {
                    Some(libc::ENODATA | libc::ENOTSUP) => Ok(false),
                    _ => Err(error),
                };
            }
            let mut bytes = vec![0_u8; usize::try_from(size).unwrap_or_default()];
            // SAFETY: `bytes` holds `bytes.len()` writable bytes.
            let read = unsafe { libc::lgetxattr(named.as_ptr(), key.as_ptr(), bytes.as_mut_ptr().cast(), bytes.len()) };
            if read < 0 {
                let error = io::Error::last_os_error();
                match error.raw_os_error() {
                    // The list grew between the two reads.
                    Some(libc::ERANGE) => continue,
                    Some(libc::ENODATA) => return Ok(false),
                    _ => return Err(error),
                }
            }
            bytes.truncate(usize::try_from(read).unwrap_or_default());
            return has_extra_entries(&bytes);
        }
    }

    /// Whether the stored list `bytes` has an entry beyond the three base ones. A list of another version or length
    /// cannot be read.
    pub(super) fn has_extra_entries(bytes: &[u8]) -> io::Result<bool> {
        let unreadable = || io::Error::new(io::ErrorKind::InvalidData, "the access list is not in a known form");
        let (version, entries) = bytes.split_at_checked(HEADER).ok_or_else(unreadable)?;
        if u32::from_le_bytes(version.try_into().map_err(|_| unreadable())?) != VERSION || entries.len() % ENTRY != 0 {
            return Err(unreadable());
        }
        Ok(entries
            .chunks_exact(ENTRY)
            .any(|entry| !BASE_TAGS.contains(&u16::from_le_bytes([entry[0], entry[1]]))))
    }
}

/// The extended access lists of macOS, read with the public routines of `sys/acl.h` and `membership.h`.
#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::{c_char, c_int, c_void};
    use std::io;
    use std::path::Path;

    /// An access list, an entry of one, or the rights of an entry.
    type Handle = *mut c_void;

    /// `ACL_TYPE_EXTENDED`.
    const EXTENDED: c_int = 0x100;
    /// `ACL_FIRST_ENTRY` and `ACL_NEXT_ENTRY`.
    const FIRST_ENTRY: c_int = 0;
    const NEXT_ENTRY: c_int = -1;
    /// `ACL_EXTENDED_ALLOW`.
    const ALLOW: c_int = 1;
    /// `ID_TYPE_UID`.
    const USER_ID: c_int = 0;
    /// The rights that change a folder or what it holds: write data (add a file), append data (add a folder), delete,
    /// delete a child, write attributes, write extended attributes, write the access list, and change the owner.
    const WRITE_RIGHTS: [c_int; 8] = [1 << 2, 1 << 5, 1 << 4, 1 << 6, 1 << 8, 1 << 10, 1 << 12, 1 << 13];

    unsafe extern "C" {
        /// The access list of `path`, not following a last link; null with `errno` set, `ENOENT` when it has none and
        /// `ENOTSUP` on a volume that keeps none.
        fn acl_get_link_np(path: *const c_char, kind: c_int) -> Handle;
        /// The entry `which` of a list into `entry`; -1 past the last.
        fn acl_get_entry(acl: Handle, which: c_int, entry: *mut Handle) -> c_int;
        /// The tag of an entry into `tag`.
        fn acl_get_tag_type(entry: Handle, tag: *mut c_int) -> c_int;
        /// The rights of an entry into `rights`.
        fn acl_get_permset(entry: Handle, rights: *mut Handle) -> c_int;
        /// 1 where `rights` holds `right`.
        fn acl_get_perm_np(rights: Handle, right: c_int) -> c_int;
        /// The directory identifier an entry names, to be freed with `acl_free`; null with `errno` set.
        fn acl_get_qualifier(entry: Handle) -> *mut c_void;
        /// Frees what an `acl_` routine returned.
        fn acl_free(object: *mut c_void) -> c_int;
        /// The user or group id of a directory identifier and which of the two it is.
        fn mbr_uuid_to_id(uuid: *const u8, id: *mut libc::id_t, kind: *mut c_int) -> c_int;
    }

    /// What an `acl_` routine returned, freed when dropped.
    struct Freed(*mut c_void);

    impl Drop for Freed {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: a non-null result of an `acl_` routine, freed once.
                unsafe { acl_free(self.0) };
            }
        }
    }

    /// Whether the access list of `path` allows an account other than `owner` a right in [`WRITE_RIGHTS`].
    pub(super) fn others_allowed(path: &Path, owner: u32) -> io::Result<bool> {
        use std::os::unix::ffi::OsStrExt;

        let named = std::ffi::CString::new(path.as_os_str().as_bytes())?;
        // SAFETY: `named` is a terminated string.
        let acl = Freed(unsafe { acl_get_link_np(named.as_ptr(), EXTENDED) });
        if acl.0.is_null() {
            let error = io::Error::last_os_error();
            // A volume that keeps no access lists has none.
            return match error.raw_os_error() {
                Some(libc::ENOENT | libc::ENOTSUP | libc::EOPNOTSUPP) => Ok(false),
                _ => Err(error),
            };
        }
        let mut which = FIRST_ENTRY;
        let mut entry: Handle = std::ptr::null_mut();
        // SAFETY: `acl` is a live list and `entry` is writable; an entry lives as long as its list.
        while unsafe { acl_get_entry(acl.0, which, &mut entry) } == 0 {
            which = NEXT_ENTRY;
            if allows_another(entry, owner)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether the list entry `entry` allows an account other than `owner` a right in [`WRITE_RIGHTS`].
    fn allows_another(entry: Handle, owner: u32) -> io::Result<bool> {
        let mut tag: c_int = 0;
        // SAFETY: `entry` is a live entry and `tag` is writable.
        if unsafe { acl_get_tag_type(entry, &mut tag) } != 0 {
            return Err(io::Error::last_os_error());
        }
        if tag != ALLOW {
            return Ok(false);
        }
        let mut rights: Handle = std::ptr::null_mut();
        // SAFETY: as above; the rights live as long as the entry.
        if unsafe { acl_get_permset(entry, &mut rights) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `rights` is the entry's live rights.
        if !WRITE_RIGHTS
            .iter()
            .any(|&right| unsafe { acl_get_perm_np(rights, right) } == 1)
        {
            return Ok(false);
        }
        // SAFETY: `entry` is a live entry; the identifier it returns is freed by `Freed`.
        let qualifier = Freed(unsafe { acl_get_qualifier(entry) });
        if qualifier.0.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut id: libc::id_t = 0;
        let mut kind: c_int = -1;
        // SAFETY: the qualifier is a 16-byte directory identifier; `id` and `kind` are writable.
        let code = unsafe { mbr_uuid_to_id(qualifier.0.cast::<u8>(), &mut id, &mut kind) };
        if code != 0 {
            // An identifier the directory cannot name is nobody known to be the owner.
            return Ok(true);
        }
        Ok(!(kind == USER_ID && id == owner))
    }
}

#[cfg(test)]
mod tests {
    use super::posix::has_extra_entries;

    /// A stored list of the version and `(tag, rights, id)` entries given.
    fn stored(version: u32, entries: &[(u16, u16, u32)]) -> Vec<u8> {
        let mut bytes = version.to_le_bytes().to_vec();
        for (tag, rights, id) in entries {
            bytes.extend(tag.to_le_bytes());
            bytes.extend(rights.to_le_bytes());
            bytes.extend(id.to_le_bytes());
        }
        bytes
    }

    /// A list of the three base entries gives nobody more than the mode; a named account, a named group or a mask is an
    /// entry beyond them; a list of another version or length cannot be read.
    #[test]
    fn a_stored_list_with_an_entry_beyond_the_base_ones_counts() -> Result<(), std::io::Error> {
        let none = u32::MAX;
        let base = [(0x01, 7, none), (0x04, 5, none), (0x20, 5, none)];
        assert!(!has_extra_entries(&stored(2, &base))?);
        let named = [
            (0x01, 7, none),
            (0x02, 7, 1001),
            (0x04, 5, none),
            (0x10, 7, none),
            (0x20, 5, none),
        ];
        assert!(has_extra_entries(&stored(2, &named))?);
        let group = [
            (0x01, 7, none),
            (0x04, 5, none),
            (0x08, 5, 100),
            (0x10, 5, none),
            (0x20, 5, none),
        ];
        assert!(has_extra_entries(&stored(2, &group))?);
        assert!(has_extra_entries(&stored(1, &base)).is_err());
        let mut cut = stored(2, &base);
        cut.pop();
        assert!(has_extra_entries(&cut).is_err());
        assert!(has_extra_entries(&[2, 0]).is_err());
        Ok(())
    }

    /// On this Mac a scratch folder with an allow entry that lets everyone add files has others in its list; one with
    /// only a deny entry, or none, has not.
    #[cfg(target_os = "macos")]
    #[test]
    fn an_allow_entry_counts_and_a_deny_entry_does_not() -> crate::folder_owner::tests::TestResult {
        crate::folder_owner::tests::in_fresh("access-list", |root, path| {
            let owner: u32 = crate::own_owner()?.parse()?;
            assert!(!super::others_listed(root, owner)?);
            let chmod = |words: &[&str]| std::process::Command::new("/bin/chmod").args(words).arg(path).status();
            assert!(chmod(&["+a", "group:everyone deny delete"])?.success());
            assert!(!super::others_listed(root, owner)?);
            assert!(chmod(&["+a", "group:everyone allow add_file"])?.success());
            assert!(super::others_listed(root, owner)?);
            let running = owner.to_string();
            let refused = crate::folder_owner::own_folder(path, "home", &running)
                .err()
                .ok_or("a home whose access list lets everyone add files passed")?;
            assert!(
                refused.contains("has an access list that gives other accounts rights to it"),
                "{refused}"
            );
            assert!(refused.contains(&format!("run `chmod -N {path}`")), "{refused}");
            let inside = root.join("home");
            let held = crate::folder_owner::make_own_folder(crate::folder_owner::tests::text(&inside)?, "home")
                .err()
                .ok_or("a home was made in a folder whose access list lets everyone add files")?;
            assert!(held.contains(", which holds this home "), "{held}");
            assert!(!inside.exists());
            assert!(chmod(&["-N"])?.success());
            assert!(!super::others_listed(root, owner)?);
            Ok(())
        })
    }
}
