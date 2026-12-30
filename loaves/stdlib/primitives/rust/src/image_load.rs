//! Read where the platform loader placed the main executable.

/// Read the slide of the main executable even when the caller belongs to a shared library.
#[cfg(all(target_os = "macos", target_pointer_width = "64"))]
pub fn main_executable_slide() -> isize {
    unsafe extern "C" {
        /// Read the virtual memory slide dyld applied to the selected loaded image.
        fn _dyld_get_image_vmaddr_slide(index: u32) -> isize;
    }
    // SAFETY: dyld lists the main executable at image zero throughout the lifetime of the process.
    unsafe { _dyld_get_image_vmaddr_slide(0) }
}

/// The main executable's 64-bit Mach-O header followed by its load commands, as the kernel mapped them at exec;
/// `None` when image zero is not a 64-bit little-endian Mach-O image.
#[cfg(all(target_os = "macos", target_pointer_width = "64"))]
pub fn main_executable_load_commands() -> Option<&'static [u8]> {
    // SAFETY: libdyld declares `_dyld_get_image_header` as taking a `uint32_t` and returning a
    // `const struct mach_header *`, which this signature matches.
    unsafe extern "C" {
        /// Read the address of the selected loaded image's Mach-O header.
        fn _dyld_get_image_header(index: u32) -> *const u8;
    }
    // SAFETY: dyld lists the main executable at image zero throughout the lifetime of the process.
    let header = unsafe { _dyld_get_image_header(0) };
    if header.is_null() {
        return None;
    }
    // SAFETY: the kernel maps the main executable's segments at exec, the first one beginning with its 64-bit Mach-O
    // header, and they stay mapped for the life of the process; dyld only reports where.
    let fixed = unsafe { std::slice::from_raw_parts(header, MACH_HEADER_BYTES) };
    if macho_u32(fixed, 0)? != MH_MAGIC_64 {
        return None;
    }
    let commands = usize::try_from(macho_u32(fixed, 20)?).ok()?;
    // SAFETY: this relies on the loader's check at exec, which refuses an image whose `sizeofcmds` load commands do
    // not lie, after the header, inside its mapped first segment.
    Some(unsafe { std::slice::from_raw_parts(header, MACH_HEADER_BYTES.checked_add(commands)?) })
}

/// The whole mapped extent of one `LC_SEGMENT_64` command of the main executable, `vmsize` bytes from its slid address.
/// The caller finds the command in [`main_executable_load_commands`] and hands it back. `None` when `command` is not
/// one of those load commands, is not a 64-bit segment command, or its extent is empty or would wrap.
#[cfg(all(target_os = "macos", target_pointer_width = "64"))]
pub fn main_executable_mapped_segment(command: &[u8]) -> Option<&'static [u8]> {
    const LC_SEGMENT_64: u32 = 0x19;
    let image = main_executable_load_commands()?;
    let start = image.as_ptr().addr().checked_add(MACH_HEADER_BYTES)?;
    let end = image.as_ptr().addr().checked_add(image.len())?;
    let at = command.as_ptr().addr();
    if at < start || at.checked_add(command.len())? > end {
        return None;
    }
    if macho_u32(command, 0)? != LC_SEGMENT_64 || command.len() < 72 {
        return None;
    }
    let address = usize::try_from(macho_u64(command, 24)?).ok()?;
    let mapped = usize::try_from(macho_u64(command, 32)?).ok()?;
    let base = address.checked_add_signed(main_executable_slide())?;
    if base == 0 || mapped == 0 {
        return None;
    }
    base.checked_add(mapped)?;
    // SAFETY: `command` is one of the main executable's own load commands. The kernel maps each of its segments at exec
    // at its slid address with its whole `vmsize` (zero-filled past its file size) for the life of the process, and
    // the slice covers exactly that extent.
    Some(unsafe { std::slice::from_raw_parts(base as *const u8, mapped) })
}

#[cfg(all(target_os = "macos", target_pointer_width = "64"))]
const MH_MAGIC_64: u32 = 0xfeed_facf;
#[cfg(all(target_os = "macos", target_pointer_width = "64"))]
const MACH_HEADER_BYTES: usize = 32;

/// Read one exact little-endian 32-bit field from bounded Mach-O bytes.
#[cfg(all(target_os = "macos", target_pointer_width = "64"))]
fn macho_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..offset.checked_add(4)?)?.try_into().ok()?,
    ))
}

/// Read one exact little-endian 64-bit field from bounded Mach-O bytes.
#[cfg(all(target_os = "macos", target_pointer_width = "64"))]
fn macho_u64(bytes: &[u8], offset: usize) -> Option<u64> {
    Some(u64::from_le_bytes(
        bytes.get(offset..offset.checked_add(8)?)?.try_into().ok()?,
    ))
}

/// Read the load bias recorded by the ELF loader for the main executable.
#[cfg(all(target_os = "linux", target_pointer_width = "64", target_endian = "little"))]
pub fn main_executable_load_bias() -> Option<usize> {
    use std::ffi::{c_int, c_void};

    unsafe extern "C" {
        /// Visit the loaded ELF images in the order reported by the runtime linker.
        fn dl_iterate_phdr(
            callback: unsafe extern "C" fn(*const usize, usize, *mut c_void) -> c_int,
            data: *mut c_void,
        ) -> c_int;
    }

    /// Copy the main image's load bias from the first complete loader record and stop iteration.
    unsafe extern "C" fn first(info: *const usize, size: usize, data: *mut c_void) -> c_int {
        if info.is_null() || size < std::mem::size_of::<usize>() {
            return -1;
        }
        // SAFETY: the loader reported the size of its structure and its first field is `dlpi_addr`.
        // The caller supplies the aligned, writable address of `bias` for the duration of this call.
        unsafe { data.cast::<usize>().write(info.read()) };
        1
    }

    let mut bias = 0_usize;
    // SAFETY: the callback borrows `bias` for this call and stops after the executable's first entry.
    let result = unsafe { dl_iterate_phdr(first, (&raw mut bias).cast()) };
    (result == 1).then_some(bias)
}

/// The address where Windows mapped the main executable, also when the caller is in a DLL. A section of the running
/// program starts at this address plus the section's own relative address from its header. The slide from the address
/// the linker chose is not needed for that, and cannot be read here: the loader writes the actual address into the
/// mapped header. `None` only when Windows reports no main module.
#[cfg(all(windows, target_pointer_width = "64"))]
pub fn main_executable_base() -> Option<usize> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        /// Read the base address of a loaded module; a null name selects the program's executable.
        fn GetModuleHandleW(name: *const u16) -> *const u8;
    }
    // SAFETY: a null name is the documented request for the program's own executable, which is never unloaded.
    let base = unsafe { GetModuleHandleW(std::ptr::null()) }.addr();
    (base != 0).then_some(base)
}

/// The main executable's mapped headers: the DOS and PE headers and the section table. `None` when the image does not
/// start with a 64-bit PE header.
#[cfg(all(windows, target_pointer_width = "64"))]
pub fn main_executable_headers() -> Option<&'static [u8]> {
    /// The DOS header, whose last field gives the offset of the PE header.
    const DOS_HEADER_BYTES: usize = 64;
    /// The PE signature, the file header and the optional header up to and including `SizeOfHeaders`.
    const PE_HEADER_BYTES: usize = 24 + 64;
    /// The smallest page, all of which is mapped at the image's start.
    const PAGE_BYTES: usize = 4096;
    let base = main_executable_base()? as *const u8;
    // SAFETY: Windows maps the headers of the main executable at its base for the life of the process, one page at
    // least.
    let page = unsafe { std::slice::from_raw_parts(base, PAGE_BYTES) };
    let field = |offset: usize| {
        Some(u32::from_le_bytes(
            page.get(offset..offset.checked_add(4)?)?.try_into().ok()?,
        ))
    };
    if page.get(..2)? != b"MZ" {
        return None;
    }
    let start = usize::try_from(field(DOS_HEADER_BYTES - 4)?).ok()?;
    let header = page.get(start..start.checked_add(PE_HEADER_BYTES)?)?;
    if header.get(..4)? != b"PE\0\0" || header.get(24..26)? != [0x0b, 0x02] {
        return None;
    }
    let size = usize::try_from(field(start + 24 + 60)?).ok()?;
    // SAFETY: the loader accepted this image, so its `SizeOfHeaders` bytes are mapped at the base for the life of the
    // process.
    Some(unsafe { std::slice::from_raw_parts(base, size) })
}

/// The current path of the running program's file. Windows lets a running program be renamed or moved, and
/// `std::env::current_exe` keeps the path it started from, where another program may be by now; this asks for the name
/// the file has at the call.
#[cfg(windows)]
pub fn main_executable_path() -> std::io::Result<std::path::PathBuf> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStringExt;

    /// The most UTF-16 units a Windows path takes.
    const PATH_UNITS: u32 = 32_768;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        /// The handle by which a process names itself; it needs no closing.
        fn GetCurrentProcess() -> *mut c_void;
        /// Write the path of a process's program and replace `size` by its length without the ending zero.
        fn QueryFullProcessImageNameW(process: *mut c_void, flags: u32, name: *mut u16, size: *mut u32) -> i32;
    }
    let mut size = PATH_UNITS;
    let mut name = vec![0_u16; PATH_UNITS as usize];
    // SAFETY: the buffer is writable for `size` units, and the call writes no more than that.
    if unsafe { QueryFullProcessImageNameW(GetCurrentProcess(), 0, name.as_mut_ptr(), &raw mut size) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    name.truncate(size as usize);
    Ok(std::ffi::OsString::from_wide(&name).into())
}

#[cfg(all(test, windows, target_pointer_width = "64"))]
mod tests {
    use super::{main_executable_base, main_executable_headers, main_executable_path};

    /// Names the file a copy of this test program moves itself to.
    const MOVE_TO: &str = "INCAN_IMAGE_LOAD_TEST_MOVE_TO";

    /// A running program that is moved, with another file put in its old place, still finds its own file. The test
    /// starts a copy of its own program, which moves itself.
    #[test]
    fn a_moved_program_finds_its_own_file() -> Result<(), Box<dyn std::error::Error>> {
        let started = std::env::current_exe()?;
        if let Some(target) = std::env::var_os(MOVE_TO) {
            assert_eq!(main_executable_path()?.canonicalize()?, started.canonicalize()?);
            std::fs::rename(&started, &target)?;
            std::fs::write(&started, b"another program")?;
            assert_eq!(
                main_executable_path()?.canonicalize()?,
                std::path::Path::new(&target).canonicalize()?
            );
            return Ok(());
        }
        let directory = incan_stdlib_tempfile::tempdir()?;
        let copy = directory.path().join("moving_program.exe");
        std::fs::copy(&started, &copy)?;
        let moved = directory.path().join("moved_program.exe");
        let output = std::process::Command::new(&copy)
            .args(["--exact", "image_load::tests::a_moved_program_finds_its_own_file"])
            .env(MOVE_TO, &moved)
            .output()?;
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
        assert!(moved.is_file(), "the copy did not run this test");
        assert_eq!(std::fs::read(&copy)?, b"another program");
        Ok(())
    }

    /// The section named `.text` in the mapped headers holds the address of a function of this program.
    #[test]
    fn a_section_starts_at_the_base_plus_its_relative_address() -> Result<(), &'static str> {
        let base = main_executable_base().ok_or("no base")?;
        let headers = main_executable_headers().ok_or("no headers")?;
        let name = headers
            .windows(8)
            .position(|name| name == b".text\0\0\0")
            .ok_or("no .text section")?;
        let field = |at: usize| {
            let bytes = headers
                .get(name + at..name + at + 4)
                .and_then(|bytes| bytes.try_into().ok());
            bytes.map(u32::from_le_bytes).ok_or("short section header")
        };
        let size = usize::try_from(field(8)?).map_err(|_| "size")?;
        let start = base + usize::try_from(field(12)?).map_err(|_| "address")?;
        let function = main_executable_base as fn() -> Option<usize> as usize;
        assert!((start..start + size).contains(&function));
        Ok(())
    }

    /// The headers end where the header says, and the program's file, asked for by its name now, is this test.
    #[test]
    fn the_running_program_names_its_file_and_headers() -> Result<(), Box<dyn std::error::Error>> {
        let headers = super::main_executable_headers().ok_or("no headers")?;
        assert!(
            headers.starts_with(b"MZ") && headers.len() >= 512,
            "{} bytes",
            headers.len()
        );
        assert_eq!(Some(headers.as_ptr().addr()), super::main_executable_base());
        let file = std::fs::read(super::main_executable_path()?)?;
        // The loader writes the real address into the mapped header; the DOS header stays as it is on disk.
        assert_eq!(headers[..64], file[..64]);
        assert_eq!(
            super::main_executable_path()?.canonicalize()?,
            std::env::current_exe()?.canonicalize()?
        );
        Ok(())
    }
}
