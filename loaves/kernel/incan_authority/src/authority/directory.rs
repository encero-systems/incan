//! Observe the process's working directory for standard sources that predate the observation in `std.primitives`.
//! A relink from a toolchain built from those sources compiles them against this tree, so this export stays until no
//! base toolchain predates the move. Nothing in this tree calls it: the authority model takes the directory as input.

use std::io;
use std::path::PathBuf;

/// Return the current directory without requiring permission to read the directory's contents.
/// Darwin's `getcwd` requires that permission under Seatbelt. The kernel's self-query returns only the location.
#[cfg(target_os = "macos")]
pub fn program_current_dir() -> io::Result<PathBuf> {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    // SAFETY: proc_vnodepathinfo contains only C integer fields and fixed arrays, so zero initializes it.
    let mut information: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
    let size = libc::c_int::try_from(std::mem::size_of_val(&information)).map_err(io::Error::other)?;
    // SAFETY: the self-query writes at most `size` bytes into its live proc_vnodepathinfo buffer.
    let read = unsafe {
        libc::proc_pidinfo(
            libc::getpid(),
            libc::PROC_PIDVNODEPATHINFO,
            0,
            (&raw mut information).cast(),
            size,
        )
    };
    if read <= 0 {
        return Err(io::Error::last_os_error());
    }
    let path = information.pvi_cdir.vip_path.as_flattened();
    let absolute = read == size && path.first() == Some(&b'/'.cast_signed());
    let (true, Some(length)) = (absolute, path.iter().position(|byte| *byte == 0)) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "no complete current directory path",
        ));
    };
    let bytes = path[..length].iter().map(|byte| byte.cast_unsigned());
    Ok(PathBuf::from(OsString::from_vec(bytes.collect())))
}

/// Use the host working directory lookup where it does not require permission to read directory contents.
#[cfg(not(target_os = "macos"))]
pub fn program_current_dir() -> io::Result<PathBuf> {
    std::env::current_dir()
}
