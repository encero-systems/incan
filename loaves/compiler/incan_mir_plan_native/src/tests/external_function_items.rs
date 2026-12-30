//! A registered Loaf function used as a value keeps its product: the item is stored by its binding identity, its
//! declaration travels in the product's runtime list, and the product restores only where the item's crate is linked.

use std::collections::BTreeSet;

use super::support::{assign_at, empty_function, local};
use crate::body::{Callee, CalleeKind, Projection, RvalueKind};
use crate::plan::{ExternalFunction, Function, FunctionSlot};
use crate::positions::WirePositions;
use crate::records::function::{PRODUCT_ROOT, SCHEMA, decode_product, encode_product, place_product_record};
use crate::records::interface_parts::{decode_interface_module, encode_interface_module};
use crate::records::wire_function_records::{read_stored_product, wire_stored_product};
use crate::records::wire_schema::STORED_PRODUCT_SCHEMA;
use crate::types::{PlanType, source_span};
use crate::wire::{read_wire, write_wire};

/// The Rust-facet function a Loaf registers, as lowering names it in a function item.
const FACET_ITEM: &str = "internal_models_native::encode_record_key";

/// A frame that reifies `path` as a function item value, and the declaration lowering registered for it.
fn item_holder(path: &str) -> (Function, ExternalFunction) {
    let span = source_span("records.incn", 21, 5);
    let signature = vec![PlanType::Int, PlanType::Unit];
    let mut holder = empty_function("pass_by_name", PlanType::Unit, &span);
    holder
        .locals
        .push(local(PlanType::FunctionItem(path.to_owned(), signature), &span));
    let item = Callee {
        kind: CalleeKind::External(path.to_owned()),
        span: source_span("records.incn", 22, 12),
    };
    holder.blocks[0].statements = vec![assign_at(1, Projection::Whole, RvalueKind::FunctionItem(item), &span)];
    let declaration = ExternalFunction {
        loan_contract: Default::default(),
        path: path.to_owned(),
        type_arguments: Vec::new(),
        parameters: vec![PlanType::Int],
        return_type: PlanType::Unit,
        span,
    };
    (holder, declaration)
}

/// The item and its runtime declaration round-trip; the product restores only in a unit that links the item's crate,
/// whether or not the runtime list also names it.
#[test]
fn a_product_keeps_a_registered_function_item() -> Result<(), String> {
    let (holder, declaration) = item_holder(FACET_ITEM);
    let runtime = vec![declaration];
    let product = encode_product(&holder, &runtime, &[], &[])?;
    let (restored, restored_runtime) = decode_product(&product, &[])?;
    assert!(restored == holder, "the function item did not survive its product");
    assert!(
        restored_runtime == runtime,
        "the function item's declaration did not survive its product"
    );
    let linked: BTreeSet<String> = ["internal_models_native".to_owned()].into_iter().collect();
    for runtime in [runtime.as_slice(), &[]] {
        let product = encode_product(&holder, runtime, &[], &[])?;
        let placed = place_product_record(&product, &WirePositions::preserve())?;
        let (restored, restored_runtime, _) = placed.restore(&[], &linked)?;
        assert!(
            restored == holder && restored_runtime == runtime,
            "a function item of a linked crate did not restore"
        );
        assert!(
            placed.restore(&[], &BTreeSet::new()).is_err(),
            "a function item restored in a unit that does not link its crate"
        );
    }
    // A unit's interface module keeps the item too, as `native-interface.parts` stores it.
    let slot = FunctionSlot::from(holder.clone());
    let module = encode_interface_module(&[(0, &slot)])?;
    assert!(
        decode_interface_module(&module)?.iter().eq([&slot]),
        "an interface module lost the function item"
    );
    let (unbound, declaration) = item_holder("unqualified_host_function");
    assert!(
        encode_product(&unbound, &[declaration], &[], &[]).is_err(),
        "a function item without a binding identity was stored"
    );
    Ok(())
}

/// A product stored under the previous product version is a miss, so its body is lowered and stored again.
#[test]
fn a_product_of_the_previous_version_misses() -> Result<(), String> {
    let (holder, declaration) = item_holder(FACET_ITEM);
    let current = encode_product(&holder, &[declaration], &[], &[])?;
    let mut stored = read_stored_product(
        &read_wire(&current, PRODUCT_ROOT, &STORED_PRODUCT_SCHEMA)?,
        &WirePositions::preserve(),
    )?;
    stored.schema = SCHEMA - 1;
    stored.function.schema = SCHEMA - 1;
    let previous = write_wire(PRODUCT_ROOT, &STORED_PRODUCT_SCHEMA, wire_stored_product(&stored)?)?;
    assert!(
        decode_product(&previous, &[]).is_err(),
        "a product of the previous version was restored"
    );
    assert!(decode_product(&current, &[])?.0 == holder);
    Ok(())
}
