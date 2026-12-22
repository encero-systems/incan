//! Source identities retained by a selected native trait reference.

use super::{Expr, ResolvedType, RustPathMethodCall, Spanned, TypeChecker};
use crate::ast::{Literal, Span};
use crate::loaf_index::LoafIndex;
use incan_lang::interop::{
    RustFunctionSig, RustImplTemplate, RustItemKind, RustItemMetadata, RustParam, RustReceiverContract, RustTraitAssoc,
    RustTraitInfo, RustTypeInfo, RustVisibility,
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
    let call = RustPathMethodCall {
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
        ResolvedType::Ref(Box::new(payload))
    );
    let receiver = checker.native_rust_signature_type(&selected.signature.params[0].type_display, path);
    assert_eq!(
        checker.rust_storage_resolved(&receiver, &[]),
        ResolvedType::Ref(Box::new(owner))
    );
    Ok(())
}
