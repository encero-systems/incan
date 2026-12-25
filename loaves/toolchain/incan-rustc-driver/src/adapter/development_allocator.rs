//! Retain the checked Rust global allocator when shared development libraries allocate through it.

use rustc_ast::expand::allocator::{ALLOCATOR_METHODS, AllocatorKind, global_fn_name};
use rustc_codegen_ssa::NativeLib;
use rustc_hir::attrs::NativeLibKind;
use rustc_middle::ty::TyCtxt;
use rustc_span::Symbol;
use rustc_symbol_mangling::mangle_internal_symbol;

/// Use rustc's checked crate-closure selection and pinned symbol mangling. A default allocator leaves the link
/// arguments untouched. Darwin's undefined roots retain the four definitions in the executable's exports, which
/// the bundled dylib resolves. Linux additionally names the exports that ELF relocations must be able to resolve.
/// Windows executables load no shared carriers (`development_link::shares_carriers`), so they need none.
pub(super) fn link_arguments(tcx: TyCtxt<'_>) -> Vec<NativeLib> {
    let darwin = tcx.sess.target.is_like_darwin;
    if (!darwin && tcx.sess.target.os.desc_symbol().as_str() != "linux")
        || tcx.allocator_kind(()) != Some(AllocatorKind::Global)
    {
        return Vec::new();
    }

    let mut arguments = Vec::new();
    for method in ALLOCATOR_METHODS {
        let name = mangle_internal_symbol(tcx, &global_fn_name(method.name));
        if darwin {
            arguments.push(link_arg("-u"));
            arguments.push(link_arg(&format!("_{name}")));
        } else {
            arguments.push(link_arg(&format!("--undefined={name}")));
            arguments.push(link_arg(&format!("--export-dynamic-symbol={name}")));
        }
    }
    arguments
}

/// Hand a platform linker argument to rustc's normal native-library forwarding, including its C-driver escaping.
fn link_arg(argument: &str) -> NativeLib {
    NativeLib {
        kind: NativeLibKind::LinkArg,
        name: Symbol::intern(argument),
        filename: None,
        cfg: None,
        verbatim: false,
        dll_imports: Vec::new(),
    }
}
