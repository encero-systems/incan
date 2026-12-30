//! Checked reflection consumes declaration identities and parameter presentation without changing semantic types.

use super::{ReflectedDocumentation, TypeChecker};
use crate::ast::{Expr, Span, Spanned};
use crate::symbols::ResolvedType;
use crate::typechecker::signature_reflection::ReflectedType;

/// Canonical callable aliases share their declaration and docs while parameter types retain authored aliases.
#[test]
fn reflected_aliases_keep_checked_parameter_names() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
type Count = int

type Positive = int[gt=0]

def counted(value: Count, target: Type[Count], constrained: Positive) -> int:
    """Return the authored count."""
    return value

renamed = alias counted
"#;
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = TypeChecker::new();
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
    let mut signatures = Vec::new();
    for (offset, name) in ["counted", "renamed"].into_iter().enumerate() {
        let expression = Spanned::new(
            Expr::Ident(name.into()),
            Span::new(source.len() + offset, source.len() + offset + 1),
        );
        let receiver = checker.check_expr(&expression);
        let ResolvedType::Function(parameters, _) = &receiver else {
            return Err("missing checked callable".into());
        };
        assert_eq!(parameters.len(), 3);
        assert_eq!(parameters[0].ty, ResolvedType::Int);
        let signature = checker
            .reflected_signature(&expression, &receiver)
            .ok_or("missing reflection")?;
        assert_eq!(signature.name.as_deref(), Some("counted"));
        assert!(signature.identity.is_some());
        assert!(matches!(signature.doc, ReflectedDocumentation::Source(_)));
        assert_eq!(signature.parameters.len(), 3);
        for (parameter, expected) in signature.parameters.iter().zip(["Count", "Type[Count]", "Positive"]) {
            assert_eq!(parameter.ty, ReflectedType::Display(expected.into()));
        }
        signatures.push(signature);
    }
    assert_eq!(signatures[0], signatures[1]);
    check_header_cycle_reflection()?;
    for package in [None, Some("source_docs")] {
        check_imported_source_metadata(package)?;
    }
    check_source_callable_projection_refusals()?;
    Ok(())
}

/// Projection failures stay deferred until reflection, remain isolated by package and module, and disappear only
/// when that exact owner succeeds or dependency selection is replaced, including an empty successful projection.
fn check_source_callable_projection_refusals() -> Result<(), Box<dyn std::error::Error>> {
    use std::sync::Arc;

    let source = "pub def counted(value: int) -> int:\n    return value\n";
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;

    // ---- Capture exact owners before their declarations leave lexical scope ----
    let mut providers = Vec::new();
    for (package, module) in [
        (None, "provider"),
        (Some("source_docs"), "provider"),
        (Some("other_docs"), "provider"),
        (Some("source_docs"), "sibling"),
    ] {
        let mut producer = TypeChecker::new();
        producer.set_current_module_path(Some(vec![module.into()]));
        producer.set_current_package_identity(package.map(str::to_owned));
        producer
            .check_test_program(&program)
            .map_err(|errors| format!("{errors:?}"))?;
        let expression = Spanned::new(Expr::Ident("counted".into()), Span::new(1000, 1001));
        producer.check_expr(&expression);
        let identity = producer
            .type_info
            .resolved_identity(expression.span)
            .cloned()
            .ok_or("missing provider callable identity")?;
        producer.capture_header_source_callables(module, &program);
        let success = producer
            .dependency_source_callable_headers
            .get(module)
            .cloned()
            .ok_or("missing successful header capture")?;
        assert!(success.is_ok());
        // A non-source header binding has no stable source key and cannot supply declaration documentation.
        producer
            .type_info
            .declarations
            .function_bindings_by_span
            .get_mut(&program.declarations[0].span)
            .and_then(|binding| binding.identity.as_mut())
            .ok_or("missing checked source binding")?
            .origin = incan_semantics_core::SymbolOrigin::Builtin;
        producer.capture_header_source_callables(module, &program);
        let refused = producer
            .dependency_source_callable_headers
            .get(module)
            .cloned()
            .ok_or("missing failed header capture")?;
        assert!(refused.is_err());
        assert!(producer.errors.is_empty());
        let interface = producer.seal_current_module_dependency_interface(
            module,
            &program,
            Arc::from(crate::module::exported_symbols(&program)),
            false,
        );
        let mut installed = TypeChecker::new();
        installed.set_current_package_identity(Some("consumer".into()));
        installed.install_dependency_interfaces(&[interface]);
        assert!(installed.errors.is_empty());
        assert!(
            installed
                .dependency_source_callable_refusals
                .contains_key(&identity.origin)
        );
        assert!(installed.refuse_source_callable_metadata(&identity, expression.span));
        providers.push((identity, success, refused));
    }

    // ---- Reflection reports each retained refusal only at its query span ----
    let mut reader = TypeChecker::new();
    let span = Span::new(2000, 2001);
    for (identity, _, refused) in &providers {
        reader.install_captured_source_callables(&identity.origin, refused);
    }
    assert!(reader.errors.is_empty());
    assert_eq!(reader.dependency_source_callable_refusals.len(), providers.len());
    for (identity, _, _) in &providers {
        let expression = Spanned::new(Expr::Ident("counted".into()), span);
        let (canonical, doc, _, _) = reader.reflected_declaration(identity, &expression);
        assert!(canonical.is_none());
        assert_eq!(doc, ReflectedDocumentation::None);
        let error = reader.errors.pop().ok_or("missing reflection diagnostic")?;
        check_source_projection_diagnostic(error, identity, span)?;
    }

    // ---- Populated and empty success, then dependency replacement, clear only their owners ----
    for (index, (identity, success, _)) in providers.iter().enumerate() {
        let empty = Ok(Arc::new(Default::default()));
        reader.install_captured_source_callables(&identity.origin, if index % 2 == 0 { success } else { &empty });
        for (remaining, (other, _, _)) in providers.iter().enumerate() {
            assert_eq!(reader.refuse_source_callable_metadata(other, span), remaining > index);
        }
        reader.errors.clear();
    }
    for (identity, _, refused) in &providers {
        reader.install_captured_source_callables(&identity.origin, refused);
    }
    reader.install_dependency_interfaces(&[]);
    assert!(reader.dependency_source_callable_refusals.is_empty());
    for (identity, _, _) in &providers {
        assert!(!reader.refuse_source_callable_metadata(identity, span));
    }
    assert!(reader.errors.is_empty());
    Ok(())
}

/// A refused reflection names its exact source owner, callable, cause and remedy at the query's source span.
fn check_source_projection_diagnostic(
    error: crate::diagnostics::CompileError,
    identity: &incan_semantics_core::CanonicalSymbolId,
    span: Span,
) -> Result<(), Box<dyn std::error::Error>> {
    use crate::diagnostics::{DiagnosticPhase, code_for_error};

    assert_eq!(code_for_error(&error, DiagnosticPhase::Typecheck), "INCAN-T0001");
    assert_eq!(error.span, span);
    assert!(error.message.contains(&identity.declaration_name));
    assert!(error.message.contains("has no stable declaration identity"));
    assert!(
        error
            .message
            .contains("Fix its dependency declarations and check again")
    );
    match &identity.origin {
        incan_semantics_core::SymbolOrigin::Package { library, module_path } => {
            assert!(error.message.contains(&format!("package '{library}'")));
            assert!(error.message.contains(&format!("module '{}'", module_path.join("."))));
        }
        incan_semantics_core::SymbolOrigin::Module(path) => {
            assert!(error.message.contains(&format!("module '{}'", path.join("."))));
        }
        _ => return Err("source provider has a non-source origin".into()),
    }
    Ok(())
}

/// Fresh and restored row-backed namespaces retain the same checked source metadata through replacement, including in
/// package-scoped projects and libraries: ownership comes from admission, not from the canonical origin's alternative.
fn check_imported_source_metadata(package: Option<&str>) -> Result<(), Box<dyn std::error::Error>> {
    let mut previous = None;
    for prose in ["Original count documentation.", "Revised count documentation."] {
        let provider_source =
            format!("pub def counted(value: int) -> int:\n    \"\"\"{prose}\"\"\"\n    return value\n");
        let provider_tokens = crate::lexer::lex(&provider_source).map_err(|errors| format!("{errors:?}"))?;
        let provider = crate::parser::parse(&provider_tokens).map_err(|errors| format!("{errors:?}"))?;
        let mut producer = TypeChecker::new();
        producer.set_current_module_path(Some(vec!["provider".into()]));
        producer.set_current_package_identity(package.map(str::to_owned));
        producer
            .check_test_program(&provider)
            .map_err(|errors| format!("{errors:?}"))?;
        let expected = producer
            .type_info
            .declarations
            .source_identities
            .values()
            .find(|identity| identity.declaration_name == "counted")
            .ok_or("missing producer identity")?
            .render_compact();
        if let Some(previous) = &previous {
            assert_eq!(previous, &expected);
        }
        previous = Some(expected.clone());
        let expression = Spanned::new(Expr::Ident("counted".into()), Span::new(1000, 1001));
        let receiver = producer.check_expr(&expression);
        let local = producer
            .reflected_signature(&expression, &receiver)
            .ok_or("missing local source signature")?;
        assert_eq!(local.source_read, Some(("provider".into(), "counted".into())));
        assert!(matches!(local.doc, ReflectedDocumentation::Source(_)));
        let retained = crate::typechecker::CheckedNamespaceInterface::from_checked(
            "provider",
            &["provider".into()],
            &provider,
            &producer,
        )?
        .ok_or("missing provider namespace")?;
        let restored = crate::typechecker::CheckedNamespaceInterface::from_wire_value(retained.wire_value()?)?;
        for namespace in [&retained, &restored] {
            let interface = namespace.installable()?;
            let source = "from provider import counted\nrenamed = alias counted\n";
            let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
            let consumer = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
            let empty_tokens = crate::lexer::lex("").map_err(|errors| format!("{errors:?}"))?;
            let empty = crate::parser::parse(&empty_tokens).map_err(|errors| format!("{errors:?}"))?;
            // Every dependency replacement drops the previous namespace's shared reflection handles.
            let mut replaced = TypeChecker::new();
            for standard in [false, true] {
                replaced.install_dependency_interfaces(std::slice::from_ref(&interface));
                assert!(!replaced.dependency_source_callables.is_empty());
                let checked = if standard {
                    replaced.check_standard_package_with_imports_and_exports(&empty, &[], Default::default())
                } else {
                    replaced.check_with_imports_and_exports(&empty, &[], Default::default())
                };
                checked.map_err(|errors| format!("{errors:?}"))?;
                assert!(replaced.dependency_source_callables.is_empty());
            }
            replaced.install_dependency_interfaces(std::slice::from_ref(&interface));
            replaced.install_dependency_interfaces(&[]);
            assert!(replaced.dependency_source_callables.is_empty());
            let mut reader = TypeChecker::new();
            reader.set_current_module_path(Some(vec!["reader".into()]));
            reader.set_current_package_identity(package.map(str::to_owned));
            reader.register_dependency_module_path_segments("provider", vec!["provider".into()]);
            reader.select_dependency_interfaces(vec![interface]);
            reader
                .check_test_program_with_imports(&consumer, &[("provider", &empty)])
                .map_err(|errors| format!("{errors:?}"))?;
            for name in ["counted", "renamed"] {
                let expression = Spanned::new(Expr::Ident(name.into()), Span::new(1000, 1001));
                let receiver = reader.check_expr(&expression);
                let signature = reader
                    .reflected_signature(&expression, &receiver)
                    .ok_or("missing source signature")?;
                assert_eq!(signature.identity.as_deref(), Some(expected.as_str()));
                assert_eq!(signature.source_read, Some(("provider".into(), "counted".into())));
                let ReflectedDocumentation::Published(doc) = signature.doc else {
                    return Err("missing source docs".into());
                };
                assert_eq!(doc.summary.as_deref(), Some(prose));
            }
        }
    }
    Ok(())
}

/// A real two-provider header component supplies reflection without body checking or losing an earlier provider's
/// stable keys when the next provider has overlapping source spans.
fn check_header_cycle_reflection() -> Result<(), Box<dyn std::error::Error>> {
    use std::sync::Arc;

    let sources = [
        ("left", "peer", "value_left", "value_peer", "The left callable."),
        ("peer", "left", "value_peer", "value_left", "The peer callable."),
    ];
    let mut expected = Vec::new();
    let mut programs = Vec::new();
    for (name, peer, callable, imported, doc) in sources {
        let declaration = format!("pub def {callable}(value: int) -> int:\n    \"\"\"{doc}\"\"\"\n    return value\n");
        let source = format!("from {peer} import {imported}\n\n{declaration}");
        let tokens = crate::lexer::lex(&source).map_err(|errors| format!("{errors:?}"))?;
        programs.push(crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?);
        let tokens = crate::lexer::lex(&declaration).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let mut producer = TypeChecker::new();
        producer.set_current_module_path(Some(vec![name.into()]));
        producer
            .check_test_program(&program)
            .map_err(|errors| format!("{errors:?}"))?;
        expected.push(
            producer
                .type_info
                .declarations
                .source_identities
                .values()
                .find(|identity| identity.declaration_name == callable)
                .ok_or("missing standalone source identity")?
                .render_compact(),
        );
    }
    assert_eq!(programs[0].declarations[1].span, programs[1].declarations[1].span);
    let mut builder = TypeChecker::new();
    builder.set_current_module_path(Some(vec!["earlier".into()]));
    let earlier_tokens =
        crate::lexer::lex("pub def earlier() -> int:\n    return 1\n").map_err(|errors| format!("{errors:?}"))?;
    let earlier = crate::parser::parse(&earlier_tokens).map_err(|errors| format!("{errors:?}"))?;
    builder
        .check_test_program(&earlier)
        .map_err(|errors| format!("{errors:?}"))?;
    let prior = builder.type_info.declarations.source_identities.clone();
    let positions = builder.record_positions.source.clone();
    let body_checks = builder.check_work().body_local_checks;
    for (name, _, _, _, _) in sources {
        builder.register_dependency_module_path_segments(name, vec![name.into()]);
    }
    let component = [
        (
            "left",
            &programs[0],
            Arc::from(crate::module::exported_symbols(&programs[0])),
        ),
        (
            "peer",
            &programs[1],
            Arc::from(crate::module::exported_symbols(&programs[1])),
        ),
    ];
    let interfaces = builder.build_dependency_interface_component(
        &component,
        &[("left", &programs[0]), ("peer", &programs[1])],
        true,
    );
    assert_eq!(interfaces.len(), 2);
    assert_eq!(builder.check_work().body_local_checks, body_checks);
    for (canonical, stable) in prior {
        assert_eq!(
            builder.type_info.declarations.source_identities.get(&canonical),
            Some(&stable)
        );
    }
    for (key, canonical) in positions {
        assert_eq!(builder.record_positions.source.get(&key), Some(&canonical));
    }
    let tokens =
        crate::lexer::lex("from left import value_left\nfrom peer import value_peer\nrenamed = alias value_left\n")
            .map_err(|errors| format!("{errors:?}"))?;
    let consumer = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut reader = TypeChecker::new();
    reader.set_current_module_path(Some(vec!["reader".into()]));
    for (name, _, _, _, _) in sources {
        reader.register_dependency_module_path_segments(name, vec![name.into()]);
    }
    reader.select_dependency_interfaces(interfaces);
    reader
        .check_test_program_with_imports(&consumer, &[("left", &programs[0]), ("peer", &programs[1])])
        .map_err(|errors| format!("{errors:?}"))?;
    for (index, (module, _, callable, _, doc)) in sources.into_iter().enumerate() {
        for name in [callable, if index == 0 { "renamed" } else { callable }] {
            let expression = Spanned::new(Expr::Ident(name.into()), Span::new(1000 + index, 1001 + index));
            let receiver = reader.check_expr(&expression);
            let signature = reader
                .reflected_signature(&expression, &receiver)
                .ok_or("missing cycle reflection")?;
            assert_eq!(signature.identity.as_deref(), Some(expected[index].as_str()));
            assert_eq!(signature.source_read, Some((module.into(), callable.into())));
            let ReflectedDocumentation::Published(documentation) = signature.doc else {
                return Err("missing header-owned source documentation".into());
            };
            assert_eq!(documentation.summary.as_deref(), Some(doc));
        }
    }
    reader.install_dependency_interfaces(&[]);
    assert!(reader.dependency_source_callable_headers.is_empty());
    assert!(reader.dependency_source_callable_refusals.is_empty());
    Ok(())
}
