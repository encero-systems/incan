//! Fail closed on a detached compiler or shared library before invoking embedded rustc.

use std::fs;
use std::path::{Path, PathBuf};

mod library_proof;

/// Startup refusals distinguish missing build evidence from a mismatched runtime.
#[derive(Debug, thiserror::Error)]
pub enum IdentityError {
    /// The process inherited an ambient unstable-feature permission.
    #[error("RUSTC_BOOTSTRAP is forbidden, including inherited values")]
    Bootstrap,
    /// Oven did not supply the driver's build-bound identity evidence.
    #[error("driver build is missing `{0}` identity evidence")]
    Missing(&'static str),
    /// The requested runtime differs from the exact compiler used to build this executable.
    #[error("driver identity mismatch: {0}")]
    Mismatch(String),
    /// Reading or executing the selected compiler failed before compilation began.
    #[error("cannot verify driver identity: {0}")]
    Io(#[from] std::io::Error),
}

/// Exact sysroot and compiler identity, admitted only after shared-library byte equivalence is proved.
pub struct DriverIdentity {
    /// Canonical sysroot, at whatever path it is installed, whose compiler and loaded driver library match the
    /// build evidence.
    pub sysroot: PathBuf,
    /// Complete compiler identity checked against the embedded build evidence.
    pub toolchain: String,
    /// Host target reported by that exact pinned compiler.
    pub target: String,
    /// Prevent other modules from constructing an identity without verification.
    _verified: (),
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
fn loaded_library() -> Result<PathBuf, IdentityError> {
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

/// Verify the module actually loaded by this process, which Windows finds by the library's file name. The address of a
/// library's function cannot name it there: in a program that imports the function it is the address of a jump inside
/// that program. The file name holds the library's own hash, and the loader binds an import to the one module it has
/// loaded under that name.
#[cfg(windows)]
fn loaded_library() -> Result<PathBuf, IdentityError> {
    let library = option_env!("INCAN_DRIVER_LIBRARY").ok_or(IdentityError::Missing("INCAN_DRIVER_LIBRARY"))?;
    let name = Path::new(library)
        .file_name()
        .ok_or_else(|| IdentityError::Mismatch("the built rustc_driver library has no file name".into()))?;
    loaded_module(name)
}

/// The resolved path of the module this process has loaded under the file name `name`, through `GetModuleHandleW`,
/// which takes no reference on it, and `GetModuleFileNameW`.
#[cfg(windows)]
fn loaded_module(name: &std::ffi::OsStr) -> Result<PathBuf, IdentityError> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    /// The longest path `GetModuleFileNameW` can return with the long-path prefix.
    const MAX_NAME: usize = 32_768;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        /// Find the loaded module with the zero-terminated file name `name`; returns null when none is loaded.
        fn GetModuleHandleW(name: *const u16) -> *mut std::ffi::c_void;
        /// Write the path of `module` into `name`, at most `size` units; returns the units written, zero on failure.
        fn GetModuleFileNameW(module: *mut std::ffi::c_void, name: *mut u16, size: u32) -> u32;
    }

    let wide: Vec<u16> = name.encode_wide().chain([0]).collect();
    // SAFETY: the name is zero-terminated and outlives the call, which only looks it up.
    let module = unsafe { GetModuleHandleW(wide.as_ptr()) };
    if module.is_null() {
        return Err(IdentityError::Mismatch(format!(
            "this process has not loaded {}",
            name.display()
        )));
    }
    let mut path = vec![0_u16; MAX_NAME];
    let size = u32::try_from(path.len()).map_err(std::io::Error::other)?;
    // SAFETY: a module this program imports stays loaded, and the call writes at most `size` units.
    let written = unsafe { GetModuleFileNameW(module, path.as_mut_ptr(), size) };
    let written = usize::try_from(written).map_err(std::io::Error::other)?;
    if written == 0 || written >= path.len() {
        return Err(IdentityError::Mismatch(format!(
            "cannot name the loaded {}",
            name.display()
        )));
    }
    path.truncate(written);
    Ok(fs::canonicalize(PathBuf::from(std::ffi::OsString::from_wide(&path)))?)
}

/// Unsupported loader APIs are a refusal, never an unverified assumption about library identity.
#[cfg(not(any(unix, windows)))]
fn loaded_library() -> Result<PathBuf, IdentityError> {
    Err(IdentityError::Mismatch(
        "this platform's loaded-library identity API is not implemented".into(),
    ))
}

/// Verify build-time evidence against the runtime selected by the caller, before creating output files.
///
/// These values must be recorded in Oven's unit identity and supplied as declared compile-time environment;
/// an arbitrary ambient path or a matching version label alone cannot authorize the driver. Identity is content,
/// never location: any sysroot whose `rustc -vV` output and whose loaded `rustc_driver` library bytes equal the
/// build evidence is the same compiler wherever it is installed, so a toolchain built on one machine runs on another.
pub fn verify(sysroot: &Path) -> Result<DriverIdentity, IdentityError> {
    let _invocation =
        tracing::trace_span!(target: "incan::invocation", "incan_rustc_driver::verify_identity").entered();
    if std::env::var_os("RUSTC_BOOTSTRAP").is_some() {
        return Err(IdentityError::Bootstrap);
    }
    let built_compiler =
        option_env!("INCAN_DRIVER_RUSTC_IDENTITY").ok_or(IdentityError::Missing("INCAN_DRIVER_RUSTC_IDENTITY"))?;
    let built_library = option_env!("INCAN_DRIVER_LIBRARY").ok_or(IdentityError::Missing("INCAN_DRIVER_LIBRARY"))?;
    let built_digest =
        option_env!("INCAN_DRIVER_LIBRARY_DIGEST").ok_or(IdentityError::Missing("INCAN_DRIVER_LIBRARY_DIGEST"))?;
    let root = fs::canonicalize(sysroot)?;
    let proof = proof_path();
    let compiler_proof = proof.as_ref().map(|path| path.with_file_name("driver-compiler.proof"));
    let release = linked_release()?;
    if !records_release(built_compiler, release)
        || !library_proof::verify_compiler(&compiler_program(&root), built_compiler, compiler_proof.as_deref())?
    {
        return Err(IdentityError::Mismatch(format!(
            "rustc must match the complete build identity of the linked {release} compiler"
        )));
    }
    let library = fs::canonicalize(root.join(built_library))?;
    if !library.starts_with(&root) {
        return Err(IdentityError::Mismatch(
            "rustc_driver library escapes the selected sysroot".into(),
        ));
    }
    if loaded_library()? != library {
        return Err(IdentityError::Mismatch(
            "the process loaded a different rustc_driver shared library".into(),
        ));
    }
    if !library_proof::verify(&library, built_digest, proof.as_deref())? {
        return Err(IdentityError::Mismatch(
            "rustc_driver shared-library bytes differ from the build identity or its file state changed during verification"
                .into(),
        ));
    }
    let target = built_compiler
        .lines()
        .find_map(|line| line.strip_prefix("host: ").map(str::to_owned))
        .ok_or_else(|| IdentityError::Mismatch("pinned compiler identity has no host target".into()))?;
    Ok(DriverIdentity {
        sysroot: root,
        toolchain: built_compiler.to_owned(),
        target,
        _verified: (),
    })
}

/// The compiler program of a sysroot, by the file name it has on this host: opening it, unlike starting it, does not
/// add the `.exe` of a Windows program.
fn compiler_program(sysroot: &Path) -> PathBuf {
    sysroot
        .join("bin")
        .join(format!("rustc{}", std::env::consts::EXE_SUFFIX))
}

/// The release of the rustc whose crates this executable links. The shared Rust release pin selected that compiler when
/// the driver was built, so the driver needs no second copy of the pin.
fn linked_release() -> Result<&'static str, IdentityError> {
    rustc_interface::util::rustc_version_str()
        .and_then(|version| version.split_whitespace().next())
        .ok_or_else(|| IdentityError::Mismatch("the linked rustc reports no release".into()))
}

/// Whether the recorded `rustc -vV` evidence names exactly this release.
fn records_release(built_compiler: &str, release: &str) -> bool {
    built_compiler
        .lines()
        .any(|line| line.strip_prefix("release: ") == Some(release))
}

/// Use the compiler that actually loaded this test process to verify a native request.
#[cfg(test)]
pub(crate) fn verify_loaded_test_sysroot() -> Result<DriverIdentity, IdentityError> {
    verify(&loaded_test_sysroot()?)
}

/// The sysroot of the compiler that actually loaded this test process: the pinned one the test was built with, whatever
/// `rustc` the environment selects.
#[cfg(test)]
pub(crate) fn loaded_test_sysroot() -> Result<PathBuf, IdentityError> {
    let relative = option_env!("INCAN_DRIVER_LIBRARY").ok_or(IdentityError::Missing("INCAN_DRIVER_LIBRARY"))?;
    let library = loaded_library()?;
    library
        .ancestors()
        .nth(Path::new(relative).components().count())
        .map(Path::to_path_buf)
        .ok_or_else(|| IdentityError::Mismatch("test compiler library has no sysroot".into()))
}

/// Keep the optional proof beside the installed toolchain manifest, independent of ambient home overrides.
/// Uninstalled binaries retain full verification without persisting a proof in a build directory.
fn proof_path() -> Option<PathBuf> {
    let executable = std::env::current_exe().ok()?;
    let bin = executable.parent()?;
    let home = bin.parent()?;
    if bin.file_name()? != "bin" || !home.join("toolchain.json").is_file() {
        return None;
    }
    Some(home.join("driver-library.proof"))
}

#[cfg(test)]
mod tests {
    /// A loaded library is named by the file it was loaded from, and one that is not loaded is refused.
    #[cfg(windows)]
    #[test]
    fn a_loaded_module_is_named_by_its_file() -> Result<(), Box<dyn std::error::Error>> {
        let system = std::env::var_os("SystemRoot").ok_or("SystemRoot is not set")?;
        let expected = std::fs::canonicalize(std::path::Path::new(&system).join("System32").join("kernel32.dll"))?;
        assert_eq!(super::loaded_module("kernel32.dll".as_ref())?, expected);
        assert!(super::loaded_module("incan-not-loaded.dll".as_ref()).is_err());
        Ok(())
    }

    /// The sysroot this test runs from names a compiler program that is there to open.
    #[test]
    fn the_compiler_program_of_a_sysroot_can_be_opened() -> Result<(), Box<dyn std::error::Error>> {
        let sysroot = super::loaded_test_sysroot()?;
        assert!(
            std::fs::File::open(super::compiler_program(&sysroot))?
                .metadata()?
                .len()
                > 0
        );
        Ok(())
    }

    /// Build evidence that records any release other than the linked compiler's is refused.
    #[test]
    fn a_recorded_release_other_than_the_linked_compiler_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let linked = super::linked_release()?;
        let recorded = |release: &str| format!("rustc {release} (commit date)\nbinary: rustc\nrelease: {release}\n");
        assert!(super::records_release(&recorded(linked), linked));
        assert!(!super::records_release(&recorded(&format!("{linked}.1")), linked));
        assert!(!super::records_release(
            &format!("rustc {linked} (commit date)\n"),
            linked
        ));
        Ok(())
    }
}
