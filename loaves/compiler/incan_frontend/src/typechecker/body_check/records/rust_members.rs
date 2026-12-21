//! Rust enum variants and fields a body names. Neither has a declaration in the checked sources: its key names the
//! Rust type and the member, and both are read again from the type's current metadata.

use super::{CanonicalSymbolId, RustCheckedEnum, SemanticSourceTargetKind, StableDeclarationId, TypeChecker};
use incan_lang::interop::RustItemKind;
use incan_semantics_core::SymbolOrigin;
use incan_semantics_core::body_ir::{native_enum_variant, rust_item_identity};

/// The record key of a Rust enum variant, or `None` for any other declaration.
pub(super) fn variant_key(variant: &CanonicalSymbolId) -> Option<String> {
    (variant.kind == SemanticSourceTargetKind::Variant && matches!(variant.origin, SymbolOrigin::RustCrate(_)))
        .then(|| StableDeclarationId::from_canonical(variant, None, None))
        .flatten()
        .map(|stable| stable.render_compact())
}

/// The variant a key names, while its enum still declares it.
pub(super) fn bound_variant(checker: &TypeChecker, key: &str) -> Option<CanonicalSymbolId> {
    let (path, name) = key.strip_prefix("member/variant:rust::")?.rsplit_once("::")?;
    let metadata = checker.rust_item_metadata_for_complete_type(path)?;
    let RustItemKind::Type(info) = &metadata.kind else {
        return None;
    };
    info.variants.iter().find(|variant| variant.name == name)?;
    native_enum_variant(path, name).map(|(identity, _)| identity)
}

/// The public field a key names, while its Rust type still declares it.
pub(super) fn bound_field(checker: &TypeChecker, key: &str) -> Option<CanonicalSymbolId> {
    let (path, name) = key.strip_prefix("member/field:rust::")?.rsplit_once("::")?;
    let owner = rust_item_identity(path)?;
    let metadata = checker.rust_item_metadata_for_complete_type(path)?;
    let RustItemKind::Type(info) = &metadata.kind else {
        return None;
    };
    let field = TypeChecker::rust_field_for_source_name(info, name)?;
    let field = owner.generated_member(&field.name, SemanticSourceTargetKind::Field);
    let stable = StableDeclarationId::from_canonical(&field, None, None)?;
    (stable.render_compact() == key).then_some(field)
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
