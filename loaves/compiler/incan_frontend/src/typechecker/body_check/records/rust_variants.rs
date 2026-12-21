//! Rust enum variants a body names. A variant has no declaration in the checked sources: its key names the Rust enum
//! and the variant, and both are read again from the enum's current metadata.

use super::{CanonicalSymbolId, RustCheckedEnum, SemanticSourceTargetKind, StableDeclarationId, TypeChecker};
use incan_lang::interop::RustItemKind;
use incan_semantics_core::SymbolOrigin;
use incan_semantics_core::body_ir::native_enum_variant;

/// The record key of a Rust enum variant, or `None` for any other declaration.
pub(super) fn key(variant: &CanonicalSymbolId) -> Option<String> {
    (variant.kind == SemanticSourceTargetKind::Variant && matches!(variant.origin, SymbolOrigin::RustCrate(_)))
        .then(|| StableDeclarationId::from_canonical(variant, None, None))
        .flatten()
        .map(|stable| stable.render_compact())
}

/// The variant a key names, while its enum still declares it.
pub(super) fn bound(checker: &TypeChecker, key: &str) -> Option<CanonicalSymbolId> {
    let (path, name) = key.strip_prefix("member/variant:rust::")?.rsplit_once("::")?;
    let metadata = checker.rust_item_metadata_for_complete_type(path)?;
    let RustItemKind::Type(info) = &metadata.kind else {
        return None;
    };
    info.variants.iter().find(|variant| variant.name == name)?;
    native_enum_variant(path, name).map(|(identity, _)| identity)
}

/// The storage layout checking retains for the enum of a named variant, with the enum's path.
pub(super) fn layout(checker: &TypeChecker, variant: &CanonicalSymbolId) -> Option<(String, RustCheckedEnum)> {
    let SymbolOrigin::RustCrate(path) = &variant.origin else {
        return None;
    };
    if variant.kind != SemanticSourceTargetKind::Variant {
        return None;
    }
    let path = path.join("::");
    let metadata = checker.rust_item_metadata_for_complete_type(&path)?;
    let RustItemKind::Type(info) = &metadata.kind else {
        return None;
    };
    let layout = checker.checked_rust_enum_layout(&path, info)?;
    Some((path, layout))
}
