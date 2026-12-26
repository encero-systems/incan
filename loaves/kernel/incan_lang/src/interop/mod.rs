//! Rust interop vocabulary shared across compiler stages (RFC 005 / RFC 041).
//!
//! The compiler reads Rust facts from rustc's crate metadata (`incan-rustc-driver`); this module holds only portable
//! data shapes; the compiler frontend owns the ABI cache they are stored in (`incan_frontend::rust_abi_cache`).

pub mod capabilities;
pub mod coercions;
pub mod metadata;

pub use capabilities::{
    CAPABILITY_TRAIT_BOUNDS, CAPABILITY_TRAIT_MODULE, RUST_CALLABLE_CAPABILITY_BOUNDS, RUST_CAPABILITY_BOUNDS,
    RUST_FUTURE_CAPABILITY_BOUNDS, capability_trait_module, is_rust_callable_capability_bound,
    is_rust_capability_bound, is_rust_future_capability_bound, rust_auto_trait, rust_callable_trait,
};
pub use coercions::{CoercionPolicy, admitted_builtin_coercion};
pub use metadata::{
    COMPILER_OWNED_FUNCTION_SIGNATURE_RULES, RUST_NEVER_TYPE_DISPLAY, RustAssociatedTypeBinding,
    RustAssociatedTypeRequirement, RustAutoTraitImpl, RustCollectionFamily, RustExpandedDeriveTrait, RustFieldInfo,
    RustFunctionParamRule, RustFunctionSig, RustFunctionSignatureRule, RustImplPredicateEvidence, RustImplTemplate,
    RustImplementedTrait, RustItemKind, RustItemMetadata, RustMacroForm, RustMacroInfo, RustMethodSig, RustModuleChild,
    RustModuleChildKind, RustModuleInfo, RustMutableReferenceCandidate, RustMutableReferenceTypeParam, RustParam,
    RustPayloadCarrier, RustReceiverContract, RustThreadSafety, RustTraitAssoc, RustTraitBound, RustTraitInfo,
    RustTypeInfo, RustTypeMetadataCompleteness, RustTypeShape, RustTypeShapePathFallback, RustVariantInfo,
    RustVisibility, TEXT_VIEW_REFERENTS, ancestral_rust_display, ancestral_rust_path,
    compiler_owned_function_signature, is_box_carrier_path, parse_rust_type_shape_text, render_rust_type_shape,
    render_rust_type_shape_path, rust_display_is_callable_bound, rust_display_is_owned_string,
    rust_display_is_text_view_referent, rust_source_borrowed_type_param_bound_display,
    rust_source_callable_bound_for_type_param, rust_source_type_param_has_as_fd_bound, rust_thread_safety_key,
    split_top_level_rust_args, strip_rust_borrow_lifetimes,
};
