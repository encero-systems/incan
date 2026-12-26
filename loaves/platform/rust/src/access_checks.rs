//! Whether the system's file-access checks bind this process.

use std::io;

/// Whether this process may open files that an ordinary process of its user may not.
///
/// A caller skips what only an ordinary process can show, such as the refusal of a file without rights. A wrong
/// `false` makes such a check fail loudly and a wrong `true` hides it, so only what is certain counts:
/// - On Unix, the effective user is the superuser.
/// - On Windows, the process is elevated, or its backup or restore privilege is enabled.
///
/// `true` is no promise that every open succeeds. Windows refuses to write to a file marked read-only whoever asks,
/// and the two privileges work only in an open that names them. `false` leaves out what can still open a file: a right
/// that the file itself grants, the owner's power to change those rights, a Linux capability of a process that is not
/// the superuser, and a Windows privilege that the process holds but has not enabled. An error is the system's own.
pub fn access_checks_bypassed() -> io::Result<bool> {
    #[cfg(unix)]
    {
        // SAFETY: the call takes nothing and cannot fail.
        Ok(unsafe { libc::geteuid() } == 0)
    }
    #[cfg(windows)]
    {
        windows::Token::of_this_process()?.bypasses_access_checks()
    }
}

/// The Windows side: what the process's access token says.
#[cfg(windows)]
mod windows {
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};

    /// `TOKEN_QUERY`: the right to read a token.
    const QUERY: u32 = 0x8;
    /// `TokenPrivileges`: a count and that many privileges.
    const PRIVILEGES: i32 = 3;
    /// `TokenElevation`: one integer, not 0 in an elevated token.
    const ELEVATION: i32 = 20;
    /// `SE_PRIVILEGE_ENABLED`.
    const ENABLED: u32 = 0x2;
    /// `SE_BACKUP_PRIVILEGE`, which reads any file.
    const BACKUP: u32 = 17;
    /// `SE_RESTORE_PRIVILEGE`, which writes any file.
    const RESTORE: u32 = 18;
    /// How many integers the list of privileges takes at most: a count, and three for each of the 64 that a token's
    /// own mask of privileges can hold.
    const LIST: usize = 1 + 3 * 64;

    #[link(name = "advapi32")]
    unsafe extern "system" {
        /// Open the token of a process; 0 on failure.
        fn OpenProcessToken(process: RawHandle, access: u32, token: *mut RawHandle) -> i32;
        /// Read one kind of information from a token; 0 on failure, also when the buffer is too small.
        fn GetTokenInformation(
            token: RawHandle,
            class: i32,
            information: *mut c_void,
            size: u32,
            needed: *mut u32,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        /// A constant that stands for this process and is not closed.
        fn GetCurrentProcess() -> RawHandle;
    }

    /// An access token that can be read.
    pub(super) struct Token(OwnedHandle);

    impl Token {
        /// The token that this process's files are opened with.
        pub(super) fn of_this_process() -> io::Result<Self> {
            let mut token = std::ptr::null_mut();
            // SAFETY: the process handle is the constant for this process, and `token` is one writable handle.
            if unsafe { OpenProcessToken(GetCurrentProcess(), QUERY, &raw mut token) } == 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: the call returned a new handle that nothing else owns.
            Ok(Self(unsafe { OwnedHandle::from_raw_handle(token) }))
        }

        /// Fill `record` with one kind of information.
        fn read<T>(&self, class: i32, record: &mut T) -> io::Result<()> {
            let size = u32::try_from(size_of::<T>()).map_err(io::Error::other)?;
            let mut needed = 0;
            // SAFETY: the token is open, and `record` is writable for the size given. Every caller passes a type of
            // plain integers or a handle, for which any bytes are a value.
            let read = unsafe {
                GetTokenInformation(
                    self.0.as_raw_handle(),
                    class,
                    (&raw mut *record).cast(),
                    size,
                    &raw mut needed,
                )
            };
            if read == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        /// Whether the token is elevated or has one of the two privileges enabled.
        pub(super) fn bypasses_access_checks(&self) -> io::Result<bool> {
            let mut elevated = 0_u32;
            self.read(ELEVATION, &mut elevated)?;
            let mut list = [0_u32; LIST];
            self.read(PRIVILEGES, &mut list)?;
            Ok(elevated != 0 || is_enabled(&list, BACKUP) || is_enabled(&list, RESTORE))
        }
    }

    /// Whether a token's list of privileges, `TOKEN_PRIVILEGES` as integers, has this one enabled. An entry is the two
    /// halves of the privilege's number, whose high half is 0 for every privilege of Windows itself, and its state.
    fn is_enabled(list: &[u32], privilege: u32) -> bool {
        let Some((&count, entries)) = list.split_first() else {
            return false;
        };
        entries
            .as_chunks::<3>()
            .0
            .iter()
            .take(usize::try_from(count).unwrap_or(0))
            .any(|&[low, high, state]| low == privilege && high == 0 && state & ENABLED != 0)
    }

    #[cfg(test)]
    mod tests {
        use super::{BACKUP, FromRawHandle, LIST, OwnedHandle, PRIVILEGES, RESTORE, RawHandle, Token, is_enabled};

        /// `SE_CHANGE_NOTIFY_PRIVILEGE`, which Windows enables in every ordinary process.
        const CHANGE_NOTIFY: u32 = 23;
        /// `TokenElevationType`, and its value for the restricted token of an administrator.
        const ELEVATION_TYPE: i32 = 18;
        const RESTRICTED: u32 = 3;
        /// `TokenLinkedToken`: the elevated token that belongs to a restricted one, to read and not to use.
        const LINKED: i32 = 19;

        /// The list of a real process is read rightly: it has the one privilege that every process has enabled.
        #[test]
        fn an_enabled_privilege_is_found_in_this_process() -> std::io::Result<()> {
            let mut list = [0_u32; LIST];
            Token::of_this_process()?.read(PRIVILEGES, &mut list)?;
            assert!(is_enabled(&list, CHANGE_NOTIFY));
            Ok(())
        }

        /// A privilege counts only when it is enabled, inside the count and of Windows itself.
        #[test]
        fn a_privilege_must_be_enabled() {
            assert!(is_enabled(&[2, CHANGE_NOTIFY, 0, 3, BACKUP, 0, 2], BACKUP));
            assert!(is_enabled(&[1, RESTORE, 0, 3], RESTORE));
            assert!(!is_enabled(&[1, BACKUP, 0, 0], BACKUP));
            assert!(!is_enabled(&[1, BACKUP, 0, 1], BACKUP));
            assert!(!is_enabled(&[1, BACKUP, 1, 2], BACKUP));
            assert!(!is_enabled(&[1, CHANGE_NOTIFY, 0, 2, BACKUP, 0, 2], BACKUP));
            assert!(!is_enabled(&[], BACKUP));
        }

        /// An elevated token answers true. An administrator's ordinary process can read the elevated token that
        /// belongs to its own without being elevated; for any other user there is none, and nothing is shown.
        #[test]
        fn an_elevated_token_bypasses_the_checks() -> std::io::Result<()> {
            let own = Token::of_this_process()?;
            let mut kind = 0_u32;
            own.read(ELEVATION_TYPE, &mut kind)?;
            if kind != RESTRICTED {
                return Ok(());
            }
            assert!(!own.bypasses_access_checks()?);
            let mut linked: RawHandle = std::ptr::null_mut();
            own.read(LINKED, &mut linked)?;
            // SAFETY: the call returned a new handle that nothing else owns.
            let elevated = Token(unsafe { OwnedHandle::from_raw_handle(linked) });
            assert!(elevated.bypasses_access_checks()?);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::access_checks_bypassed;

    /// The answer agrees with what an open does: where the checks bind, a file without rights is refused. The Windows
    /// test below uses a folder of the system, as Windows has no mode to take a file's rights with.
    #[cfg(unix)]
    #[test]
    fn a_bound_process_is_refused_a_file_without_rights() -> std::io::Result<()> {
        use std::os::unix::fs::PermissionsExt;

        let path = std::env::temp_dir().join(format!("incan-access-{}", std::process::id()));
        std::fs::write(&path, "x")?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000))?;
        let opened = std::fs::File::open(&path).is_ok();
        std::fs::remove_file(&path)?;
        assert!(access_checks_bypassed()? || !opened);
        Ok(())
    }

    /// The answer agrees with what an open does: an ordinary process is refused a folder of the system's own.
    #[cfg(windows)]
    #[test]
    fn a_bound_process_is_refused_a_folder_of_the_system() -> Result<(), Box<dyn std::error::Error>> {
        let folder = std::path::Path::new(&std::env::var("SystemRoot")?).join("System32\\config");
        if !access_checks_bypassed()? {
            let refused = std::fs::read_dir(folder).err().ok_or("the folder was opened")?;
            assert_eq!(refused.kind(), std::io::ErrorKind::PermissionDenied);
        }
        Ok(())
    }
}
