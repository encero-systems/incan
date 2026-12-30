//! Owner-only files for the compiler's private records, on every host.
//!
//! On Unix a private record is created with mode `0600`. On Windows a new file takes whatever access its folder
//! grants to others, so the record is created with its owner and a protected access list that grants the current user
//! alone: no moment exists at which another account can open it, not even for its access list. The record keeps that
//! list when it is renamed into place on the same volume.

use std::fs::File;
use std::io;
use std::path::Path;

/// Create `path` as a new file that only the current user can open, for writing. An existing file is an error.
pub(super) fn create_owner_only(path: &Path) -> io::Result<File> {
    host::create(path)
}

#[cfg(unix)]
mod host {
    //! The record's mode is set as the file is created.

    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::unix::fs::OpenOptionsExt;
    use std::path::Path;

    /// Create the file with mode `0600`.
    pub(super) fn create(path: &Path) -> io::Result<File> {
        OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)
    }
}

#[cfg(windows)]
mod host {
    //! The record is created with a security descriptor: the current user's own account owns it and has its one,
    //! protected access entry. Nothing is inherited from the folder, and no group or other account is granted.

    use std::ffi::c_void;
    use std::fs::File;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use std::path::Path;

    /// The rights of an ordinary write handle (`FILE_GENERIC_WRITE`).
    const FILE_GENERIC_WRITE: u32 = 0x0012_0116;
    /// `CREATE_NEW`: a name in use is refused.
    const CREATE_NEW: u32 = 1;
    /// `INVALID_HANDLE_VALUE`, which reports a file that could not be created.
    const INVALID_HANDLE: *mut c_void = usize::MAX as *mut c_void;
    /// The longest path, its closing zero included, that the call takes without the long form.
    const SHORT_PATH: usize = 248;
    /// Every right on a file (`FILE_ALL_ACCESS`), granted to the owner's account.
    const FILE_ALL_ACCESS: u32 = 0x001F_01FF;
    const TOKEN_QUERY: u32 = 0x0008;
    /// `TOKEN_INFORMATION_CLASS::TokenUser`.
    const TOKEN_USER_CLASS: i32 = 1;
    const ACL_REVISION: u32 = 2;
    const SECURITY_DESCRIPTOR_REVISION: u32 = 1;
    /// `SE_DACL_PROTECTED`: the folder's list adds nothing to the record's, now or later.
    const DACL_PROTECTED: u16 = 0x1000;
    /// The size of an `ACL` header and of an `ACCESS_ALLOWED_ACE` before its SID.
    const ACL_HEADER: u32 = 8;
    const ACE_BEFORE_SID: u32 = 8;

    #[link(name = "advapi32")]
    unsafe extern "system" {
        /// Open the token of a process, which names its account; 0 on failure.
        fn OpenProcessToken(process: *mut c_void, access: u32, token: *mut *mut c_void) -> i32;
        /// Write the user a token names into `information`; 0 on failure, with the length it needs in `returned`.
        fn GetTokenInformation(
            token: *mut c_void,
            class: i32,
            information: *mut c_void,
            length: u32,
            returned: *mut u32,
        ) -> i32;
        /// The bytes that an account's identifier takes.
        fn GetLengthSid(sid: *mut c_void) -> u32;
        /// Make an empty access list in memory of this length; 0 on failure.
        fn InitializeAcl(acl: *mut c_void, length: u32, revision: u32) -> i32;
        /// Add the entry that grants an account the rights in `mask` to a list; 0 on failure.
        fn AddAccessAllowedAce(acl: *mut c_void, revision: u32, mask: u32, sid: *mut c_void) -> i32;
        /// Make an empty security descriptor in the caller's memory; 0 on failure.
        fn InitializeSecurityDescriptor(descriptor: *mut c_void, revision: u32) -> i32;
        /// Make a descriptor name its owner, which stays in the caller's memory; 0 on failure.
        fn SetSecurityDescriptorOwner(descriptor: *mut c_void, owner: *mut c_void, defaulted: i32) -> i32;
        /// Make a descriptor name its access list, which stays in the caller's memory; 0 on failure.
        fn SetSecurityDescriptorDacl(descriptor: *mut c_void, present: i32, dacl: *mut c_void, defaulted: i32) -> i32;
        /// Set the flags in `mask`, here that the list takes nothing from the folder; 0 on failure.
        fn SetSecurityDescriptorControl(descriptor: *mut c_void, mask: u16, set: u16) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        /// A constant that stands for this process and needs no closing.
        fn GetCurrentProcess() -> *mut c_void;
        /// Close a handle; 0 on failure.
        fn CloseHandle(handle: *mut c_void) -> i32;
        /// Create the file `name` with the given security and open it; the value of an invalid handle on failure.
        fn CreateFileW(
            name: *const u16,
            access: u32,
            share: u32,
            security: *const SecurityAttributes,
            creation: u32,
            flags: u32,
            template: *mut c_void,
        ) -> *mut c_void;
    }

    /// `SECURITY_ATTRIBUTES`: the security a file is created with, and whether child processes inherit its handle.
    #[repr(C)]
    struct SecurityAttributes {
        size: u32,
        descriptor: *mut c_void,
        inherit: i32,
    }

    /// Create the file with its owner and its one access entry in the same step. Windows checks access only when a file
    /// is opened, so a list that is set after the file exists comes too late for a handle another account opened
    /// before: it would go on reading, or, where the folder's list let it, replace the record's list later. The
    /// creating handle is shared with nobody.
    pub(super) fn create(path: &Path) -> io::Result<File> {
        let name = wide_path(path)?;
        let mut user = current_user()?;
        // The TOKEN_USER structure starts with the pointer to the user's SID, inside the same buffer.
        let sid = user.as_mut_ptr().cast::<*mut c_void>();
        // SAFETY: `current_user` returned a filled TOKEN_USER, whose first field is the SID pointer.
        let sid = unsafe { sid.read() };
        // SAFETY: `sid` points into `user`, which outlives every use below.
        let length = ACL_HEADER + ACE_BEFORE_SID + unsafe { GetLengthSid(sid) };
        let mut acl = vec![0_u32; length.div_ceil(4) as usize];
        let acl_pointer = acl.as_mut_ptr().cast::<c_void>();
        // A SECURITY_DESCRIPTOR takes 40 bytes on 64-bit Windows, with pointer alignment.
        let mut descriptor = [0_u64; 5];
        let descriptor = descriptor.as_mut_ptr().cast::<c_void>();
        // SAFETY: `acl` holds `length` bytes, aligned for the ACL's DWORD fields, and `descriptor` is as large and as
        // aligned as the record; it only points to `sid` and `acl`, which outlive the creating call.
        let built = unsafe {
            InitializeAcl(acl_pointer, length, ACL_REVISION) != 0
                && AddAccessAllowedAce(acl_pointer, ACL_REVISION, FILE_ALL_ACCESS, sid) != 0
                && InitializeSecurityDescriptor(descriptor, SECURITY_DESCRIPTOR_REVISION) != 0
                && SetSecurityDescriptorOwner(descriptor, sid, 0) != 0
                && SetSecurityDescriptorDacl(descriptor, 1, acl_pointer, 0) != 0
                && SetSecurityDescriptorControl(descriptor, DACL_PROTECTED, DACL_PROTECTED) != 0
        };
        if !built {
            return Err(io::Error::last_os_error());
        }
        let security = SecurityAttributes {
            size: u32::try_from(size_of::<SecurityAttributes>()).map_err(io::Error::other)?,
            descriptor,
            inherit: 0,
        };
        // SAFETY: the name is zero-ended, and the security, its descriptor, list and SID live for the call.
        let handle = unsafe {
            CreateFileW(
                name.as_ptr(),
                FILE_GENERIC_WRITE,
                0,
                &raw const security,
                CREATE_NEW,
                0,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the call returned a new handle that nothing else owns.
        Ok(unsafe { File::from_raw_handle(handle) })
    }

    /// The path as the creating call takes it: zero-ended UTF-16, in the long form where the short one is too long, as
    /// the standard library does for its own calls. A path that holds a zero is refused, since the call would see only
    /// its start.
    fn wide_path(path: &Path) -> io::Result<Vec<u16>> {
        let units = |text: &std::ffi::OsStr| text.encode_wide().collect::<Vec<u16>>();
        let prefix = |text: &str| text.encode_utf16().collect::<Vec<u16>>();
        let mut name = units(path.as_os_str());
        if name.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a path holds a zero character",
            ));
        }
        if name.len() >= SHORT_PATH && !name.starts_with(&prefix(r"\\?\")) {
            let full = units(std::path::absolute(path)?.as_os_str());
            name = match full.strip_prefix(prefix(r"\\").as_slice()) {
                Some(share) => [prefix(r"\\?\UNC\").as_slice(), share].concat(),
                None => [prefix(r"\\?\"), full].concat(),
            };
        }
        name.push(0);
        Ok(name)
    }

    /// The current process token's TOKEN_USER information, in a buffer aligned for its pointer.
    fn current_user() -> io::Result<Vec<usize>> {
        let mut token = std::ptr::null_mut();
        // SAFETY: the pseudo handle of the current process needs no closing; `token` receives a new handle.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut needed = 0;
        // SAFETY: a zero-length query only reports the length the information needs.
        unsafe { GetTokenInformation(token, TOKEN_USER_CLASS, std::ptr::null_mut(), 0, &mut needed) };
        let mut buffer = vec![0_usize; (needed as usize).div_ceil(size_of::<usize>()).max(1)];
        let length = u32::try_from(buffer.len() * size_of::<usize>()).unwrap_or(u32::MAX);
        // SAFETY: `buffer` holds `length` bytes; `token` is the handle opened above.
        let read =
            unsafe { GetTokenInformation(token, TOKEN_USER_CLASS, buffer.as_mut_ptr().cast(), length, &mut needed) };
        let result = if read == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(buffer)
        };
        // SAFETY: `token` was opened above and is closed once.
        unsafe { CloseHandle(token) };
        result
    }
}

#[cfg(not(any(unix, windows)))]
mod host {
    //! A host with neither Unix modes nor Windows access lists creates the file as its folder allows.

    use std::fs::{File, OpenOptions};
    use std::io;
    use std::path::Path;

    /// Create the file with the folder's access.
    pub(super) fn create(path: &Path) -> io::Result<File> {
        OpenOptions::new().write(true).create_new(true).open(path)
    }
}

#[cfg(test)]
mod tests {
    /// A private record is created new, writable, and on Unix readable by its owner alone.
    #[test]
    fn a_private_record_is_new_and_owner_only() -> Result<(), Box<dyn std::error::Error>> {
        use std::io::Write;

        let root = tempfile::tempdir()?;
        let path = root.path().join("record");
        super::create_owner_only(&path)?.write_all(b"private")?;
        assert_eq!(std::fs::read(&path)?, b"private");
        assert!(
            super::create_owner_only(&path).is_err(),
            "an existing record was opened again"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path)?.permissions().mode() & 0o777, 0o600);
        }
        Ok(())
    }

    /// Nobody can read a private record while its creating handle is open; once it is closed its owner reads it, and
    /// its list is one entry that is not inherited, also where its path is too long for the short form.
    #[cfg(windows)]
    #[test]
    fn a_private_record_is_not_shared_before_it_is_closed() -> Result<(), Box<dyn std::error::Error>> {
        /// `ERROR_SHARING_VIOLATION`.
        const SHARING_VIOLATION: i32 = 32;

        let root = tempfile::tempdir()?;
        let folder = root.path().join("x".repeat(200));
        std::fs::create_dir(&folder)?;
        let path = folder.join("y".repeat(100));
        let file = super::create_owner_only(&path)?;
        let early = std::fs::File::open(&path).err().and_then(|error| error.raw_os_error());
        assert_eq!(early, Some(SHARING_VIOLATION));
        drop(file);
        assert_eq!(std::fs::read(&path)?, b"");
        let listed = std::process::Command::new("icacls").arg(&path).output()?;
        let listed = String::from_utf8_lossy(&listed.stdout).into_owned();
        assert_eq!(listed.matches(":(").count(), 1, "{listed}");
        assert!(listed.contains(":(F)"), "{listed}");
        Ok(())
    }

    /// Another account never gets a handle to a private record, not even one that asks only to replace its access list,
    /// in a folder whose own list grants everyone every right. The other account is this process's own without its
    /// user: a thread whose token keeps the groups and may use the user only to be refused. It asks again and again
    /// while records are created, because a record that became private in a second step could be opened between the
    /// two.
    #[cfg(windows)]
    #[test]
    fn another_account_never_opens_a_private_record() -> Result<(), Box<dyn std::error::Error>> {
        use std::sync::atomic::{AtomicBool, Ordering};

        let root = tempfile::tempdir()?;
        let granted = std::process::Command::new("icacls")
            .arg(root.path())
            .args(["/grant", "*S-1-1-0:(OI)(CI)F"])
            .output()?;
        assert!(granted.status.success());
        let ended = AtomicBool::new(false);
        let (open, record) = (root.path().join("open"), root.path().join("record"));
        std::fs::write(&open, b"")?;
        std::thread::scope(|scope| {
            let other = scope.spawn(|| -> std::io::Result<usize> {
                other_account::become_it()?;
                // The folder does let this account in: only the record's own list refuses it.
                other_account::open_to_replace_the_list(&open)?;
                let mut opened = 0;
                while !ended.load(Ordering::Relaxed) {
                    opened += usize::from(other_account::open_to_replace_the_list(&record).is_ok());
                }
                Ok(opened)
            });
            let created = (0..2_000).try_for_each(|_| {
                drop(super::create_owner_only(&record)?);
                std::fs::remove_file(&record)
            });
            ended.store(true, Ordering::Relaxed);
            let opened = other.join().map_err(|_| "the other account's thread failed")??;
            created?;
            assert_eq!(opened, 0, "another account opened a private record");
            Ok(())
        })
    }

    /// A thread that acts as another account of this machine, without a second account, a privilege or a password.
    #[cfg(windows)]
    mod other_account {
        use std::ffi::c_void;
        use std::io;
        use std::os::windows::fs::OpenOptionsExt;
        use std::path::Path;

        /// `READ_CONTROL | WRITE_DAC`, which Windows checks against the access list alone, never against sharing.
        const REPLACE_LIST: u32 = 0x0002_0000 | 0x0004_0000;
        /// `TOKEN_DUPLICATE | TOKEN_IMPERSONATE | TOKEN_QUERY`.
        const TOKEN_RIGHTS: u32 = 0x2 | 0x4 | 0x8;
        /// `TokenUser`.
        const TOKEN_USER: i32 = 1;

        /// `SID_AND_ATTRIBUTES`, which is also the whole of `TOKEN_USER`.
        #[repr(C)]
        struct Account {
            sid: *mut c_void,
            attributes: u32,
        }

        #[link(name = "advapi32")]
        unsafe extern "system" {
            /// Open the token of a process, which names its account; 0 on failure.
            fn OpenProcessToken(process: *mut c_void, access: u32, token: *mut *mut c_void) -> i32;
            /// Write the user a token names into `information`; 0 on failure, with the length it needs in `returned`.
            fn GetTokenInformation(t: *mut c_void, class: i32, into: *mut c_void, size: u32, needed: *mut u32) -> i32;
            /// Make a token like `token` in which the `disabled` accounts count only for refusals; 0 on failure.
            fn CreateRestrictedToken(
                token: *mut c_void,
                flags: u32,
                disabled_count: u32,
                disabled: *const Account,
                deleted_count: u32,
                deleted: *const c_void,
                restricted_count: u32,
                restricted: *const c_void,
                made: *mut *mut c_void,
            ) -> i32;
            /// Let the calling thread act with a token from now on; 0 on failure.
            fn ImpersonateLoggedOnUser(token: *mut c_void) -> i32;
        }

        #[link(name = "kernel32")]
        unsafe extern "system" {
            /// A constant that stands for this process and needs no closing.
            fn GetCurrentProcess() -> *mut c_void;
            /// Close a handle; 0 on failure.
            fn CloseHandle(handle: *mut c_void) -> i32;
        }

        /// Give the calling thread this process's token with its user kept only for refusals, until the thread ends.
        pub(super) fn become_it() -> io::Result<()> {
            let (mut own, mut other, mut needed) = (std::ptr::null_mut(), std::ptr::null_mut(), 0);
            let mut user = [0_usize; 32];
            // SAFETY: every output is writable, `user` is larger than the record and aligned for it, the record's SID
            // lies inside `user`, and each handle is closed once, after its last use.
            unsafe {
                if OpenProcessToken(GetCurrentProcess(), TOKEN_RIGHTS, &raw mut own) == 0 {
                    return Err(io::Error::last_os_error());
                }
                let size = u32::try_from(size_of_val(&user)).map_err(io::Error::other)?;
                let record = user.as_mut_ptr().cast::<Account>();
                let became = GetTokenInformation(own, TOKEN_USER, record.cast(), size, &raw mut needed) != 0
                    && CreateRestrictedToken(
                        own,
                        0,
                        1,
                        record,
                        0,
                        std::ptr::null(),
                        0,
                        std::ptr::null(),
                        &raw mut other,
                    ) != 0
                    && ImpersonateLoggedOnUser(other) != 0;
                let outcome = if became {
                    Ok(())
                } else {
                    Err(io::Error::last_os_error())
                };
                CloseHandle(own);
                if !other.is_null() {
                    CloseHandle(other);
                }
                outcome
            }
        }

        /// Open an existing file only to read and replace its access list, sharing it with everyone.
        pub(super) fn open_to_replace_the_list(path: &Path) -> io::Result<()> {
            std::fs::OpenOptions::new()
                .access_mode(REPLACE_LIST)
                .open(path)
                .map(drop)
        }
    }
}
