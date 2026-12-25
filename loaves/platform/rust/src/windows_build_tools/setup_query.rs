//! What Windows itself answers about installed build tools: the registry, and the query interface of the Visual Studio
//! installer. Both only read, and neither needs more rights than any program has.

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;

use super::Instance;

/// `HKEY_LOCAL_MACHINE`.
const LOCAL_MACHINE: isize = 0x8000_0002_u32.cast_signed() as isize;
/// `RRF_RT_REG_SZ`, only text, and `RRF_SUBKEY_WOW6432KEY`, the 32-bit view, where the installers write.
const TEXT_IN_32_BIT_VIEW: u32 = 0x2 | 0x0002_0000;
/// `COINIT_MULTITHREADED`.
const MULTITHREADED: u32 = 0;
/// `CLSCTX_ALL`.
const ANY_SERVER: u32 = 0x17;

/// A `GUID`.
#[repr(C)]
struct Guid(u32, u16, u16, [u8; 8]);

/// `CLSID_SetupConfiguration`.
const SETUP_CONFIGURATION: Guid = Guid(
    0x177f_0c4a,
    0x1cd3,
    0x4de7,
    [0xa3, 0x2c, 0x71, 0xdb, 0xbb, 0x9f, 0xa3, 0x6d],
);
/// The interface `ISetupConfiguration2`.
const SETUP_CONFIGURATION_2: Guid = Guid(
    0x26aa_b78c,
    0x4a60,
    0x49d6,
    [0xaf, 0x3b, 0x3c, 0x35, 0xbc, 0x93, 0x36, 0x5d],
);

#[link(name = "advapi32")]
unsafe extern "system" {
    /// Read one value from the registry, here where a Windows SDK is installed.
    fn RegGetValueW(
        key: isize,
        path: *const u16,
        name: *const u16,
        flags: u32,
        kind: *mut u32,
        data: *mut c_void,
        size: *mut u32,
    ) -> i32;
}

#[link(name = "ole32", kind = "raw-dylib")]
unsafe extern "system" {
    /// Start this thread's use of COM, to ask the Visual Studio setup for its installed instances.
    fn CoInitializeEx(reserved: *const c_void, model: u32) -> i32;
    /// End this thread's use of COM.
    fn CoUninitialize();
    /// Create the Visual Studio setup's configuration object.
    fn CoCreateInstance(
        class: *const Guid,
        outer: *mut c_void,
        context: u32,
        interface: *const Guid,
        object: *mut *mut Object,
    ) -> i32;
}

#[link(name = "oleaut32", kind = "raw-dylib")]
unsafe extern "system" {
    /// Free a text that a setup object returned.
    fn SysFreeString(text: *mut u16);
    /// Read the length of a text that a setup object returned.
    fn SysStringLen(text: *mut u16) -> u32;
}

/// `IUnknown::Release`, the third function of every object.
const RELEASE: usize = 2;
/// `ISetupConfiguration2::EnumAllInstances`, after three functions of `ISetupConfiguration`.
const ENUMERATE_ALL: usize = 6;
/// `IEnumSetupInstances::Next`.
const NEXT: usize = 3;
/// `ISetupInstance::GetInstallationPath`.
const INSTALLATION_PATH: usize = 6;
/// `ISetupInstance::GetInstallationVersion`.
const INSTALLATION_VERSION: usize = 7;

/// An object of the component model starts with the address of its table of functions.
#[repr(C)]
struct Object {
    functions: *const *const c_void,
}

/// One reference to an object, released when dropped.
struct Held(*mut Object);

impl Held {
    /// The address of the object's function at `index`.
    ///
    /// # Safety
    ///
    /// The object's interface must have a function at `index`.
    unsafe fn function(&self, index: usize) -> *const c_void {
        // SAFETY: the object is alive while this reference is held, and the caller vouches for the index.
        unsafe { *(*self.0).functions.add(index) }
    }

    /// A text that the function at `index` returns.
    ///
    /// # Safety
    ///
    /// The function must take one output, a `BSTR`.
    unsafe fn text(&self, index: usize) -> Option<String> {
        let mut text = std::ptr::null_mut();
        // SAFETY: the caller vouches for the function's form, and the output is one writable pointer.
        let status = unsafe {
            let read: unsafe extern "system" fn(*mut Object, *mut *mut u16) -> i32 =
                std::mem::transmute(self.function(index));
            read(self.0, &raw mut text)
        };
        if status < 0 || text.is_null() {
            return None;
        }
        // SAFETY: the call returned a text of the stated length that this caller frees once, after the copy.
        unsafe {
            let units = std::slice::from_raw_parts(text, SysStringLen(text) as usize);
            let copy = String::from_utf16(units).ok();
            SysFreeString(text);
            copy
        }
    }
}

impl Drop for Held {
    /// Give the reference back.
    fn drop(&mut self) {
        // SAFETY: every object has this function, and the reference is given back once.
        unsafe {
            let release: unsafe extern "system" fn(*mut Object) -> u32 = std::mem::transmute(self.function(RELEASE));
            release(self.0);
        }
    }
}

/// Every Visual Studio the installer knows, or `None` where its query interface is not installed.
///
/// The component model is set up per thread, so the query runs on one of its own and leaves the caller's as it was.
pub(super) fn instances() -> Option<Vec<Instance>> {
    std::thread::spawn(|| {
        // SAFETY: the reserved argument must be null.
        if unsafe { CoInitializeEx(std::ptr::null(), MULTITHREADED) } < 0 {
            return None;
        }
        let found = query();
        // SAFETY: this undoes the call above on the same thread, after `query` released every object.
        unsafe { CoUninitialize() };
        found
    })
    .join()
    .ok()?
}

/// Ask the installer's query interface on a thread that is set up for it.
fn query() -> Option<Vec<Instance>> {
    let mut object = std::ptr::null_mut();
    // SAFETY: both identifiers live for the call, and the output is one writable pointer.
    let status = unsafe {
        CoCreateInstance(
            &SETUP_CONFIGURATION,
            std::ptr::null_mut(),
            ANY_SERVER,
            &SETUP_CONFIGURATION_2,
            &raw mut object,
        )
    };
    if status < 0 || object.is_null() {
        return None;
    }
    let configuration = Held(object);
    let mut list = std::ptr::null_mut();
    // SAFETY: the object has this function, which takes one output.
    let status = unsafe {
        let enumerate: unsafe extern "system" fn(*mut Object, *mut *mut Object) -> i32 =
            std::mem::transmute(configuration.function(ENUMERATE_ALL));
        enumerate(configuration.0, &raw mut list)
    };
    if status < 0 || list.is_null() {
        return None;
    }
    let list = Held(list);
    let mut found = Vec::new();
    loop {
        let mut instance = std::ptr::null_mut();
        // SAFETY: the list has this function; it writes at most the one object asked for, and the count is optional.
        let status = unsafe {
            let next: unsafe extern "system" fn(*mut Object, u32, *mut *mut Object, *mut u32) -> i32 =
                std::mem::transmute(list.function(NEXT));
            next(list.0, 1, &raw mut instance, std::ptr::null_mut())
        };
        // The end of the list is a success that returns nothing.
        if status != 0 || instance.is_null() {
            return Some(found);
        }
        let instance = Held(instance);
        // SAFETY: an instance has both functions, and each returns one text.
        let (version, folder) = unsafe { (instance.text(INSTALLATION_VERSION), instance.text(INSTALLATION_PATH)) };
        if let (Some(version), Some(folder)) = (version, folder) {
            found.push(Instance {
                version,
                folder: folder.into(),
            });
        }
    }
}

/// A folder that the registry names for the whole computer, or `None` when it names none.
pub(super) fn registry_folder(path: &str, name: &str) -> Option<PathBuf> {
    let wide = |text: &str| std::ffi::OsStr::new(text).encode_wide().chain([0]).collect::<Vec<_>>();
    let (path, name) = (wide(path), wide(name));
    let mut text = vec![0_u16; 32_768];
    let mut size = u32::try_from(text.len() * 2).ok()?;
    // SAFETY: both names are zero-ended and live for the call, which writes at most `size` bytes to `text`.
    let code = unsafe {
        RegGetValueW(
            LOCAL_MACHINE,
            path.as_ptr(),
            name.as_ptr(),
            TEXT_IN_32_BIT_VIEW,
            std::ptr::null_mut(),
            text.as_mut_ptr().cast(),
            &raw mut size,
        )
    };
    if code != 0 {
        return None;
    }
    let end = text.iter().position(|unit| *unit == 0)?;
    String::from_utf16(&text[..end]).ok().map(PathBuf::from)
}
