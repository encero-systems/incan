//! The user's own short folder for the sockets of resident processes.

use std::io;
use std::path::Path;

use crate::{entry_status, only_owner_reaches, own_owner, restrict_to_owner};

/// The user's private folder for sockets whose own folder has too long a path, made if it is missing.
///
/// A socket's path has room for about 100 bytes, so this one is short, and no environment variable moves it: every
/// process of one user gets the same folder. On Unix it is `/tmp/i-<user id>`. On Windows it is `.incan-run` in the
/// user's profile folder. It is not in `AppData`, since Windows shows a program from an app package its own copy of
/// new folders there, and two processes would then not find each other. A profile folder with a very long name leaves
/// too little room, so the caller still checks the length of each socket's path.
///
/// The folder is refused when it is a link, belongs to another user or is anything but a folder, and nobody but its
/// owner can reach it afterwards.
pub fn endpoint_folder() -> io::Result<String> {
    let (root, name) = host::location()?;
    private_folder(&root, &name)
}

/// Make the folder `name` in `root` private to this process's user, or refuse what is in its place.
fn private_folder(root: &str, name: &str) -> io::Result<String> {
    let folder = Path::new(root)
        .join(name)
        .into_os_string()
        .into_string()
        .map_err(|_| refused(root, "is not Unicode"))?;
    // Another process may make the folder at the same moment, so what is there now is judged in either case. A new
    // folder is private from its creation, in the creating call.
    match create_private_folder(&folder) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
        _ => {}
    }
    // A link could lead to another folder after these checks; a junction on Windows counts as one. Kind and owner come
    // from one observation of the entry itself.
    let found = entry_status(&folder)?;
    if found.status.link {
        return Err(refused(&folder, "is a link"));
    }
    if !found.status.directory {
        return Err(refused(&folder, "is not a folder"));
    }
    if found.owner != own_owner()? {
        return Err(refused(&folder, "belongs to another user"));
    }
    // A folder of this user that an earlier toolchain left open to others is closed. Nobody else can replace it
    // meanwhile: `/tmp` is sticky, and the profile folder is the user's.
    if !only_owner_reaches(&folder)? {
        restrict_to_owner(&folder)?;
    }
    Ok(folder)
}

/// Create the folder `folder` private from its creation: mode 0700 in the creating call on Unix, owned by the account
/// with an access list for it alone on Windows. A name in use is [`io::ErrorKind::AlreadyExists`].
fn create_private_folder(folder: &str) -> io::Result<()> {
    #[cfg(unix)]
    return std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700).create(folder);
    #[cfg(windows)]
    incan_std_primitives::ownership::create_private_folder(folder)
}

/// The refusal of a folder, with the reason.
fn refused(folder: &str, reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, format!("{folder} {reason}"))
}

/// The Unix side: a folder in `/tmp` named after the user.
#[cfg(unix)]
mod host {
    use std::io;

    /// The folder that holds the endpoint folder, and its name.
    pub(super) fn location() -> io::Result<(String, String)> {
        Ok(("/tmp".to_owned(), format!("i-{}", crate::own_owner()?)))
    }
}

/// The Windows side: a folder in the user's profile.
#[cfg(windows)]
mod host {
    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};

    /// `TOKEN_QUERY`: the right to read a token.
    const QUERY: u32 = 0x8;
    /// The longest path Windows knows, in 16-bit units.
    const LONGEST: u32 = 32_768;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        /// A constant that stands for this process and needs no closing.
        fn GetCurrentProcess() -> RawHandle;
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        /// Open the token of a process, which names its account; 0 on failure.
        fn OpenProcessToken(process: RawHandle, access: u32, token: *mut RawHandle) -> i32;
    }

    #[link(name = "userenv", kind = "raw-dylib")]
    unsafe extern "system" {
        /// Write the profile folder of the token's account into `folder`; 0 on failure.
        fn GetUserProfileDirectoryW(token: RawHandle, folder: *mut u16, length: *mut u32) -> i32;
    }

    /// The folder that holds the endpoint folder, and its name.
    pub(super) fn location() -> io::Result<(String, String)> {
        let mut token = std::ptr::null_mut();
        // SAFETY: the process handle is a constant, and the token is one writable handle.
        if unsafe { OpenProcessToken(GetCurrentProcess(), QUERY, &raw mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the call returned a new handle that nothing else owns.
        let token = unsafe { OwnedHandle::from_raw_handle(token) };
        let mut folder = vec![0_u16; LONGEST as usize];
        let mut length = LONGEST;
        // SAFETY: the token is open, and the buffer is writable for the length given.
        if unsafe { GetUserProfileDirectoryW(token.as_raw_handle(), folder.as_mut_ptr(), &raw mut length) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let end = folder.iter().position(|unit| *unit == 0).unwrap_or(folder.len());
        let profile =
            String::from_utf16(&folder[..end]).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        Ok((profile, ".incan-run".to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use std::io::ErrorKind;
    use std::path::Path;

    use super::{host, private_folder};
    use crate::{LocalListener, LocalStream, only_owner_reaches};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Run `body` with a new folder and remove the folder again.
    fn in_folder(name: &str, body: impl FnOnce(&Path, &str) -> TestResult) -> TestResult {
        let folder = std::env::temp_dir().join(format!("incan-endpoints-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder)?;
        let result = folder
            .to_str()
            .ok_or_else(|| "not Unicode".into())
            .and_then(|root| body(&folder, root));
        std::fs::remove_dir_all(&folder)?;
        result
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

    /// The folder is made once, is private, is the same on the next call, and carries a connection.
    #[test]
    fn the_folder_is_private_and_stays() -> TestResult {
        in_folder("made", |_, root| {
            let folder = private_folder(root, "run")?;
            assert!(only_owner_reaches(&folder)?);
            let socket = Path::new(&folder).join("s");
            let socket = socket.to_str().ok_or("not Unicode")?;
            let _listener = LocalListener::bind(socket)?;
            assert_eq!(private_folder(root, "run")?, folder);
            LocalStream::connect(socket)?;
            Ok(())
        })
    }

    /// A folder that others could reach is private afterwards.
    #[test]
    fn a_folder_open_to_others_is_closed() -> TestResult {
        in_folder("open", |parent, root| {
            std::fs::create_dir(parent.join("run"))?;
            let folder = parent.join("run");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755))?;
            }
            #[cfg(windows)]
            assert!(
                std::process::Command::new("icacls")
                    .arg(&folder)
                    .args(["/grant", "*S-1-1-0:(R)"])
                    .stdout(std::process::Stdio::null())
                    .status()?
                    .success()
            );
            let folder = folder.to_str().ok_or("not Unicode")?;
            assert!(!only_owner_reaches(folder)?);
            assert_eq!(private_folder(root, "run")?, folder);
            assert!(only_owner_reaches(folder)?);
            Ok(())
        })
    }

    /// A link and a file in the folder's place are refused and left as they are, and so is what the link leads to.
    #[test]
    fn a_link_and_a_file_are_refused() -> TestResult {
        in_folder("refused", |parent, root| {
            let target = parent.join("target");
            std::fs::create_dir(&target)?;
            let target = target.to_str().ok_or("not Unicode")?;
            let private = only_owner_reaches(target)?;
            link_folder(Path::new(target), &parent.join("link"))?;
            std::fs::write(parent.join("file"), "x")?;
            for name in ["link", "file"] {
                let error = private_folder(root, name).err().ok_or("the folder was accepted")?;
                assert_eq!(error.kind(), ErrorKind::PermissionDenied, "{name}: {error}");
                assert!(parent.join(name).exists());
            }
            assert_eq!(only_owner_reaches(target)?, private);
            assert!(private_folder(&format!("{root}/missing"), "run").is_err());
            Ok(())
        })
    }

    /// The host's own folder lies in an existing absolute folder and leaves the 22 bytes that a resident's socket
    /// name takes with the separator before it. This does not make the folder.
    #[test]
    fn the_hosts_folder_leaves_room_for_a_socket() -> TestResult {
        let (root, name) = host::location()?;
        assert!(Path::new(&root).is_absolute() && Path::new(&root).is_dir());
        // Windows allows 20 characters in a user's name; a domain can make the profile's name longer, up to this one.
        let longest = if cfg!(windows) {
            r"C:\Users\".len() + 58
        } else {
            root.len()
        };
        assert!(longest + 1 + name.len() + 22 <= 100);
        assert!(!crate::own_owner()?.is_empty());
        Ok(())
    }
}
