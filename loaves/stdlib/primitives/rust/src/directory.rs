//! Observe the process's own working directory for the primitive path layer and the authority boundary, which hand it
//! to the authority model as an input.

use std::io;
use std::path::PathBuf;

/// Return the current directory without requiring permission to read the directory's contents. Darwin's `getcwd`
/// requires that permission under Seatbelt; the kernel's self-query returns only the location.
#[cfg(target_os = "macos")]
pub fn program_current_dir() -> io::Result<PathBuf> {
    use std::ffi::{OsString, c_int, c_void};
    use std::os::unix::ffi::OsStringExt;

    /// The `proc_pidinfo` flavor that reports a process's current and root directory vnodes.
    const PROC_PIDVNODEPATHINFO: c_int = 9;
    /// The size of Darwin's `struct vnode_info`, which the observation does not read.
    const VNODE_INFO_BYTES: usize = 152;
    /// Darwin's `MAXPATHLEN`, the size of a vnode's NUL-terminated path.
    const PATH_BYTES: usize = 1024;
    unsafe extern "C" {
        /// Darwin's process information query from `<libproc.h>`, in the system library every program links.
        fn proc_pidinfo(pid: c_int, flavor: c_int, arg: u64, buffer: *mut c_void, size: c_int) -> c_int;
    }

    // Darwin's `struct proc_vnodepathinfo` holds the current directory's `struct vnode_info_path`, then the root
    // directory's; each is a `struct vnode_info` followed by the vnode's path. A reply of any other size is refused.
    let mut information = [0_u8; 2 * (VNODE_INFO_BYTES + PATH_BYTES)];
    let process = c_int::try_from(std::process::id()).map_err(io::Error::other)?;
    let size = c_int::try_from(information.len()).map_err(io::Error::other)?;
    // SAFETY: the self-query writes at most `size` bytes into the live buffer, which needs no alignment.
    let read = unsafe { proc_pidinfo(process, PROC_PIDVNODEPATHINFO, 0, information.as_mut_ptr().cast(), size) };
    if read <= 0 {
        return Err(io::Error::last_os_error());
    }
    let path = &information[VNODE_INFO_BYTES..VNODE_INFO_BYTES + PATH_BYTES];
    let absolute = read == size && path.first() == Some(&b'/');
    let (true, Some(length)) = (absolute, path.iter().position(|byte| *byte == 0)) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "no complete current directory path",
        ));
    };
    Ok(PathBuf::from(OsString::from_vec(path[..length].to_vec())))
}

/// Use the host working directory lookup where it does not require permission to read directory contents.
#[cfg(not(target_os = "macos"))]
pub fn program_current_dir() -> io::Result<PathBuf> {
    std::env::current_dir()
}

#[cfg(test)]
mod tests {
    /// The observation names the directory the process works in, even where the test's containment refuses the host
    /// lookup that reads the directory's contents.
    #[cfg(unix)]
    #[test]
    fn observes_the_working_directory() -> std::io::Result<()> {
        use std::os::unix::fs::MetadataExt;

        let observed = std::fs::metadata(super::program_current_dir()?)?;
        let current = std::fs::metadata(".")?;
        assert_eq!((observed.dev(), observed.ino()), (current.dev(), current.ino()));
        Ok(())
    }
}
