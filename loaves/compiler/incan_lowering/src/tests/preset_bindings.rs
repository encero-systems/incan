//! An invocation binds an omitted preset as the partial holds it (RFC 154): a preset the partial borrows is lent on,
//! shared or exclusive, and copied once only when the target keeps it; a preset the partial owns is the partial's.

use incan_mir_plan_native::{ListLeaf, PlanType};
use incan_semantics_core::body_ir::{CallableParam, CallableParamDefault, LocalId};
use incan_semantics_core::{IncanCallableParamKind, IncanInputAccess, IncanPrimitiveType, IncanType};

use crate::partial_callables::{PresetBinding, lent_preset, preset_binding};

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

/// One parameter whose preset is the capture `LocalId(0)`, with the given checked access.
fn preset_parameter(input_access: IncanInputAccess) -> CallableParam {
    CallableParam {
        local: LocalId(1),
        name: "items".into(),
        ty: IncanType::Primitive(IncanPrimitiveType::Int),
        kind: IncanCallableParamKind::Normal,
        span: Default::default(),
        default: CallableParamDefault::PartialPreset { capture: LocalId(0) },
        mutable: false,
        native_owned: false,
        native_vector: false,
        input_access,
    }
}

/// A partial lends an owned collection preset to each call by the collection's own shared reference, the type a
/// parameter that borrows it has, never by a reference to the carrier, which no source signature admits. A preset of an
/// `Owned[T]` or changing parameter, or a value with no reference form, is not lent.
#[test]
fn a_lent_preset_is_captured_by_its_collection_reference() {
    let list = PlanType::List(ListLeaf::Str, 1);
    let set = PlanType::Set(ListLeaf::Int);
    let dict = PlanType::Dict(ListLeaf::Str, ListLeaf::Int);
    for access in [IncanInputAccess::Inferred, IncanInputAccess::Shared] {
        let parameters = [preset_parameter(access)];
        assert_eq!(
            lent_preset(&parameters, LocalId(0), &list),
            Some(PlanType::ListRef(ListLeaf::Str, 1))
        );
        assert_eq!(
            lent_preset(&parameters, LocalId(0), &set),
            Some(PlanType::SetRef(ListLeaf::Int))
        );
        assert_eq!(
            lent_preset(&parameters, LocalId(0), &dict),
            Some(PlanType::DictRef(ListLeaf::Str, ListLeaf::Int))
        );
        assert_eq!(lent_preset(&parameters, LocalId(0), &PlanType::Int), None);
        assert_eq!(lent_preset(&parameters, LocalId(1), &list), None);
    }
    for access in [IncanInputAccess::Owned, IncanInputAccess::Exclusive] {
        assert_eq!(lent_preset(&[preset_parameter(access)], LocalId(0), &list), None);
    }
}
