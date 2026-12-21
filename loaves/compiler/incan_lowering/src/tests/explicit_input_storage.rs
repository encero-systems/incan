//! Native input ABI follows explicit checked access without changing inferred parameter behavior.

use incan_mir_plan_native::{ListLeaf, PlanType};
use incan_semantics_core::body_ir::{CallableParam, CallableParamDefault, LocalId, ReturnedView};
use incan_semantics_core::{HirSourceSpan, IncanCallableParamKind, IncanInputAccess, IncanPrimitiveType, IncanType};

use super::bodies::empty_body;
use crate::call_arguments::stored_parameter_type;
use crate::closures::{packed_input, semantic_input, signature_input};

/// An ordinary required list parameter of `access`, `mut` when `mutable`.
fn list_parameter(access: IncanInputAccess, mutable: bool) -> CallableParam {
    CallableParam {
        local: LocalId(0),
        name: "values".into(),
        ty: IncanType::Generic {
            base: "list".into(),
            args: vec![IncanType::Primitive(IncanPrimitiveType::Int)],
        },
        kind: IncanCallableParamKind::Normal,
        span: HirSourceSpan::new(0, 10),
        default: CallableParamDefault::Required,
        mutable,
        native_owned: false,
        native_vector: false,
        input_access: access,
    }
}

/// A frame lends an immutable list input, inferred or explicitly shared, as a slice of the caller's list. A `mut`,
/// exclusive or owned input, a defaulted one, the source of a returned view or any input of a frame whose result holds
/// a reference, an async frame's and a byte string keep their vector carriers.
#[test]
fn read_only_list_frame_slots_are_slices() -> Result<(), String> {
    let list = PlanType::List(ListLeaf::Int, 1);
    let slice = PlanType::SliceRef(vec![PlanType::Int]);
    let body = empty_body("read");
    for access in [
        IncanInputAccess::Inferred,
        IncanInputAccess::InferredShared,
        IncanInputAccess::Shared,
    ] {
        assert!(stored_parameter_type(&body, &list_parameter(access, false), list.clone())? == slice);
    }
    let inferred = IncanInputAccess::Inferred;
    let exclusive = PlanType::ListMutRef(ListLeaf::Int, 1);
    assert!(stored_parameter_type(&body, &list_parameter(inferred, true), list.clone())? == exclusive);
    let exclusive_input = list_parameter(IncanInputAccess::Exclusive, false);
    assert!(stored_parameter_type(&body, &exclusive_input, list.clone())? == exclusive);
    let owned = list_parameter(IncanInputAccess::Owned, false);
    assert!(stored_parameter_type(&body, &owned, list.clone())? == list);
    let mut defaulted = list_parameter(inferred, false);
    defaulted.default = CallableParamDefault::PartialPreset { capture: LocalId(1) };
    let vector = PlanType::ListRef(ListLeaf::Int, 1);
    assert!(stored_parameter_type(&body, &defaulted, list.clone())? == vector);
    let source = list_parameter(IncanInputAccess::Shared, false);
    let mut viewed = empty_body("first");
    viewed.params = vec![source.clone()];
    viewed.returned_view = Some(ReturnedView {
        slot: 0,
        access: IncanInputAccess::Shared,
        component: Vec::new(),
        carried: None,
    });
    assert!(stored_parameter_type(&viewed, &source, list.clone())? == vector);
    let mut borrowing = empty_body("first_value");
    borrowing.return_type = IncanType::Ref(Box::new(IncanType::Primitive(IncanPrimitiveType::Int)));
    assert!(stored_parameter_type(&borrowing, &source, list.clone())? == vector);
    let mut deferred = empty_body("read_later");
    deferred.is_async = true;
    assert!(stored_parameter_type(&deferred, &list_parameter(inferred, false), list)? == vector);
    let bytes = PlanType::List(ListLeaf::U8, 1);
    let lent_bytes = PlanType::ListRef(ListLeaf::U8, 1);
    assert!(stored_parameter_type(&body, &list_parameter(inferred, false), bytes)? == lent_bytes);
    Ok(())
}

/// A list input the body views as a native vector receives the caller's vector, inferred or explicitly shared, so the
/// view keeps the caller's storage; the frame and every caller read the fact from the same declaration.
#[test]
fn vector_viewed_list_inputs_keep_the_callers_vector() -> Result<(), String> {
    let list = PlanType::List(ListLeaf::Int, 1);
    let vector = PlanType::ListRef(ListLeaf::Int, 1);
    let body = empty_body("spare");
    for access in [
        IncanInputAccess::Inferred,
        IncanInputAccess::InferredShared,
        IncanInputAccess::Shared,
    ] {
        let mut viewed = list_parameter(access, false);
        viewed.native_vector = true;
        assert!(stored_parameter_type(&body, &viewed, list.clone())? == vector);
    }
    Ok(())
}

/// An explicit scalar loan keeps caller storage even though ordinary mutable scalars are local copies.
#[test]
fn explicit_scalar_inputs_keep_real_references() -> Result<(), String> {
    let inferred = IncanInputAccess::Inferred;
    assert!(signature_input(PlanType::Int, true, false, inferred)? == PlanType::Int);
    assert!(
        signature_input(PlanType::Int, false, false, IncanInputAccess::Shared)?
            == PlanType::ScalarRef(vec![PlanType::Int])
    );
    assert!(
        signature_input(PlanType::Int, false, false, IncanInputAccess::Exclusive)?
            == PlanType::ScalarMutRef(vec![PlanType::Int])
    );
    assert!(signature_input(PlanType::Int, true, false, IncanInputAccess::Owned)? == PlanType::Int);
    Ok(())
}

/// Owned input remains a value while ordinary collection input keeps the established shared/exclusive ABI.
#[test]
fn explicit_owned_collections_bypass_inferred_borrowing() -> Result<(), String> {
    let ty = PlanType::List(ListLeaf::Int, 1);
    let inferred = IncanInputAccess::Inferred;
    assert!(signature_input(ty.clone(), false, false, inferred)? == PlanType::ListRef(ListLeaf::Int, 1));
    assert!(signature_input(ty.clone(), true, false, inferred)? == PlanType::ListMutRef(ListLeaf::Int, 1));
    assert!(signature_input(ty.clone(), true, false, IncanInputAccess::Owned)? == ty);
    assert!(
        signature_input(ty.clone(), false, false, IncanInputAccess::Shared)? == PlanType::ListRef(ListLeaf::Int, 1)
    );
    assert!(signature_input(ty, false, false, IncanInputAccess::Exclusive)? == PlanType::ListMutRef(ListLeaf::Int, 1));
    Ok(())
}

/// Semantic callable types and packed frame parameters agree for text and nominal reference carriers.
#[test]
fn callable_and_frame_inputs_share_access_selection() -> Result<(), String> {
    let types = [
        PlanType::String,
        PlanType::Model(0, "Point".into()),
        PlanType::Enum(1, "Choice".into()),
    ];
    let modes = [
        IncanInputAccess::Shared,
        IncanInputAccess::Exclusive,
        IncanInputAccess::Owned,
    ];
    for ty in &types {
        for mode in modes {
            let expected = signature_input(ty.clone(), false, false, mode)?;
            assert!(packed_input(ty.clone(), IncanCallableParamKind::Normal, false, false, mode)? == expected);
            assert!(semantic_input(ty.clone(), IncanCallableParamKind::Normal, false, false, mode)? == expected);
        }
    }
    assert!(signature_input(PlanType::String, false, false, IncanInputAccess::Shared)? == PlanType::StringRef);
    assert!(
        signature_input(
            PlanType::Model(0, "Point".into()),
            false,
            false,
            IncanInputAccess::Exclusive
        )? == PlanType::ModelMutRef(0, "Point".into())
    );
    let signature = vec![PlanType::StringRef, PlanType::Unit];
    let shared = crate::callable_values::CallableView::declare(PlanType::Closure(signature.clone()), &signature)?;
    assert_eq!(shared.carrier(), &PlanType::ClosureRef(signature.clone()));
    let exclusive =
        crate::callable_values::CallableView::declare(PlanType::ExclusiveClosure(signature.clone()), &signature)?;
    assert_eq!(exclusive.carrier(), &PlanType::ExclusiveClosureRef(signature.clone()));
    let lending =
        crate::callable_values::CallableView::declare(PlanType::LendingClosure(signature.clone()), &signature)?;
    assert_eq!(lending.carrier(), &PlanType::LendingClosureRef(signature));
    let callback = incan_semantics_core::function_type(Vec::new(), IncanType::Primitive(IncanPrimitiveType::Int));
    for (send, sync) in [(false, false), (true, false), (false, true), (true, true)] {
        let storage = incan_semantics_core::generic(
            incan_semantics_core::native_callable_storage(send, sync).into(),
            vec![callback.clone()],
        );
        let expected = PlanType::NativeClosure(vec![PlanType::Int], send, sync);
        assert_eq!(crate::layout_types::context_free_type(&storage)?, expected);
    }
    Ok(())
}

/// Native ownership and rest-pack contracts cannot silently override a checked explicit mode.
#[test]
fn explicit_inputs_refuse_conflicting_or_unrepresented_packs() {
    let ty = PlanType::List(ListLeaf::Int, 1);
    assert!(signature_input(ty.clone(), false, true, IncanInputAccess::Shared).is_err());
    assert!(
        packed_input(
            ty,
            IncanCallableParamKind::RestPositional,
            false,
            false,
            IncanInputAccess::Owned
        )
        .is_err()
    );
    assert!(
        semantic_input(
            PlanType::Int,
            IncanCallableParamKind::RestKeyword,
            false,
            false,
            IncanInputAccess::Shared
        )
        .is_err()
    );
}
