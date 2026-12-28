//! Source identities retained by a selected native trait reference.

use super::{Expr, ResolvedType, RustPathMethodCall, Spanned, TypeChecker};
use crate::ast::{Literal, Span};
use crate::loaf_index::LoafIndex;
use incan_lang::interop::{
    RustAssociatedTypeBinding, RustFunctionSig, RustImplTemplate, RustItemKind, RustItemMetadata, RustParam,
    RustReceiverContract, RustTraitAssoc, RustTraitBound, RustTraitInfo, RustTypeInfo, RustVisibility,
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// A selected AsRef implementation preserves a provider-owned payload in both its receiver and result.
#[test]
fn trait_candidate_preserves_source_payload() -> Result<(), Box<dyn std::error::Error>> {
    let path = "std::convert::AsRef";
    let signature = RustFunctionSig {
        receiver_contract: Some(RustReceiverContract {
            shared: true,
            returns_receiver_borrow: true,
        }),
        type_params: Vec::new(),
        bounds: Vec::new(),
        params: vec![RustParam {
            name: Some("self".into()),
            type_display: "&Self".into(),
        }],
        return_type: "&T".into(),
        is_async: false,
        is_unsafe: false,
    };
    let implementation = RustImplTemplate {
        definition: None,
        path: path.into(),
        mutable_reference: false,
        self_type: "std::rc::Rc<U>".into(),
        type_params: vec!["U".into()],
        const_params: Vec::new(),
        type_arguments: vec!["U".into()],
        bounds: Vec::new(),
        predicate_evidence: None,
        associated_type_bindings: Vec::new(),
    }
    .into();
    let mut loaves = LoafIndex::default();
    loaves.add_rust_facts(
        &BTreeSet::new(),
        BTreeMap::from([(
            path.into(),
            RustItemMetadata {
                canonical_path: path.into(),
                definition_path: None,
                visibility: RustVisibility::Public,
                kind: RustItemKind::Trait(RustTraitInfo {
                    is_in_prelude: true,
                    is_auto_trait: Some(false),
                    compiler_provided: false,
                    implementation_templates_complete: true,
                    type_params: vec!["T".into()],
                    bounds: Vec::new(),
                    items: vec![RustTraitAssoc::Function {
                        name: "as_ref".into(),
                        signature,
                    }],
                    implementations: Vec::new(),
                    derive_macro: None,
                }),
            },
        )]),
    );
    let mut checker = TypeChecker::new();
    checker.set_loaves(Arc::new(loaves));
    let payload = ResolvedType::Named("pub::journal::store::Write".into());
    checker
        .transitive_pub_types
        .insert("pub::journal::store::Write".into(), Vec::new());
    let owner = ResolvedType::Generic("std::rc::Rc".into(), vec![payload.clone()]);
    let expression = Spanned::new(Expr::Literal(Literal::String(String::new())), Span::new(1, 2));
    let mut call = RustPathMethodCall {
        rust_path: "std::rc::Rc",
        method: "as_ref",
        receiver_metadata: None,
        receiver_binding: None,
        receiver_expr: &expression,
        type_args: &[],
        args: &[],
        arg_types: &[],
        receiver_span: expression.span,
        expected_return_ty: None,
        span: expression.span,
    };
    let info = RustTypeInfo {
        type_params: vec!["U".into()],
        ..Default::default()
    };
    let selected = checker
        .retained_trait_candidate(&implementation, &call, &owner, &info)
        .ok_or("source payload did not select its AsRef implementation")?;
    assert_eq!(
        checker.native_rust_signature_type(&selected.signature.return_type, path),
        ResolvedType::Ref(Box::new(payload.clone()))
    );
    let receiver = checker.native_rust_signature_type(&selected.signature.params[0].type_display, path);
    assert_eq!(
        checker.rust_storage_resolved(&receiver, &[]),
        ResolvedType::Ref(Box::new(owner.clone()))
    );
    let expected = ResolvedType::Ref(Box::new(payload));
    call.expected_return_ty = Some(&expected);
    assert!(
        checker
            .retained_trait_candidate(&implementation, &call, &owner, &info)
            .is_some()
    );
    let unbound = ResolvedType::Ref(Box::new(ResolvedType::TypeVar("ForeignPayload".into())));
    call.expected_return_ty = Some(&unbound);
    assert!(
        checker
            .retained_trait_candidate(&implementation, &call, &owner, &info)
            .is_none()
    );
    qualified_impl_bound_subject_selects_its_concrete_owner()?;
    Ok(())
}

/// A bound on an associated output closes through the selected input before its trait census is inspected.
/// This reduction has no package dependency: `Wrap<Producer>` requires `Producer::Output: Ready`.
fn qualified_impl_bound_subject_selects_its_concrete_owner() -> Result<(), Box<dyn std::error::Error>> {
    let implementation = |path: &str, owner: &str| RustImplTemplate {
        definition: None,
        path: path.into(),
        mutable_reference: false,
        self_type: owner.into(),
        type_params: Vec::new(),
        const_params: Vec::new(),
        type_arguments: Vec::new(),
        bounds: Vec::new(),
        predicate_evidence: None,
        associated_type_bindings: Vec::new(),
    };
    let mut output = implementation("demo::HasOutput", "demo::Producer");
    output.associated_type_bindings.push(RustAssociatedTypeBinding {
        name: "Output".into(),
        value_path: "demo::Value".into(),
    });
    let mut finish = implementation("demo::Finish", "demo::Wrap<T>");
    finish.type_params.push("T".into());
    finish.bounds.push(RustTraitBound {
        self_type: "<T as demo::HasOutput>::Output".into(),
        path: "demo::Ready".into(),
        type_arguments: Vec::new(),
        associated_type_bindings: Vec::new(),
    });
    let trait_info = |items| {
        RustItemKind::Trait(RustTraitInfo {
            is_in_prelude: false,
            is_auto_trait: Some(false),
            compiler_provided: false,
            implementation_templates_complete: true,
            type_params: Vec::new(),
            bounds: Vec::new(),
            items,
            implementations: Vec::new(),
            derive_macro: None,
        })
    };
    let ready = RustTraitAssoc::Function {
        name: "ready".into(),
        signature: RustFunctionSig {
            receiver_contract: None,
            type_params: Vec::new(),
            bounds: Vec::new(),
            params: Vec::new(),
            return_type: "()".into(),
            is_async: false,
            is_unsafe: false,
        },
    };
    let kinds = [
        ("demo::HasOutput", trait_info(Vec::new())),
        ("demo::Ready", trait_info(vec![ready])),
        (
            "demo::Producer",
            RustItemKind::Type(RustTypeInfo {
                implemented_traits: vec![output.into()],
                ..Default::default()
            }),
        ),
        (
            "demo::Value",
            RustItemKind::Type(RustTypeInfo {
                implemented_traits: vec![implementation("demo::Ready", "demo::Value").into()],
                ..Default::default()
            }),
        ),
    ];
    let mut loaves = LoafIndex::default();
    loaves.add_rust_facts(
        &BTreeSet::new(),
        kinds
            .into_iter()
            .map(|(path, kind)| {
                (
                    path.into(),
                    RustItemMetadata {
                        canonical_path: path.into(),
                        definition_path: None,
                        visibility: RustVisibility::Public,
                        kind,
                    },
                )
            })
            .collect(),
    );
    let mut checker = TypeChecker::new();
    checker.set_loaves(Arc::new(loaves));
    let finish = finish.into();
    let owner = ResolvedType::Generic(
        "demo::Wrap".into(),
        vec![ResolvedType::RustPath("demo::Producer".into())],
    );
    assert!(
        checker.rust_impl_may_apply(&finish, &owner),
        "qualified bound subject did not close"
    );
    let missing = ResolvedType::Generic(
        "demo::Wrap".into(),
        vec![ResolvedType::RustPath("demo::Missing".into())],
    );
    assert!(
        !checker.rust_impl_may_apply(&finish, &missing),
        "unresolved projection granted applicability"
    );
    Ok(())
}
