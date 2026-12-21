//! Emit the caller-location section as native data with an opaque assembly definition during LTO.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::fmt::Write as _;
use std::path::Path;
use std::ptr::NonNull;
use std::sync::LazyLock;

type Handle = *mut c_void;
type Dispose = unsafe extern "C" fn(Handle);

/// The pinned compiler already loads and initializes LLVM. Use its C entry points for the data-only object.
macro_rules! llvm_api {
    ($( $name:ident($($arg:ty),* $(,)?) -> $ret:ty ),+ $(,)?) => {
        #[allow(non_snake_case)]
        struct Api {
            $( $name: unsafe extern "C" fn($($arg),*) -> $ret, )+
        }
        impl Api {
            /// Resolve the selected compiler's functions once, with the C signatures pinned to that compiler.
            fn load() -> Result<Self, String> {
                Ok(Self {
                    $( $name: {
                        let name = CStr::from_bytes_with_nul(concat!(stringify!($name), "\0").as_bytes())
                            .map_err(|error| error.to_string())?;
                        // SAFETY: this name comes from the pinned LLVM C API. LLVM stays loaded for rustc's lifetime.
                        let address = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
                        if address.is_null() {
                            return Err(format!("the pinned rustc has no LLVM entry point {}", name.to_string_lossy()));
                        }
                        // SAFETY: the C calling convention and parameter types match this exact entry point.
                        unsafe { std::mem::transmute::<Handle, unsafe extern "C" fn($($arg),*) -> $ret>(address) }
                    }, )+
                })
            }
        }
    };
}

llvm_api! {
    LLVMGetTargetFromTriple(*const c_char, *mut Handle, *mut *mut c_char) -> c_int,
    LLVMCreateTargetMachine(Handle, *const c_char, *const c_char, *const c_char, c_int, c_int, c_int) -> Handle,
    LLVMContextCreate() -> Handle,
    LLVMModuleCreateWithNameInContext(*const c_char, Handle) -> Handle,
    LLVMSetTarget(Handle, *const c_char) -> (),
    LLVMSetDataLayout(Handle, *const c_char) -> (),
    LLVMSetModuleInlineAsm2(Handle, *const c_char, usize) -> (),
    LLVMWriteBitcodeToMemoryBuffer(Handle) -> Handle,
    LLVMGetBufferStart(Handle) -> *const u8,
    LLVMGetBufferSize(Handle) -> usize,
    LLVMTargetMachineEmitToMemoryBuffer(Handle, Handle, c_int, *mut *mut c_char, *mut Handle) -> c_int,
    LLVMDisposeMessage(*mut c_char) -> (),
    LLVMDisposeMemoryBuffer(Handle) -> (),
    LLVMDisposeModule(Handle) -> (),
    LLVMContextDispose(Handle) -> (),
    LLVMDisposeTargetMachine(Handle) -> (),
}

static LLVM: LazyLock<Result<Api, String>> = LazyLock::new(Api::load);
const OBJECT_FILE: c_int = 1;
const NO_OPTIMIZATION: c_int = 0;
const DEFAULT_RELOCATION: c_int = 0;
const DEFAULT_CODE_MODEL: c_int = 0;

/// Own one LLVM result until its matching disposal operation runs.
struct Owned {
    handle: NonNull<c_void>,
    dispose: Dispose,
}

impl Owned {
    /// Reject a missing LLVM result before passing it on to another C entry point.
    fn new(handle: Handle, dispose: Dispose, name: &str) -> Result<Self, String> {
        NonNull::new(handle)
            .map(|handle| Self { handle, dispose })
            .ok_or_else(|| format!("LLVM did not create the location {name}"))
    }

    /// Lend the live LLVM handle, which remains owned by this scope.
    fn get(&self) -> Handle {
        self.handle.as_ptr()
    }

    /// Lend a live memory buffer's bytes without copying them.
    fn bytes<'a>(&'a self, api: &Api) -> &'a [u8] {
        // SAFETY: callers hold an LLVM memory buffer owned here. LLVM keeps its bytes live until disposal.
        unsafe {
            std::slice::from_raw_parts(
                (api.LLVMGetBufferStart)(self.get()),
                (api.LLVMGetBufferSize)(self.get()),
            )
        }
    }
}

impl Drop for Owned {
    /// Dispose of a live LLVM handle with its owning allocation's release operation.
    fn drop(&mut self) {
        // SAFETY: this is the release function paired with the successful allocation in `new`.
        unsafe { (self.dispose)(self.get()) }
    }
}

/// Pass one compiler diagnostic through without keeping its C allocation alive.
fn failure(api: &Api, message: *mut c_char) -> String {
    if message.is_null() {
        return "LLVM refused the caller-location object".into();
    }
    // SAFETY: LLVM returns a NUL-terminated diagnostic owned by the caller when it reports failure.
    unsafe {
        let reason = CStr::from_ptr(message).to_string_lossy().into_owned();
        (api.LLVMDisposeMessage)(message);
        reason
    }
}

/// Keep the same assembly in a native object and in the bitcode Rustc may use in place of it during LTO.
pub(super) fn write(
    filename: &Path,
    triple: &str,
    layout: &str,
    bitcode_section: &str,
    mut assembly: String,
) -> Result<(), String> {
    let api = LLVM.as_ref().map_err(Clone::clone)?;
    let triple = CString::new(triple).map_err(|error| error.to_string())?;
    let layout = CString::new(layout).map_err(|error| error.to_string())?;
    let mut target = std::ptr::null_mut();
    let mut message = std::ptr::null_mut();
    // SAFETY: the selected rustc backend initialized its LLVM targets before code generation. Strings and out pointers
    // remain live for each call and every LLVM allocation is paired with its own destructor.
    unsafe {
        if (api.LLVMGetTargetFromTriple)(triple.as_ptr(), &mut target, &mut message) != 0 {
            return Err(failure(api, message));
        }
        let machine = Owned::new(
            (api.LLVMCreateTargetMachine)(
                target,
                triple.as_ptr(),
                c"generic".as_ptr(),
                c"".as_ptr(),
                NO_OPTIMIZATION,
                DEFAULT_RELOCATION,
                DEFAULT_CODE_MODEL,
            ),
            api.LLVMDisposeTargetMachine,
            "target machine",
        )?;
        let context = Owned::new((api.LLVMContextCreate)(), api.LLVMContextDispose, "context")?;
        let module = Owned::new(
            (api.LLVMModuleCreateWithNameInContext)(c"incan_caller_locations".as_ptr(), context.get()),
            api.LLVMDisposeModule,
            "module",
        )?;
        (api.LLVMSetTarget)(module.get(), triple.as_ptr());
        (api.LLVMSetDataLayout)(module.get(), layout.as_ptr());
        (api.LLVMSetModuleInlineAsm2)(module.get(), assembly.as_ptr().cast(), assembly.len());
        let bitcode = Owned::new(
            (api.LLVMWriteBitcodeToMemoryBuffer)(module.get()),
            api.LLVMDisposeMemoryBuffer,
            "bitcode",
        )?;
        assembly.push_str(bitcode_section);
        append_bytes(&mut assembly, bitcode.bytes(api)).map_err(|error| error.to_string())?;
        drop(bitcode);
        (api.LLVMSetModuleInlineAsm2)(module.get(), assembly.as_ptr().cast(), assembly.len());
        let mut object = std::ptr::null_mut();
        message = std::ptr::null_mut();
        let status = (api.LLVMTargetMachineEmitToMemoryBuffer)(
            machine.get(),
            module.get(),
            OBJECT_FILE,
            &mut message,
            &mut object,
        );
        if status != 0 {
            return Err(failure(api, message));
        }
        let object = Owned::new(object, api.LLVMDisposeMemoryBuffer, "object")?;
        std::fs::write(filename, object.bytes(api)).map_err(|error| format!("{}: {error}", filename.display()))
    }
}

/// Quote arbitrary source and bitcode bytes as data, independent of assembler string escaping.
pub(super) fn append_bytes(output: &mut String, bytes: &[u8]) -> std::fmt::Result {
    for group in bytes.chunks(32) {
        output.push_str(".byte ");
        let mut values = group.iter();
        if let Some(first) = values.next() {
            write!(output, "{first}")?;
        }
        for byte in values {
            write!(output, ",{byte}")?;
        }
        output.push('\n');
    }
    Ok(())
}
