//! Compiler-owned Rust function signature rules.

use super::{RustFunctionSig, RustParam};

/// One parameter in a registry-backed Rust free-function signature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RustFunctionParamRule {
    pub name: Option<&'static str>,
    pub type_display: &'static str,
}

/// Complete callable contract for one registry-backed Rust free-function surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RustFunctionSignatureRule {
    pub path: &'static str,
    pub params: &'static [RustFunctionParamRule],
    pub return_type: &'static str,
    pub is_async: bool,
    pub is_unsafe: bool,
}

/// Public entry point used as the executable identity of the compiler-owned panic-hook bridge.
pub const RUST_PANIC_HOOK_CALL_PATH: &str = "std::panic::set_hook";

/// Return the executable bridge path for the exact standard Rust definition.
///
/// The inspector knows the Rust callable ABI. It cannot describe Incan's runtime trampoline for the hook's closure,
/// so the checked callee selects the bridge using the defining crate and declaration path.
#[must_use]
pub fn rust_function_bridge_path(library: &str, definition_path: &str) -> Option<&'static str> {
    (library == "std" && definition_path == "std::panicking::set_hook").then_some(RUST_PANIC_HOOK_CALL_PATH)
}

/// Authoritative signatures for the compiler-owned string helpers. Their source-facing owned result is fixed by the
/// runtime ABI even when an older inspector does not distinguish it from a borrowed string projection.
pub const COMPILER_OWNED_FUNCTION_SIGNATURE_RULES: &[RustFunctionSignatureRule] = &[
    RustFunctionSignatureRule {
        path: "incan_std_primitives::strings::str_slice_byte_range",
        params: &[
            RustFunctionParamRule {
                name: Some("s"),
                type_display: "&str",
            },
            RustFunctionParamRule {
                name: Some("start"),
                type_display: "i64",
            },
            RustFunctionParamRule {
                name: Some("end"),
                type_display: "i64",
            },
        ],
        return_type: "String",
        is_async: false,
        is_unsafe: false,
    },
    RustFunctionSignatureRule {
        path: "incan_std_primitives::strings::str_slice_from_byte_offset",
        params: &[
            RustFunctionParamRule {
                name: Some("s"),
                type_display: "&str",
            },
            RustFunctionParamRule {
                name: Some("start"),
                type_display: "i64",
            },
        ],
        return_type: "String",
        is_async: false,
        is_unsafe: false,
    },
];

/// Return the authoritative callable contract for a compiler-owned Rust runtime helper.
///
/// The input is the defining path from the selected compiler runtime declaration. Ordinary Rust dependencies use
/// their inspected signatures.
#[must_use]
pub fn compiler_owned_function_signature(rust_path: &str) -> Option<RustFunctionSig> {
    let rule = COMPILER_OWNED_FUNCTION_SIGNATURE_RULES
        .iter()
        .find(|rule| rule.path == rust_path)?;
    Some(function_signature_from_rule(rule))
}

/// Materialize a portable callable signature from one registry rule.
pub(super) fn function_signature_from_rule(rule: &RustFunctionSignatureRule) -> RustFunctionSig {
    RustFunctionSig {
        receiver_contract: None,
        bounds: Vec::new(),
        type_params: Vec::new(),
        params: rule
            .params
            .iter()
            .map(|param| RustParam {
                name: param.name.map(str::to_string),
                type_display: param.type_display.to_string(),
            })
            .collect(),
        return_type: rule.return_type.to_string(),
        is_async: rule.is_async,
        is_unsafe: rule.is_unsafe,
    }
}
