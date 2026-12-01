//! Whether an extracted Rust signature takes an implicit receiver, the one rule the checker and the editor share.

use incan_lang::interop::{RustFunctionSig, RustParam};

/// Whether a Rust signature parameter is the implicit receiver (`self`, `&self`, `&mut self`).
pub fn is_receiver(param: &RustParam) -> bool {
    if param.name.as_deref() == Some("self") {
        return true;
    }
    let normalized = param.type_display.replace(' ', "");
    matches!(
        normalized.as_str(),
        "self" | "&self" | "&mutself" | "Self" | "&Self" | "&mutSelf"
    )
}

/// Whether a Rust function signature starts with an implicit receiver parameter.
pub fn has_receiver(signature: &RustFunctionSig) -> bool {
    signature.params.first().is_some_and(is_receiver)
}
