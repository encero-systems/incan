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

/// A copied scalar preset is lent directly to a borrowed parameter for this invocation. Its reference must never
/// be stored in the caller's presence carrier, whose lifetime belongs to supplied arguments.
#[test]
fn a_copy_preset_is_lent_without_putting_a_temporary_in_the_presence_carrier() -> Result<(), String> {
    for reference in [
        PlanType::ScalarRef(vec![PlanType::Int]),
        PlanType::ScalarMutRef(vec![PlanType::Int]),
    ] {
        assert_eq!(
            preset_binding(&PlanType::Int, &reference, &reference),
            PresetBinding::Lend {
                writable: matches!(reference, PlanType::ScalarMutRef(_)),
            }
        );
        let (module, mut builder, carrier) = copied_preset_frame(reference.clone());
        let parameter = preset_parameter(IncanInputAccess::Shared);
        let span = incan_mir_plan_native::source_span("presets.incn", 1, 1);
        crate::partial_callables::bind_defaulted_parameter(&module, &mut builder, &parameter, 2, 3, carrier, &span)?;
        assert!(
            !builder
                .blocks
                .iter()
                .flat_map(|block| &block.statements)
                .any(|statement| {
                    matches!(&statement.kind, incan_mir_plan_native::StatementKind::Assign(target, _)
                if target.local == 3)
                }),
            "a call-local preset loan must not be stored in its caller's presence carrier"
        );
    }
    Ok(())
}

/// One copied integer capture and a defaulted parameter whose caller supplies an optional reference. The lifted
/// parameter's destination is slot 2 and its presence carrier is slot 3, independent of the copied capture at slot 1.
fn copied_preset_frame(
    reference: PlanType,
) -> (
    incan_semantics_core::body_ir::BodyIrModule,
    crate::frame::Builder,
    PlanType,
) {
    use crate::program_context::synthetic_program_context;
    use crate::string_input::{SyntheticFrame, synthetic_builder};
    use incan_mir_plan_native::record_types::CheckedType;
    use incan_mir_plan_native::{Local, carrier_index, source_span};
    use incan_semantics_core::body_ir::BodyIrModule;

    let span = source_span("presets.incn", 1, 1);
    let integer = CheckedType::Primitive(incan_mir_plan_native::record_types::CheckedPrimitiveType::Int);
    let checked_reference = if matches!(reference, PlanType::ScalarMutRef(_)) {
        CheckedType::RefMut(vec![integer])
    } else {
        CheckedType::Ref(vec![integer])
    };
    let mut option =
        super::carrier_identities::option_carrier("__IncanCarrier0", checked_reference.clone(), reference.clone());
    option.semantic_key = Some(CheckedType::Generic(
        incan_semantics_core::OPTIONAL_CALLABLE_INPUT.into(),
        vec![checked_reference],
    ));
    let carrier = PlanType::Enum(carrier_index(0), option.name.clone());
    let module = BodyIrModule::declarations_only("copied_preset".into());
    let mut builder = synthetic_builder(
        synthetic_program_context(&module, std::sync::Arc::default()),
        SyntheticFrame {
            locals: [PlanType::Unit, PlanType::Int, reference, carrier.clone()]
                .into_iter()
                .map(|ty| Local { ty, span: span.clone() })
                .collect(),
            parameter_count: 0,
            file: span.file.to_string(),
            module_identity: "copied_preset".into(),
            unions: Vec::new(),
            intrinsics: vec![option],
            name: "copied_preset".into(),
            owned: Vec::new(),
        },
    );
    builder.new_block(&span);
    (module, builder, carrier)
}
