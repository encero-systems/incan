//! A module's planning roster is a directory and one item per declaration, so no count of declarations bounds it.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::namespace_items_tests::{SOURCE, repeated};
use super::{
    ExecutableItemAddress, ExecutableScopeRecords, NamespacePlanRoster, RosterItems, encode_namespace_plan_roster,
};
use crate::checker_records::{NamespaceDeclarationUse, NamespacePlanningError, NamespaceReceiverDemand};
use crate::typechecker::dependency_interface::checked_namespace::CheckedNamespaceInterface;

/// The roster's items by digest, counting the demands made of them.
fn counted(items: RosterItems, demands: Arc<AtomicUsize>) -> RosterItems {
    Arc::new(move |addresses: &[ExecutableItemAddress]| {
        demands.fetch_add(1, Ordering::Relaxed);
        items(addresses)
    })
}

/// 20,000 one-line functions, refused as one roster record before, store one item per function and the pages of the
/// directory's lists after them. The whole roster reopens in one demand for its pages and one for its items, and a
/// receiver read of the last function then opens one item.
#[test]
fn a_roster_of_twenty_thousand_functions_is_stored_as_items() -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(CheckedNamespaceInterface::SCHEMA, 24);
    let largest_item = |count: usize| -> Result<(super::EncodedPlanRoster, usize), Box<dyn std::error::Error>> {
        let mut module = repeated(count, 1)?;
        let scopes = ExecutableScopeRecords::pack(SOURCE, &mut module)?;
        let encoded = encode_namespace_plan_roster(SOURCE, &mut module, &scopes, &[])?;
        let declarations = encoded.items.len().min(count + 1);
        let largest = encoded.items[..declarations]
            .iter()
            .map(Vec::len)
            .max()
            .unwrap_or_default();
        Ok((encoded, largest))
    };
    let count = 20_000;
    let (encoded, largest) = largest_item(count)?;
    let (_, small) = largest_item(2)?;
    assert!(encoded.items.len() > count + 1, "the directory's lists are paged");
    // No item grows with its module: the largest is the size it has in a roster of two functions.
    assert!(
        largest <= small,
        "one roster item of {count} functions holds {largest} B, of two {small} B"
    );

    let demands = Arc::new(AtomicUsize::new(0));
    let items = counted(encoded.supplier(), Arc::clone(&demands));
    let view = internal_models_native::checker_records::decode_owned_namespace_view(
        &internal_models_native::checker_records::encode_graph_namespace_value(&internal_models::GraphNamespaceValue {
            package_paths: Vec::new(),
            module: SOURCE.into(),
            interface: vec![1],
            body_ir: encoded.directory.clone(),
            lowering_inputs: Vec::new(),
            package_roots: Vec::new(),
            call_reads: Vec::new(),
            call_reads_known: true,
            identity_proof: Vec::new(),
            stored_callable_evidence: Vec::new(),
        })
        .map_err(|error| format!("{error:?}"))?,
    )
    .map_err(|error| format!("{error:?}"))?;
    let roster = NamespacePlanRoster::open(view.body_ir, SOURCE, items)?;
    let plan_only = NamespaceDeclarationUse::NativePreparation(&Default::default());
    let none = |_: &str, _: &str, _: &str| Err(NamespacePlanningError::MissingScope);
    let whole = roster.declarations(plan_only, none)?;
    assert_eq!(whole.bodies.len(), count + 1);
    // One demand for the scope directory's pages, one for the item lists' pages, one for the items.
    assert_eq!(demands.load(Ordering::Relaxed), 3);

    let last = whole.bodies[count - 1]
        .canonical
        .clone()
        .ok_or("missing last identity")?;
    let mut positioned = roster.positioned()?.ok_or("missing positioned declarations")?;
    // The read declaration is released before the placement finishes, as a receiver check releases it.
    assert!(positioned.read(NamespaceReceiverDemand::Method(&last))?.is_some());
    assert_eq!(demands.load(Ordering::Relaxed), 4);
    let finished = roster.finish_positioned(positioned, plan_only, none)?;
    assert_eq!(finished, whole);
    assert_eq!(demands.load(Ordering::Relaxed), 5);
    Ok(())
}
