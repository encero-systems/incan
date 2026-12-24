//! Owner-only files for the compiler's private records, on every host.
//!
//! On Unix a private record is created with mode `0600`. On Windows a new file takes whatever access its folder
//! grants to others, so the record is created with a protected access list that grants the current user alone, before
//! any byte is written; the record keeps that list when it is renamed into place on the same volume. Until its
//! creating handle is closed nobody else can open it, so no handle from before the list was set can read the record.

use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;

/// Create `path` as a new file that only the current user can open, for writing. An existing file is an error.
pub(super) fn create_owner_only(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    host::create(&mut options, path)
}

#[cfg(unix)]
mod host {
    //! The record's mode is set as the file is created.

    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::unix::fs::OpenOptionsExt;
    use std::path::Path;

    /// Create the file with mode `0600`.
    pub(super) fn create(options: &mut OpenOptions, path: &Path) -> io::Result<File> {
        options.mode(0o600).open(path)
    }
}

#[cfg(windows)]
mod host {
    //! The record's access list is replaced, through the creating handle, by one protected entry for the current
    //! user's own account: nothing is inherited from the folder, and no group or other account is granted.

    use std::ffi::c_void;
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;

    /// The rights of an ordinary write handle (`FILE_GENERIC_WRITE`), and the right to replace its access list.
    const FILE_GENERIC_WRITE: u32 = 0x0012_0116;
    const WRITE_DAC: u32 = 0x0004_0000;
    const READ_CONTROL: u32 = 0x0002_0000;
    /// Every right on a file (`FILE_ALL_ACCESS`), granted to the owner's account.
    const FILE_ALL_ACCESS: u32 = 0x001F_01FF;
    const TOKEN_QUERY: u32 = 0x0008;
    /// `TOKEN_INFORMATION_CLASS::TokenUser`.
    const TOKEN_USER_CLASS: i32 = 1;
    const ACL_REVISION: u32 = 2;
    /// `SE_OBJECT_TYPE::SE_FILE_OBJECT`.
    const SE_FILE_OBJECT: i32 = 1;
    const DACL_SECURITY_INFORMATION: u32 = 0x0000_0004;
    const PROTECTED_DACL_SECURITY_INFORMATION: u32 = 0x8000_0000;
    /// The size of an `ACL` header and of an `ACCESS_ALLOWED_ACE` before its SID.
    const ACL_HEADER: u32 = 8;
    const ACE_BEFORE_SID: u32 = 8;

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn OpenProcessToken(process: *mut c_void, access: u32, token: *mut *mut c_void) -> i32;
        fn GetTokenInformation(
            token: *mut c_void,
            class: i32,
            information: *mut c_void,
            length: u32,
            returned: *mut u32,
        ) -> i32;
        fn GetLengthSid(sid: *mut c_void) -> u32;
        fn InitializeAcl(acl: *mut c_void, length: u32, revision: u32) -> i32;
        fn AddAccessAllowedAce(acl: *mut c_void, revision: u32, mask: u32, sid: *mut c_void) -> i32;
        fn SetSecurityInfo(
            handle: *mut c_void,
            object: i32,
            information: u32,
            owner: *mut c_void,
            group: *mut c_void,
            dacl: *mut c_void,
            sacl: *mut c_void,
        ) -> u32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    /// Create the file with the right to replace its access list, shared with nobody, then give it the owner-only list.
    /// Windows checks access only when a file is opened, so a handle another account opened between the two steps would
    /// go on reading. A file whose list cannot be set is removed and the failure returned.
    pub(super) fn create(options: &mut OpenOptions, path: &Path) -> io::Result<File> {
        let file = options
            .access_mode(FILE_GENERIC_WRITE | WRITE_DAC | READ_CONTROL)
            .share_mode(0)
            .open(path)?;
        if let Err(error) = restrict(&file) {
            drop(file);
            let _ = std::fs::remove_file(path);
            return Err(error);
        }
        Ok(file)
    }

    /// Replace the open file's access list with one protected entry that grants the current user every right.
    fn restrict(file: &File) -> io::Result<()> {
        let mut user = current_user()?;
        // The TOKEN_USER structure starts with the pointer to the user's SID, inside the same buffer.
        let sid = user.as_mut_ptr().cast::<*mut c_void>();
        // SAFETY: `current_user` returned a filled TOKEN_USER, whose first field is the SID pointer.
        let sid = unsafe { sid.read() };
        // SAFETY: `sid` points into `user`, which outlives every use below.
        let length = ACL_HEADER + ACE_BEFORE_SID + unsafe { GetLengthSid(sid) };
        let mut acl = vec![0_u32; length.div_ceil(4) as usize];
        let acl_pointer = acl.as_mut_ptr().cast::<c_void>();
        // SAFETY: `acl` holds `length` bytes, aligned for the ACL's DWORD fields; `sid` is valid as above.
        let built = unsafe {
            InitializeAcl(acl_pointer, length, ACL_REVISION) != 0
                && AddAccessAllowedAce(acl_pointer, ACL_REVISION, FILE_ALL_ACCESS, sid) != 0
        };
        if !built {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the handle is open with WRITE_DAC; the list is valid for the call.
        let status = unsafe {
            SetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                acl_pointer,
                std::ptr::null_mut(),
            )
        };
        match i32::try_from(status) {
            Ok(0) => Ok(()),
            Ok(code) => Err(io::Error::from_raw_os_error(code)),
            Err(_) => Err(io::Error::other(format!("SetSecurityInfo failed with {status:#x}"))),
        }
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
    pub(super) fn create(options: &mut OpenOptions, path: &Path) -> io::Result<File> {
        options.open(path)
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

    /// Nobody can open a private record while its creating handle is open, so no reader holds a handle from before its
    /// access list was set; once it is closed its owner reads it, and its list is one entry that is not inherited.
    #[cfg(windows)]
    #[test]
    fn a_private_record_is_not_shared_before_it_is_closed() -> Result<(), Box<dyn std::error::Error>> {
        /// `ERROR_SHARING_VIOLATION`.
        const SHARING_VIOLATION: i32 = 32;

        let root = tempfile::tempdir()?;
        let path = root.path().join("record");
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
}
