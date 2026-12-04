use std::collections::BTreeMap;

use incan_semantics_core::body_ir::nominal_carrier_key;
use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, SemanticSourceTargetKind};

use super::IncanType;
use super::refusals::unsupported_tuple_destructure;

/// Lowering must apply the same accepted-shape rule as the typechecker to interop values (#1132).
///
/// A blanket `RustInteropPath` exemption here would leave the original defect reachable through interop: an
/// opaque Rust value would lower to a `.0`/`.1` projection and fail as raw `rustc` output.
#[test]
fn opaque_rust_interop_values_refuse_to_lower_a_tuple_destructure() {
    let identities = BTreeMap::new();
    assert!(
        unsupported_tuple_destructure(&IncanType::RustInteropPath("String".to_string()), 2, &identities).is_some(),
        "an opaque Rust value must not lower to a tuple field projection"
    );
    assert!(
        unsupported_tuple_destructure(
            &IncanType::RustInteropPath("std::vec::Vec<u8>".to_string()),
            2,
            &identities
        )
        .is_some(),
        "a Rust generic that is not a tuple must not lower to a tuple field projection"
    );
    // `(String)` is a parenthesized `String`, not a one-element tuple, so a single-name destructure must not
    // lower to `.0` against it.
    assert!(
        unsupported_tuple_destructure(&IncanType::RustInteropPath("(String)".to_string()), 1, &identities).is_some(),
        "a parenthesized Rust type has no `.0` field and must refuse to lower"
    );
    // The genuine one-element spelling still lowers.
    assert!(
        unsupported_tuple_destructure(&IncanType::RustInteropPath("(String,)".to_string()), 1, &identities).is_none(),
        "`(String,)` is a real one-element tuple and must keep lowering"
    );
}

/// Tuple shape refusals preserve Rust tuple spellings and use source names for retained Incan types.
#[test]
fn readable_rust_tuple_values_still_lower_a_tuple_destructure() -> Result<(), String> {
    let identities = BTreeMap::new();
    assert!(
        unsupported_tuple_destructure(
            &IncanType::RustInteropPath("(String,incan_std_data::json::JsonValue)".to_string()),
            2,
            &identities,
        )
        .is_none(),
        "`std.json` destructures a `rust::HashMap` item and must keep lowering"
    );
    assert!(
        unsupported_tuple_destructure(
            &IncanType::RustInteropPath("(String,JsonValue)".to_string()),
            3,
            &identities,
        )
        .is_some(),
        "a Rust tuple of the wrong arity must still be refused"
    );
    let path = CanonicalSymbolId::module_declaration(
        vec!["paths".into()],
        "Path",
        SemanticSourceTargetKind::Newtype,
        HirSourceSpan::new(0, 4),
    );
    let carrier = nominal_carrier_key(&path).ok_or("expected Path's carrier")?;
    let value = IncanType::Tuple(vec![IncanType::Named(carrier.clone())]);
    let native = IncanType::RustInteropPath(format!("(Vec<{carrier}>,)"));
    let identities = BTreeMap::from([(carrier, path.clone()), ("Vec".to_string(), path)]);
    let reason = unsupported_tuple_destructure(&value, 2, &identities).ok_or("expected an arity refusal")?;
    assert_eq!(
        reason,
        "tuple destructure binds 2 names but value type `(Path)` has 1 elements"
    );
    let reason = unsupported_tuple_destructure(&native, 2, &identities).ok_or("expected a Rust arity refusal")?;
    assert_eq!(
        reason,
        "tuple destructure binds 2 names but Rust value type `(Vec<Path>,)` has 1 elements",
    );
    Ok(())
}
