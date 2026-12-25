//! An invocation binds an omitted preset as the partial holds it (RFC 154): a preset the partial borrows is lent on,
//! shared or exclusive, and copied once only when the target keeps it; a preset the partial owns is the partial's.

use incan_mir_plan_native::{ListLeaf, PlanType};

use crate::partial_callables::{PresetBinding, preset_binding};

/// A borrowed list or text preset is lent to a parameter that borrows it, exclusively through an exclusive loan.
#[test]
fn a_borrowed_preset_is_lent_to_a_borrowing_parameter() {
    let list = PlanType::List(ListLeaf::Str, 1);
    let shared = PlanType::ListRef(ListLeaf::Str, 1);
    let exclusive = PlanType::ListMutRef(ListLeaf::Str, 1);
    assert_eq!(
        preset_binding(&shared, &list, &shared),
        PresetBinding::Lend { writable: false }
    );
    assert_eq!(
        preset_binding(&exclusive, &list, &exclusive),
        PresetBinding::Lend { writable: true }
    );
    assert_eq!(
        preset_binding(&PlanType::StringRef, &PlanType::String, &PlanType::StringRef),
        PresetBinding::Lend { writable: false }
    );
}

/// A borrowed preset of a parameter that keeps its value is copied once at the call.
#[test]
fn a_borrowed_preset_is_copied_once_for_a_keeping_parameter() {
    let list = PlanType::List(ListLeaf::Str, 1);
    let shared = PlanType::ListRef(ListLeaf::Str, 1);
    assert_eq!(preset_binding(&shared, &list, &list), PresetBinding::CopyAtCall);
    assert_eq!(
        preset_binding(&PlanType::StringRef, &PlanType::String, &PlanType::String),
        PresetBinding::CopyAtCall
    );
}

/// A preset the partial owns stays the partial's: its invocation takes its own snapshot or lends it per call.
#[test]
fn an_owned_preset_is_not_a_loan() {
    let list = PlanType::List(ListLeaf::Str, 1);
    let shared = PlanType::ListRef(ListLeaf::Str, 1);
    assert_eq!(preset_binding(&list, &list, &list), PresetBinding::Own);
    assert_eq!(preset_binding(&list, &list, &shared), PresetBinding::Own);
    assert_eq!(
        preset_binding(&PlanType::Int, &PlanType::Int, &PlanType::Int),
        PresetBinding::Own
    );
}
