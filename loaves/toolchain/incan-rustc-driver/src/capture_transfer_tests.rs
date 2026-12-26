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
