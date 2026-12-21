//! Read the platform loader's address adjustment for the main executable.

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
