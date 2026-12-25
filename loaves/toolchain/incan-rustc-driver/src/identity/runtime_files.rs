//! The files of the running compiler: the shared library this process loaded, and the program beside it.

use std::fs;
use std::path::{Path, PathBuf};

use super::IdentityError;

/// The compiler program of the toolchain installed at `sysroot`, under the name this host gives a program. Windows runs
/// `bin/rustc` without its `.exe`, but opens no file of that name.
pub(crate) fn compiler_program(sysroot: &Path) -> PathBuf {
    sysroot
        .join("bin")
        .join(format!("rustc{}", std::env::consts::EXE_SUFFIX))
}

/// Dynamic loader metadata for the library owning the embedded rustc entry point (Unix ABI).
#[cfg(unix)]
#[repr(C)]
struct DlInfo {
    name: *const std::ffi::c_char,
    base: *mut std::ffi::c_void,
    symbol: *const std::ffi::c_char,
    address: *mut std::ffi::c_void,
}

#[cfg(unix)]
#[cfg_attr(target_os = "linux", link(name = "dl"))]
unsafe extern "C" {
    /// Query the loaded object owning an address; the returned strings remain owned by the loader.
    fn dladdr(address: *const std::ffi::c_void, info: *mut DlInfo) -> std::ffi::c_int;
}

/// Verify the object actually loaded by this process, rather than a similarly named file on disk.
#[cfg(unix)]
pub(super) fn loaded_library() -> Result<PathBuf, IdentityError> {
    let mut info = DlInfo {
        name: std::ptr::null(),
        base: std::ptr::null_mut(),
        symbol: std::ptr::null(),
        address: std::ptr::null_mut(),
    };
    let address = rustc_driver::run_compiler as *const () as *const std::ffi::c_void;
    // The function address belongs to a loaded object and the output points to an initialized ABI-sized record.
    let found = unsafe { dladdr(address, &mut info) };
    if found == 0 || info.name.is_null() {
        return Err(IdentityError::Mismatch(
            "cannot identify the loaded rustc_driver library".into(),
        ));
    }
    // A successful dladdr owns this nonnull, NUL-terminated name for the lifetime of the loaded object.
    let name = unsafe { std::ffi::CStr::from_ptr(info.name) };
    use std::os::unix::ffi::OsStrExt;
    Ok(fs::canonicalize(Path::new(std::ffi::OsStr::from_bytes(
        name.to_bytes(),
    )))?)
}

/// Verify the module actually loaded by this process: Windows names the DLL that holds an address through
/// `GetModuleHandleExW` and `GetModuleFileNameW`, without taking a reference on it.
#[cfg(windows)]
pub(super) fn loaded_library() -> Result<PathBuf, IdentityError> {
    use std::os::windows::ffi::OsStringExt;

    /// `GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT`.
    const FROM_ADDRESS_UNCHANGED: u32 = 0x4 | 0x2;
    /// The longest path `GetModuleFileNameW` can return with the long-path prefix.
    const MAX_NAME: usize = 32_768;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        /// Find the handle of the module that holds `address`; returns zero on failure.
        fn GetModuleHandleExW(flags: u32, address: *const u16, module: *mut *mut std::ffi::c_void) -> i32;
        /// Write the path of `module` into `name`, at most `size` units; returns the units written, zero on failure.
        fn GetModuleFileNameW(module: *mut std::ffi::c_void, name: *mut u16, size: u32) -> u32;
    }

    // The address of a function of another DLL is a jump inside this program, which names the program itself. A static
    // has no such stand-in: its address is always inside the DLL that defines it.
    let address = (&raw const rustc_driver::USING_INTERNAL_FEATURES).cast::<u16>();
    let mut module = std::ptr::null_mut();
    // SAFETY: with FROM_ADDRESS the address is only looked up, and the call writes one module handle.
    if unsafe { GetModuleHandleExW(FROM_ADDRESS_UNCHANGED, address, &mut module) } == 0 || module.is_null() {
        return Err(IdentityError::Mismatch(
            "cannot identify the loaded rustc_driver library".into(),
        ));
    }
    let mut name = vec![0_u16; MAX_NAME];
    let size = u32::try_from(name.len()).map_err(std::io::Error::other)?;
    // SAFETY: the module stays loaded while its code runs, and the call writes at most `size` units.
    let written = unsafe { GetModuleFileNameW(module, name.as_mut_ptr(), size) };
    let written = usize::try_from(written).map_err(std::io::Error::other)?;
    if written == 0 || written >= name.len() {
        return Err(IdentityError::Mismatch(
            "cannot name the loaded rustc_driver library".into(),
        ));
    }
    name.truncate(written);
    Ok(fs::canonicalize(PathBuf::from(std::ffi::OsString::from_wide(&name)))?)
}

/// Unsupported loader APIs are a refusal, never an unverified assumption about library identity.
#[cfg(not(any(unix, windows)))]
pub(super) fn loaded_library() -> Result<PathBuf, IdentityError> {
    Err(IdentityError::Mismatch(
        "this platform's loaded-library identity API is not implemented".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::{compiler_program, loaded_library};
    use std::env::consts::{DLL_PREFIX, DLL_SUFFIX};

    /// The loaded library is the shared compiler library, not this program, and the toolchain it came from holds a
    /// compiler program that opens by the name this host gives it.
    #[test]
    fn the_loaded_library_is_the_compiler_library_of_a_toolchain() -> Result<(), Box<dyn std::error::Error>> {
        let library = loaded_library()?;
        let name = library
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("the library has no name")?;
        assert!(
            name.starts_with(&format!("{DLL_PREFIX}rustc_driver")) && name.ends_with(DLL_SUFFIX),
            "{} is not the compiler library",
            library.display()
        );
        let compiler = library
            .ancestors()
            .map(compiler_program)
            .find(|program| program.is_file())
            .ok_or("no toolchain holds the loaded library")?;
        std::fs::File::open(compiler)?;
        Ok(())
    }
}
