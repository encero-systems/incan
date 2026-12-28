//! A reusable environment lends an owned capture to a lifted input that borrows it, and copies or clones otherwise.

use super::{CaptureTransfer, capture_transfer};
use incan_mir_plan_native::{ListLeaf, PlanType};

/// An owned list capture is lent to a lifted input that takes it as a list reference, as a generator step takes a
/// later clause's list from its environment; a list reference of another layout is no loan of it.
#[test]
fn an_owned_list_capture_is_lent_to_a_list_reference_input() {
    let list = PlanType::List(ListLeaf::Int, 1);
    let lent = PlanType::ListRef(ListLeaf::Int, 1);
    assert!(matches!(
        capture_transfer(false, false, &list, Some(&lent)),
        CaptureTransfer::BorrowSharedOwner
    ));
    let other = PlanType::ListRef(ListLeaf::Int, 2);
    assert!(matches!(
        capture_transfer(false, false, &list, Some(&other)),
        CaptureTransfer::Clone
    ));
    assert!(matches!(
        capture_transfer(false, false, &list, Some(&PlanType::ScalarRef(vec![list.clone()]))),
        CaptureTransfer::BorrowSharedOwner
    ));
}

/// An owned set or dict capture is lent to a lifted input that takes it as its collection reference, as a partial
/// lends a collection preset to a target that borrows it; a reference of another layout is no loan of it.
#[test]
fn an_owned_set_or_dict_capture_is_lent_to_its_collection_reference() {
    let set = PlanType::Set(ListLeaf::Int);
    assert!(matches!(
        capture_transfer(false, false, &set, Some(&PlanType::SetRef(ListLeaf::Int))),
        CaptureTransfer::BorrowSharedOwner
    ));
    assert!(matches!(
        capture_transfer(false, false, &set, Some(&PlanType::SetRef(ListLeaf::Str))),
        CaptureTransfer::Clone
    ));
    let dict = PlanType::Dict(ListLeaf::Str, ListLeaf::Int);
    assert!(matches!(
        capture_transfer(
            false,
            false,
            &dict,
            Some(&PlanType::DictRef(ListLeaf::Str, ListLeaf::Int))
        ),
        CaptureTransfer::BorrowSharedOwner
    ));
    assert!(matches!(
        capture_transfer(
            false,
            false,
            &dict,
            Some(&PlanType::DictRef(ListLeaf::Str, ListLeaf::Str))
        ),
        CaptureTransfer::Clone
    ));
}

/// A checked consuming result moves its captured owner rather than cloning it; a repeatable explicitly cloned
/// result can borrow that owner for the call. Nested result shape never changes either transfer.
#[test]
fn a_consuming_closure_result_moves_its_capture_without_a_hidden_clone() {
    for capture in [
        PlanType::String,
        PlanType::List(ListLeaf::Int, 1),
        PlanType::Model(0, "Memory".into()),
        PlanType::Enum(0, "OptionMemory".into()),
        PlanType::Tuple(vec![incan_mir_plan_native::TupleElement::String]),
    ] {
        assert!(matches!(
            capture_transfer(true, false, &capture, Some(&capture)),
            CaptureTransfer::Move
        ));
        let loan = PlanType::ScalarRef(vec![capture.clone()]);
        assert!(matches!(
            capture_transfer(false, false, &capture, Some(&loan)),
            CaptureTransfer::BorrowSharedOwner
        ));
    }
}
