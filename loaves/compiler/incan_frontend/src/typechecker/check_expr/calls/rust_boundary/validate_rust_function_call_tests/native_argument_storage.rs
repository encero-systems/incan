//! Known native storage and metadata-selected shared argument adjustments reach Body IR without hidden copies.

use super::{ResolvedType, RustItemKind, RustItemMetadata, RustTypeInfo, RustVisibility, TypeChecker};
use incan_lang::interop::{RustAssociatedTypeBinding, RustFunctionSig, RustImplTemplate, RustParam};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Retain a concrete payload and a shared owner whose inspected Deref implementation lends that payload.
fn native_facts() -> crate::loaf_index::LoafIndex {
    let owner = RustTypeInfo {
        implemented_traits: vec![
            RustImplTemplate {
                definition: None,
                predicate_evidence: None,
                path: "std::ops::Deref".into(),
                mutable_reference: false,
                self_type: "demo::Owner".into(),
                type_params: Vec::new(),
                const_params: Vec::new(),
                type_arguments: Vec::new(),
                bounds: Vec::new(),
                associated_type_bindings: vec![RustAssociatedTypeBinding {
                    name: "Target".into(),
                    value_path: "demo::Payload".into(),
                }],
            }
            .into(),
        ],
        ..Default::default()
    };
    let mut loaves = crate::loaf_index::LoafIndex::default();
    loaves.add_rust_facts(
        &Default::default(),
        [
            ("demo::Owner", owner),
            ("demo::Payload", RustTypeInfo::default()),
            ("demo::Other", RustTypeInfo::default()),
            ("std::collections::HashMap", RustTypeInfo::default()),
            ("incan_std_primitives::frozen::FrozenBytes", RustTypeInfo::default()),
            (
                incan_semantics_core::RuntimeCarrier::Decimal.path(),
                RustTypeInfo::default(),
            ),
        ]
        .into_iter()
        .map(|(path, info)| {
            (
                path.to_owned(),
                RustItemMetadata {
                    canonical_path: path.into(),
                    definition_path: None,
                    visibility: RustVisibility::Public,
                    kind: RustItemKind::Type(info),
                },
            )
        })
        .collect::<BTreeMap<_, _>>(),
    );
    loaves.add_rust_facts(
        &Default::default(),
        BTreeMap::from([(
            "demo::read".into(),
            RustItemMetadata {
                canonical_path: "demo::read".into(),
                definition_path: None,
                visibility: RustVisibility::Public,
                kind: RustItemKind::Function(RustFunctionSig {
                    receiver_contract: None,
                    type_params: Vec::new(),
                    bounds: Vec::new(),
                    params: vec![RustParam {
                        name: Some("payload".into()),
                        type_display: "&demo::Payload".into(),
                    }],
                    return_type: "()".into(),
                    is_async: false,
                    is_unsafe: false,
                }),
            },
        )]),
    );
    loaves
}

/// A shared Rust parameter records one Deref call and no Clone; an unrelated known parameter remains refused.
pub(super) fn shared_owner_arguments() -> Result<(), Box<dyn std::error::Error>> {
    let mut checker = TypeChecker::new();
    checker.set_loaves(Arc::new(native_facts()));
    let span = crate::ast::Span::new(1, 6);
    let argument = crate::ast::Spanned::new(crate::ast::Expr::Ident("owner".into()), span);
    let owner = ResolvedType::RustPath("demo::Owner".into());
    checker.validate_rust_boundary_value("demo::read", "&demo::Payload", &argument, &owner, false);
    assert!(checker.errors.is_empty(), "{:?}", checker.errors);
    let steps = checker
        .type_info
        .rust
        .argument_adjustments
        .get(&span)
        .ok_or("missing shared owner adjustment")?;
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0].path, "std::ops::Deref::deref");
    assert_eq!(
        steps[0].return_type,
        ResolvedType::Ref(Box::new(ResolvedType::RustPath("demo::Payload".into())))
    );
    assert!(!checker.type_info.rust.arg_coercions.contains_key(&span));
    let unrelated_span = crate::ast::Span::new(20, 25);
    let unrelated = crate::ast::Spanned::new(crate::ast::Expr::Ident("owner".into()), unrelated_span);
    checker.validate_rust_boundary_value("demo::read_other", "&demo::Other", &unrelated, &owner, false);
    assert_eq!(checker.errors.len(), 1, "{:?}", checker.errors);
    assert!(
        !checker
            .type_info
            .rust
            .argument_adjustments
            .contains_key(&unrelated_span)
    );
    shared_owner_plan()?;
    Ok(())
}

/// The ordinary checker, Body IR bridge and native planner carry one borrowed Deref result into a native call.
fn shared_owner_plan() -> Result<(), Box<dyn std::error::Error>> {
    let source = "from rust::demo import Owner, read\n\n\ndef inspect(owner: Owner) -> None:\n    read(owner)\n";
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = TypeChecker::new();
    checker.set_loaves(Arc::new(native_facts()));
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
    let facts = checker.into_type_info();
    let providers = crate::body_ir::ProviderOperationCatalog::new();
    let context = crate::body_ir::BodyIrContext {
        modules: crate::body_ir::ContextModules::default(),
        provider_operations: &providers,
        registry_package: None,
        library_package: None,
        include_inline_tests: false,
        stored_callable_contracts: None,
    };
    let module = crate::body_ir::build_body_ir_module(&program, &[], &facts, &context);
    // As in the driver, each opaque owner belongs to its native namespace, never the source module.
    let mut modules = vec![module];
    for declaration in incan_semantics_core::body_ir::held_rust_items(&modules) {
        let owner = incan_semantics_core::body_ir::native_nominal_module(&declaration.canonical)
            .ok_or("native argument owner has no namespace")?;
        let mut native = incan_semantics_core::body_ir::BodyIrModule::declarations_only(owner);
        native.nominal_declarations.push(declaration);
        modules.push(native);
    }
    let inputs = incan_lowering::SourceInputs {
        sources: std::iter::once(source.to_owned())
            .chain(std::iter::repeat_n(String::new(), modules.len() - 1))
            .collect(),
        files: std::iter::once("shared_owner.incn".to_owned())
            .chain(std::iter::repeat_n(String::new(), modules.len() - 1))
            .collect(),
        ..Default::default()
    };
    let result = incan_lowering::unit_plan(
        &modules,
        &inputs,
        0,
        "library",
        &mut Vec::new(),
        &mut incan_lowering::PlanAdmissions::default(),
    )?;
    let incan_lowering::UnitPlanning::Complete(Some(plan)) = result else {
        return Err("shared argument did not produce a native plan".into());
    };
    let paths = plan.externals.iter().map(|call| call.path.as_str()).collect::<Vec<_>>();
    assert!(paths.contains(&"std::ops::Deref::deref"), "{paths:?}");
    assert!(paths.contains(&"demo::read"), "{paths:?}");
    assert!(!paths.iter().any(|path| path.contains("clone")), "{paths:?}");
    Ok(())
}

/// Known native boundaries reject runtime bytes at frozen storage with a remedy, retain an uninspected path's
/// policy, and share the decimal carrier without erasing source precision and scale constraints.
pub(super) fn known_native_parameters() -> Result<(), Box<dyn std::error::Error>> {
    let source = "from rust::incan_std_primitives::frozen import FrozenBytes as RuntimeFrozenBytes\n\n\ndef copy(value: RuntimeFrozenBytes) -> None:\n    pass\n\n\ndef anchor(stored: Borrowed[bytes]) -> None:\n    copy(stored)\n";
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = TypeChecker::new();
    checker.set_loaves(Arc::new(native_facts()));
    let errors = checker
        .check_test_program(&program)
        .err()
        .ok_or("accepted runtime bytes as native frozen storage")?;
    assert_eq!(errors.len(), 1, "{errors:?}");
    let error = &errors[0];
    assert!(error.message.contains("copy"), "{error:?}");
    assert!(error.message.contains("Borrowed[Bytes]"), "{error:?}");
    assert!(!error.hints().is_empty(), "{error:?}");
    assert!(checker.types_compatible(
        &ResolvedType::FrozenBytes,
        &ResolvedType::RustPath("incan_std_primitives::frozen::FrozenBytes".into())
    ));
    assert!(checker.types_compatible(
        &ResolvedType::Int,
        &ResolvedType::RustPath("uninspected::Opaque".into())
    ));
    let value = "pub::provider::values::Value";
    let dictionary = ResolvedType::Generic(
        "Dict".into(),
        vec![ResolvedType::Bytes, ResolvedType::Named(value.into())],
    );
    let native_dictionary = ResolvedType::RustPath(format!("std::collections::HashMap<Vec<u8>, {value}>"));
    assert!(checker.types_compatible(&dictionary, &native_dictionary));
    let native_decimal = incan_semantics_core::RuntimeCarrier::Decimal.path();
    for (precision, scale) in [(38, 0), (12, 2)] {
        let decimal = ResolvedType::Generic(
            "decimal".into(),
            vec![
                ResolvedType::TypeVar(precision.to_string()),
                ResolvedType::TypeVar(scale.to_string()),
            ],
        );
        assert_eq!(
            crate::symbols::render_resolved_type_as_rust_arg(&decimal),
            native_decimal
        );
        assert!(checker.types_compatible(&decimal, &ResolvedType::RustPath(native_decimal.into())));
    }
    let narrow = ResolvedType::Generic(
        "decimal".into(),
        vec![ResolvedType::TypeVar("5".into()), ResolvedType::TypeVar("0".into())],
    );
    let scaled = ResolvedType::Generic(
        "decimal".into(),
        vec![ResolvedType::TypeVar("12".into()), ResolvedType::TypeVar("2".into())],
    );
    assert!(!checker.types_compatible(&scaled, &narrow));
    Ok(())
}
