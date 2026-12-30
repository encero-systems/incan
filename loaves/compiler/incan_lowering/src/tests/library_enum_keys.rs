//! A source enum compiled in another Loaf is a set element or a dict key when it derives Eq and Hash, as a local one
//! is: its carrier was compiled with those derives. A Rust enum key stays refused.

use incan_mir_plan_native::{ListLeaf, PlanType};
use incan_semantics_core::body_ir::EnumDeclaration;
use incan_semantics_core::{IncanType, SymbolOrigin};

use super::library_enum_display::{package, published};
use crate::layout_types::native_source_type;
use crate::native_type_identity::constructor_index;

/// The native layout of `Set[Level]` when `Level` is `layout`, named by its carrier as checked types name it.
fn level_set(layout: EnumDeclaration) -> Result<PlanType, String> {
    let set = IncanType::Generic {
        base: "Set".into(),
        args: vec![IncanType::Named(layout.carrier_name())],
    };
    native_source_type(&constructor_index(&[]), &[], &[layout], &[], &set, &[], "")
}

#[test]
fn a_hashable_enum_from_another_loaf_is_a_set_element() -> Result<(), String> {
    let set = level_set(published(package(), &["Debug", "PartialEq", "Eq", "Hash"]))?;
    assert!(matches!(set, PlanType::Set(ListLeaf::Enum(0, _))), "{set:?}");
    Ok(())
}

#[test]
fn an_enum_from_another_loaf_without_hash_is_refused_as_a_local_one_is() -> Result<(), String> {
    let refused = level_set(published(package(), &["Debug", "PartialEq", "Eq"]));
    let error = refused
        .err()
        .ok_or("an enum without derived Hash was admitted as a set element")?;
    assert!(
        error.starts_with("unsupported Body IR enum hashed key ") && error.ends_with(" without derived Eq and Hash"),
        "{error}"
    );
    Ok(())
}

#[test]
fn a_rust_enum_key_is_refused() {
    let refused = level_set(published(
        SymbolOrigin::RustCrate(vec!["kinds".into()]),
        &["Eq", "Hash"],
    ));
    assert_eq!(refused, Err("unsupported Body IR Rust enum hashed key Level".into()));
}
