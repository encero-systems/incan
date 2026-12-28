//! Native method facts follow the callback frame through contextual checking and record restoration.

use std::collections::BTreeMap;
use std::sync::Arc;

use incan_lang::interop::{
    RustAssociatedTypeBinding, RustFunctionSig, RustItemKind, RustItemMetadata, RustMethodSig, RustParam,
    RustTraitBound, RustTypeInfo, RustVisibility,
};

use super::{CallableSource, InputFlow, TypeChecker};

/// A captured native receiver is checked in its own callback, including when a read-only frame is released and
/// checked again. Keeping a consuming frame must also survive the enclosing body's native-call admission.
#[test]
fn native_calls_follow_their_callback_owner() -> Result<(), Box<dyn std::error::Error>> {
    for (expression, keeps_frame) in [("tree.as_ref().len()", false), ("tree.finish()", true)] {
        // ---- Captured receiver and contextual callback checking ----
        let source = format!(
            r#"from rust::native import invoke, Tree

def call(proof: Owned[int] = 0) -> bool:
    """Check a native method inside a captured callback."""
    selected: Option[int] = Some(4)
    tree = Tree.new()
    return invoke(() => selected == Some(4) and {expression} == 1usize)
"#
        );
        let (program, mut checker) = checked_native_callback(&source)?;
        assert!(checker.errors.is_empty(), "{source}\n{:?}", checker.errors);

        // ---- Each retained invocation belongs to its exact callable ----
        let mut native_invocations = 0;
        let mut callback_frames = 0;
        for (owner, flow) in &checker.type_info.protocols.explicit_input_flow {
            let InputFlow::Checked { graph, .. } = flow else {
                return Err(format!("unchecked callable {owner:?}: {flow:?}").into());
            };
            callback_frames += usize::from(crate::closure_body::is_closure(owner));
            for (span, invocation) in &graph.invocations {
                if !matches!(
                    invocation.callee.origin,
                    incan_semantics_core::SymbolOrigin::RustCrate(_)
                ) {
                    continue;
                }
                native_invocations += 1;
                let selected = checker
                    .type_info
                    .protocols
                    .explicit_input_calls
                    .get(span)
                    .ok_or("missing native call")?;
                assert_eq!(selected.owner.as_ref(), Some(owner), "{source}: {span:?}");
            }
        }
        assert!(native_invocations > 0, "missing native invocation proof");
        assert_eq!(callback_frames, usize::from(keeps_frame));

        // ---- Ownership records preserve the same frame boundaries ----
        crate::typechecker::body_check::records::verify_input_fixture_with_loaves(
            &source,
            "call",
            Arc::clone(&checker.loaves),
        )?;

        // ---- The source consumer refuses facts from another callable ----
        let (declaration_span, function) = program
            .declarations
            .iter()
            .find_map(|declaration| match &declaration.node {
                crate::ast::Declaration::Function(function) if function.name == "call" => {
                    Some((declaration.span, function))
                }
                _ => None,
            })
            .ok_or("missing source caller")?;
        let owner = checker
            .type_info
            .declarations
            .function_bindings_by_span
            .get(&declaration_span)
            .and_then(|binding| binding.identity.as_ref())
            .cloned()
            .ok_or("missing source caller identity")?;
        let site = checker
            .type_info
            .protocols
            .explicit_input_calls
            .of(&owner)
            .find_map(|(&span, call)| (call.callee.declaration_name == "invoke").then_some(span))
            .ok_or("missing native callback call")?;
        let mut call = checker
            .type_info
            .protocols
            .explicit_input_calls
            .remove(&site)
            .ok_or("missing call to replace")?;
        let mut foreign = owner.clone();
        foreign.origin = incan_semantics_core::SymbolOrigin::Module(vec!["foreign".into()]);
        call.owner = Some(foreign);
        checker.type_info.protocols.explicit_input_calls.insert(site, call);
        let refusal =
            super::super::source::build(&checker, CallableSource::Function(function), declaration_span, &owner)
                .err()
                .ok_or("source projection accepted another callable's facts")?;
        assert_eq!(refusal.span, site);
        assert_eq!(refusal.reason, "call facts belong to a different callable");
    }
    Ok(())
}

/// Check the reduced receiver program against its native signatures and retain its parsed body for independent source
/// projection.
fn checked_native_callback(source: &str) -> Result<(crate::ast::Program, TypeChecker), Box<dyn std::error::Error>> {
    // ---- Native declarations and the standard callable surface ----
    let directory = tempfile::tempdir()?;
    let prelude = crate::typechecker::diagnostic_test_support::callable_prelude(directory.path())?;
    let mut loaves = Arc::try_unwrap(prelude).map_err(|_| "shared callback prelude")?;
    let invoke = RustItemMetadata {
        canonical_path: "native::invoke".into(),
        definition_path: None,
        visibility: RustVisibility::Public,
        kind: RustItemKind::Function(RustFunctionSig {
            receiver_contract: None,
            type_params: vec!["F".into()],
            bounds: vec![RustTraitBound {
                self_type: "F".into(),
                path: "core::ops::FnOnce".into(),
                type_arguments: vec!["()".into()],
                associated_type_bindings: vec![RustAssociatedTypeBinding {
                    name: "Output".into(),
                    value_path: "bool".into(),
                }],
            }],
            params: vec![RustParam {
                name: Some("callback".into()),
                type_display: "F".into(),
            }],
            return_type: "bool".into(),
            is_async: false,
            is_unsafe: false,
        }),
    };
    loaves.add_rust_facts(
        &Default::default(),
        BTreeMap::from([
            ("native::invoke".into(), invoke),
            ("native::Tree".into(), tree_metadata()),
        ]),
    );

    // ---- Source checking uses the declared native signatures ----
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = TypeChecker::new();
    checker.set_loaves(Arc::new(loaves));
    if let Err(errors) = checker.check_test_program(&program) {
        checker.errors = errors;
    }
    Ok((program, checker))
}

/// A non-Copy native owner exposes a borrowed view, a shared observation and a consuming method.
fn tree_metadata() -> RustItemMetadata {
    let methods = [
        ("new", None, "native::Tree"),
        ("as_ref", Some("&Self"), "&Self"),
        ("len", Some("&Self"), "usize"),
        ("finish", Some("Self"), "usize"),
    ]
    .into_iter()
    .map(|(name, receiver, result)| RustMethodSig {
        name: name.into(),
        impl_type_params: Vec::new(),
        impl_self_type: Some("native::Tree".into()),
        signature: RustFunctionSig {
            receiver_contract: None,
            type_params: Vec::new(),
            bounds: Vec::new(),
            params: receiver
                .into_iter()
                .map(|ty| RustParam {
                    name: Some("self".into()),
                    type_display: ty.into(),
                })
                .collect(),
            return_type: result.into(),
            is_async: false,
            is_unsafe: false,
        },
    })
    .collect();
    RustItemMetadata {
        canonical_path: "native::Tree".into(),
        definition_path: None,
        visibility: RustVisibility::Public,
        kind: RustItemKind::Type(RustTypeInfo {
            methods,
            ..RustTypeInfo::default()
        }),
    }
}
