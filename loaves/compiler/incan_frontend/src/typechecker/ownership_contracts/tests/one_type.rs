//! RFC 164 one type: a `Borrowed[T]` or `BorrowedMut[T]` contract presents the value type `T` to every caller, on
//! every dependency route, exactly as a caller in the declaring module sees it.

use super::{
    CallableSource, CanonicalSymbolId, Expr, InputCall, InputCallKind, InputFlow, ResolvedType, Span, TypeChecker,
    checked, flow, source,
};
use std::sync::Arc;

use crate::loaf_index::LoafIndex;

/// Parse one module's source.
pub(super) fn parsed(source: &str) -> Result<crate::ast::Program, Box<dyn std::error::Error>> {
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    Ok(crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?)
}

/// Check `consumer` against the provider module `views` on both dependency routes: collection of the provider's
/// source, and the interface the provider's own checker seals. Returns each route's diagnostics.
fn consumer_errors(
    provider: &str,
    consumer: &str,
) -> Result<Vec<(&'static str, Vec<crate::diagnostics::CompileError>)>, Box<dyn std::error::Error>> {
    Ok(consumer_checkers(provider, consumer)?
        .into_iter()
        .map(|(route, checker)| (route, checker.errors))
        .collect())
}

/// Check both authentic dependency routes while retaining their complete source-flow facts for ownership tests.
pub(in crate::typechecker) fn consumer_checkers(
    provider: &str,
    consumer: &str,
) -> Result<Vec<(&'static str, TypeChecker)>, Box<dyn std::error::Error>> {
    consumer_checkers_with_facts(
        provider,
        consumer,
        [LoafIndex::default().into(), LoafIndex::default().into()],
    )
}

/// Check both dependency routes with the Rust facts of each route's modules: `collected` for the consumer that collects
/// the provider from source, and `declaring` for the provider that seals its interface. The consumer of a sealed
/// interface gets no facts, so it can only answer from the interface.
pub(in crate::typechecker) fn consumer_checkers_with_facts(
    provider: &str,
    consumer: &str,
    [collected, declaring]: [Arc<LoafIndex>; 2],
) -> Result<Vec<(&'static str, TypeChecker)>, Box<dyn std::error::Error>> {
    checkers(
        provider,
        consumer,
        None,
        vec!["views".to_string()],
        [collected, declaring],
    )
}

/// Check both dependency routes inside one real package, so imported sibling-module identities remain Package.
pub(super) fn package_consumer_checkers(
    provider: &str,
    consumer: &str,
) -> Result<Vec<(&'static str, TypeChecker)>, Box<dyn std::error::Error>> {
    consumer_checkers_with_package_path(provider, consumer, Some("fixture_records"), vec!["views".to_string()])
}

/// Check both dependency routes while assigning the provider its exact package module identity.
fn consumer_checkers_with_package_path(
    provider: &str,
    consumer: &str,
    package: Option<&str>,
    path: Vec<String>,
) -> Result<Vec<(&'static str, TypeChecker)>, Box<dyn std::error::Error>> {
    checkers(
        provider,
        consumer,
        package,
        path,
        [LoafIndex::default().into(), LoafIndex::default().into()],
    )
}

/// Check the consumer against the provider's source and against its sealed interface.
fn checkers(
    provider: &str,
    consumer: &str,
    package: Option<&str>,
    path: Vec<String>,
    [collected_facts, declaring_facts]: [Arc<LoafIndex>; 2],
) -> Result<Vec<(&'static str, TypeChecker)>, Box<dyn std::error::Error>> {
    let provider_program = parsed(provider)?;
    let consumer_program = parsed(consumer)?;
    let dependencies = [("views", &provider_program)];
    let mut collected = TypeChecker::default();
    collected.set_loaves(collected_facts);
    collected.set_current_package_identity(package.map(str::to_owned));
    collected.register_dependency_module_path_segments("views", path.clone());
    if let Err(errors) = collected.check_test_program_with_imports(&consumer_program, &dependencies) {
        collected.errors = errors;
    }
    let mut builder = TypeChecker::default();
    builder.set_loaves(declaring_facts);
    builder.set_current_package_identity(package.map(str::to_owned));
    builder.set_current_module_path(Some(path.clone()));
    builder
        .check_test_program(&provider_program)
        .map_err(|errors| format!("provider: {errors:?}"))?;
    let exports = Arc::from(crate::module::exported_symbols(&provider_program));
    let interface = builder.seal_current_module_dependency_interface("views", &provider_program, exports, true);
    let mut sealed = TypeChecker::default();
    sealed.set_current_package_identity(package.map(str::to_owned));
    sealed.register_dependency_module_path_segments("views", path);
    sealed.select_dependency_interfaces(vec![interface]);
    if let Err(errors) = sealed.check_test_program_with_imports(&consumer_program, &dependencies) {
        sealed.errors = errors;
    }
    Ok(vec![("collected", collected), ("sealed", sealed)])
}

/// The standard path method keeps its canonical identity. Ordinary methods with closed result types can also
/// return storage for a later invocation, including through either imported declaration route.
#[test]
fn path_and_source_method_results_supply_temporary_receivers() -> Result<(), Box<dyn std::error::Error>> {
    let path_module = vec!["fs".to_string(), "path".to_string()];
    let provider = "pub type Path = newtype str:\n    pub def joinpath(self, segment: str) -> Path:\n        return Path(self.0 + segment)\n";
    let consumer = "from views import Path\n\ndef owned_child(root: Borrowed[Path]) -> Owned[Path]:\n    return root.joinpath(\"/\").joinpath(\"owned\")\n";
    let receiver_spans = joinpath_receiver_spans(consumer)?;
    for (route, checker) in
        consumer_checkers_with_package_path(provider, consumer, Some("std/system"), path_module.clone())?
    {
        let (owner, flow) = checker
            .type_info
            .protocols
            .explicit_input_flow
            .iter()
            .find(|(owner, _)| owner.declaration_name == "owned_child")
            .ok_or_else(|| format!("{route}: missing owned_child flow"))?;
        let calls = checker
            .type_info
            .protocols
            .explicit_input_calls
            .iter()
            .filter(|(_, call)| call.callee.declaration_name == "joinpath" && call.owner.as_ref() == Some(owner))
            .collect::<Vec<_>>();
        assert_eq!(calls.len(), 2, "{route}");
        for (span, call) in &calls {
            let span = **span;
            let receiver_span = receiver_spans
                .iter()
                .find_map(|(call_span, receiver_span)| (*call_span == span).then_some(*receiver_span))
                .ok_or_else(|| format!("{route}: joinpath call lost its source receiver"))?;
            assert_canonical_joinpath_selection(route, &checker, span, call)?;
            assert_joinpath_identities_agree(route, &checker, span, receiver_span)?;
        }
        let InputFlow::Checked { graph, .. } = flow else {
            return Err(format!("{route}: canonical Path.joinpath was refused: {flow:?}").into());
        };
        for (span, _) in calls {
            assert!(
                graph.invocations.contains_key(span),
                "{route}: missing joinpath invocation"
            );
        }
        assert!(checker.errors.is_empty(), "{route}: {:?}", checker.errors);
    }
    assert_ordinary_joinpath_temporaries(provider, consumer, path_module)
}

/// The two `joinpath` calls of `owned_child`'s return, each paired with its receiver's span: the outer call's
/// receiver is the inner call, whose receiver is the borrowed root.
fn joinpath_receiver_spans(consumer: &str) -> Result<[(Span, Span); 2], Box<dyn std::error::Error>> {
    let consumer_program = parsed(consumer)?;
    let returned = consumer_program
        .declarations
        .iter()
        .find_map(|declaration| match &declaration.node {
            crate::ast::Declaration::Function(function) if function.name == "owned_child" => function.body.first(),
            _ => None,
        })
        .and_then(|statement| match &statement.node {
            crate::ast::Statement::Return(Some(returned)) => Some(returned),
            _ => None,
        })
        .ok_or("missing owned_child return")?;
    let Expr::MethodCall(outer_receiver, _, _, _) = &returned.node else {
        return Err("owned_child outer return is not a method call".into());
    };
    let Expr::MethodCall(inner_receiver, _, _, _) = &outer_receiver.node else {
        return Err("owned_child inner return is not a method call".into());
    };
    let receiver_spans = [
        (outer_receiver.span, inner_receiver.span),
        (returned.span, outer_receiver.span),
    ];
    Ok(receiver_spans)
}

/// The checker selected the canonical package `Path.joinpath` method at `span` as an ordinary immutable-receiver call
/// with its one plain `str` parameter, not a builtin method.
fn assert_canonical_joinpath_selection(
    route: &str,
    checker: &TypeChecker,
    span: Span,
    call: &InputCall,
) -> Result<(), Box<dyn std::error::Error>> {
    assert!(
        matches!(&call.callee.origin,
            incan_semantics_core::SymbolOrigin::Package { library, module_path }
                if library == "std/system"
                    && module_path.iter().map(String::as_str).eq(["fs", "path"])),
        "{route}: {:?}",
        call.callee
    );
    assert_eq!(call.kind, InputCallKind::Ordinary, "{route}");
    assert_eq!(call.receiver, Some(crate::ast::Receiver::Immutable), "{route}");
    assert_eq!(
        call.callee.namespace,
        incan_semantics_core::SymbolNamespace::Member,
        "{route}: callee namespace"
    );
    assert_eq!(
        call.callee.kind,
        incan_semantics_core::SemanticSourceTargetKind::Method,
        "{route}: callee kind"
    );
    assert_eq!(
        checker.type_info.resolved_builtin_method_call(span),
        None,
        "{route}: builtin method selection"
    );
    assert_eq!(checker.type_info.resolved_identity(span), Some(&call.callee), "{route}");
    assert_eq!(
        checker.type_info.call_site_callable_params(span),
        Some(call.parameters.as_slice()),
        "{route}"
    );
    let [parameter] = call.parameters.as_slice() else {
        return Err(format!("{route}: joinpath retained {} parameters", call.parameters.len()).into());
    };
    assert_eq!(parameter.kind, crate::ast::ParamKind::Normal, "{route}: parameter kind");
    assert!(!parameter.is_mut, "{route}: mutable parameter");
    assert_eq!(parameter.ty, ResolvedType::Str, "{route}: parameter type");
    Ok(())
}

/// The `joinpath` result at `span` and its receiver carry the same canonical package `Path` identity once their
/// ownership wrappers and the receiver's reference are normalized, and the result holds no borrow or native loan.
fn assert_joinpath_identities_agree(
    route: &str,
    checker: &TypeChecker,
    span: Span,
    receiver_span: Span,
) -> Result<(), Box<dyn std::error::Error>> {
    let result_type = checker
        .type_info
        .expr_type(span)
        .ok_or_else(|| format!("{route}: joinpath result lost its checked type"))?;
    let mut result_path = Vec::new();
    let result_value_type = checker
        .explicit_ownership_value_type(result_type)
        .map(|value| {
            result_path.push(0);
            value
        })
        .unwrap_or_else(|| result_type.clone());
    let ResolvedType::Named(_) = result_value_type else {
        return Err(format!("{route}: joinpath result lost its Path type: {result_type:?}").into());
    };
    let result_identity = checker
        .type_info
        .expressions
        .expression_type_identities
        .get(&span)
        .and_then(|identities| identities.get(&result_path))
        .ok_or_else(|| format!("{route}: joinpath result lost its expression nominal identity"))?;
    assert_eq!(result_identity.declaration_name, "Path", "{route}");
    assert_eq!(
        result_identity.namespace,
        incan_semantics_core::SymbolNamespace::OrdinaryLexical,
        "{route}: result namespace"
    );
    assert_eq!(
        result_identity.kind,
        incan_semantics_core::SemanticSourceTargetKind::Newtype,
        "{route}"
    );
    assert!(
        matches!(&result_identity.origin,
            incan_semantics_core::SymbolOrigin::Package { library, module_path }
                if library == "std/system"
                    && module_path.iter().map(String::as_str).eq(["fs", "path"])),
        "{route}: {result_identity:?}"
    );
    let receiver_type = checker
        .type_info
        .expr_type(receiver_span)
        .ok_or_else(|| format!("{route}: joinpath receiver lost its checked type"))?;
    let mut receiver_path = Vec::new();
    let receiver_value_type = checker
        .explicit_ownership_value_type(receiver_type)
        .map(|value| {
            receiver_path.push(0);
            value
        })
        .unwrap_or_else(|| receiver_type.clone());
    let receiver_value_type = match receiver_value_type {
        ResolvedType::Ref(inner) => {
            receiver_path.push(0);
            *inner
        }
        other => other,
    };
    let ResolvedType::Named(_) = receiver_value_type else {
        return Err(format!(
            "{route}: joinpath receiver is not canonical Path after value normalization: {receiver_type:?}"
        )
        .into());
    };
    let receiver_identity = checker
        .type_info
        .expressions
        .expression_type_identities
        .get(&receiver_span)
        .and_then(|identities| identities.get(&receiver_path))
        .ok_or_else(|| format!("{route}: joinpath receiver lost its expression nominal identity"))?;
    assert_eq!(receiver_identity, result_identity, "{route}: receiver/result identity");
    assert!(
        !checker.type_holds_borrow(checker.type_info.expr_type(span).ok_or("missing result")?),
        "{route}"
    );
    assert!(
        !checker.type_holds_native_loan(checker.type_info.expr_type(span).ok_or("missing result")?),
        "{route}"
    );
    Ok(())
}

/// Check ordinary temporary receivers across package, owner and result type changes.
fn assert_ordinary_joinpath_temporaries(
    provider: &str,
    consumer: &str,
    path_module: Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let wrong_package =
        consumer_checkers_with_package_path(provider, consumer, Some("lookalike_system"), path_module.clone())?;
    for (route, checker) in wrong_package {
        assert_joinpath_temporary(route, &checker)?;
    }

    let other_provider = "pub type Other = newtype str:\n    pub def joinpath(self, segment: str) -> Other:\n        return Other(self.0 + segment)\n";
    let other_consumer = "from views import Other\n\ndef owned_child(root: Borrowed[Other]) -> Owned[Other]:\n    return root.joinpath(\"/\").joinpath(\"owned\")\n";
    for (route, checker) in
        consumer_checkers_with_package_path(other_provider, other_consumer, Some("std/system"), path_module.clone())?
    {
        assert_joinpath_temporary(route, &checker)?;
    }

    let changed_result_provider = "pub type Branch = newtype str:\n    pub def joinpath(self, segment: str) -> Branch:\n        return Branch(self.0 + segment)\n\npub type Path = newtype str:\n    pub def joinpath(self, segment: str) -> Branch:\n        return Branch(self.0 + segment)\n";
    let changed_result_consumer = "from views import Branch, Path\n\ndef owned_child(root: Borrowed[Path]) -> Owned[Branch]:\n    return root.joinpath(\"/\").joinpath(\"owned\")\n";
    for (route, checker) in consumer_checkers_with_package_path(
        changed_result_provider,
        changed_result_consumer,
        Some("std/system"),
        path_module,
    )? {
        assert_joinpath_temporary(route, &checker)?;
    }
    Ok(())
}

/// A canonical Path remains authenticated after its fresh result is stored and through every wrapped-slot shape used
/// by the standard filesystem contract. The `.0` fact deliberately remains the canonical Newtype owner required by
/// Body IR; source-flow construction must accept that exact owner without treating arbitrary method results as fresh.
#[test]
fn standard_path_wrapped_slot_survives_the_complete_value_lifecycle() -> Result<(), Box<dyn std::error::Error>> {
    let provider = "pub type Path = newtype str:\n    pub def joinpath(self, segment: str) -> Path:\n        return Path(self.0 + segment)\n\n    pub def parent(self) -> Path:\n        return Path(self.0)\n";
    let consumer = "from views import Path\n\ndef owned_child(root: Borrowed[Path]) -> Owned[Path]:\n    return root.joinpath(\"owned\")\n\ndef stored_path(seed: Owned[int]) -> str:\n    config = Path(\"config\").joinpath(\"app.toml\")\n    return config.0\n\ndef parent_path(seed: Owned[int]) -> str:\n    config = Path(\"config\").joinpath(\"app.toml\")\n    return config.parent().0\n\ndef direct_join(seed: Owned[int]) -> str:\n    return Path(\"config\").joinpath(\"log.txt\").0\n\ndef chained_join(seed: Owned[int]) -> str:\n    return Path(\"project\").joinpath(\"src\").joinpath(\"main.incn\").0\n\ndef helper_result(seed: Owned[int]) -> str:\n    return owned_child(Path(\"config\")).0\n";
    let program = parsed(consumer)?;
    let expected = [
        ("stored_path", "config.0", flow::ValueUseKind::Read),
        ("parent_path", "config.parent().0", flow::ValueUseKind::CallResult),
        (
            "direct_join",
            "Path(\"config\").joinpath(\"log.txt\").0",
            flow::ValueUseKind::CallResult,
        ),
        (
            "chained_join",
            "Path(\"project\").joinpath(\"src\").joinpath(\"main.incn\").0",
            flow::ValueUseKind::CallResult,
        ),
        (
            "helper_result",
            "owned_child(Path(\"config\")).0",
            flow::ValueUseKind::CallResult,
        ),
    ];
    for (route, mut checker) in consumer_checkers_with_package_path(
        provider,
        consumer,
        Some("std/system"),
        vec!["fs".to_string(), "path".to_string()],
    )? {
        assert_no_lifecycle_refusals(route, &checker, &expected)?;
        let mut stored_authority = None;
        for &(callable, source, kind) in &expected {
            let (owner, flow) = checker
                .type_info
                .protocols
                .explicit_input_flow
                .iter()
                .find(|(owner, _)| owner.declaration_name == callable)
                .ok_or_else(|| format!("{route}: missing {callable} checked flow"))?;
            let InputFlow::Checked { graph, .. } = flow else {
                return Err(format!("{route}: {callable} changed after refusal census: {flow:?}").into());
            };
            let span = if kind == flow::ValueUseKind::Read {
                graph.nodes.iter().find_map(|node| {
                    (consumer.get(node.span.start..node.span.end) == Some(source)
                        && matches!(&node.event, flow::Event::Access { place, access: flow::Access::Read, .. }
                            if matches!(place.projection.last(), Some(flow::Projection::Field(_)))))
                    .then_some(node.span)
                })
            } else {
                graph.value_uses.iter().find_map(|(span, value_use)| {
                    (value_use.kind == kind && consumer.get(span.start..span.end) == Some(source)).then_some(*span)
                })
            }
            .ok_or_else(|| format!("{route}: {source} lacks its checked {kind:?} evidence"))?;
            let identity = checker
                .type_info
                .resolved_identity(span)
                .ok_or_else(|| format!("{route}: {source} lost its wrapped-slot identity"))?;
            assert_eq!(
                identity.namespace,
                incan_semantics_core::SymbolNamespace::OrdinaryLexical,
                "{route}"
            );
            assert_eq!(
                identity.kind,
                incan_semantics_core::SemanticSourceTargetKind::Newtype,
                "{route}"
            );
            assert_eq!(identity.declaration_name, "Path", "{route}");
            assert!(
                matches!(&identity.origin,
                    incan_semantics_core::SymbolOrigin::Package { library, module_path }
                        if library == "std/system"
                            && module_path.iter().map(String::as_str).eq(["fs", "path"])),
                "{route}: {identity:?}"
            );
            if callable == "stored_path" {
                stored_authority = Some((owner.clone(), span));
            }
        }
        assert!(checker.errors.is_empty(), "{route}: {:?}", checker.errors);

        let (owner, stored_span) =
            stored_authority.ok_or_else(|| format!("{route}: stored projection authority is absent"))?;
        assert_tampered_stored_identity_is_refused(route, &mut checker, &program, consumer, &owner, stored_span)?;
    }
    Ok(())
}

/// Every wrapped-slot callable of the Path lifecycle has a checked source flow on this route; all refusals are
/// reported together.
fn assert_no_lifecycle_refusals(
    route: &str,
    checker: &TypeChecker,
    expected: &[(&str, &str, flow::ValueUseKind)],
) -> Result<(), Box<dyn std::error::Error>> {
    let mut failures = Vec::new();
    for &(callable, source, _) in expected {
        let state = checker
            .type_info
            .protocols
            .explicit_input_flow
            .iter()
            .find(|(owner, _)| owner.declaration_name == callable)
            .map(|(_, state)| state)
            .ok_or_else(|| format!("{route}: missing {callable} flow"))?;
        if let InputFlow::Unavailable(unavailable) = state {
            failures.push(format!("{callable} ({source}): {}", unavailable.reason));
        }
    }
    if !failures.is_empty() {
        return Err(format!("{route}: complete Path lifecycle refusals: {}", failures.join("; ")).into());
    }
    Ok(())
}

/// Retyping the stored projection's identity as a function withdraws its source-flow authority: rebuilding
/// `stored_path` refuses the `config.0` field read.
fn assert_tampered_stored_identity_is_refused(
    route: &str,
    checker: &mut TypeChecker,
    program: &crate::ast::Program,
    consumer: &str,
    owner: &CanonicalSymbolId,
    stored_span: Span,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut tampered = checker
        .type_info
        .resolved_identity(stored_span)
        .cloned()
        .ok_or_else(|| format!("{route}: stored projection identity is absent"))?;
    tampered.kind = incan_semantics_core::SemanticSourceTargetKind::Function;
    checker.type_info.record_resolved_identity(stored_span, tampered);
    let declaration = program
        .declarations
        .iter()
        .find(|declaration| {
            matches!(&declaration.node, crate::ast::Declaration::Function(function) if function.name == "stored_path")
        })
        .ok_or("missing stored_path declaration")?;
    let crate::ast::Declaration::Function(function) = &declaration.node else {
        return Err("stored_path is not a function".into());
    };
    let Err(unavailable) = source::build(checker, CallableSource::Function(function), declaration.span, owner) else {
        return Err(format!("{route}: accepted a tampered wrapped-slot identity").into());
    };
    assert_eq!(unavailable.reason, "field lacks a checked stored identity", "{route}");
    assert_eq!(
        consumer.get(unavailable.span.start..unavailable.span.end),
        Some("config.0"),
        "{route}"
    );
    Ok(())
}

/// Confirm that a closed method result supplies its own temporary loan without retaining a receiver dependency.
fn assert_joinpath_temporary(route: &str, checker: &TypeChecker) -> Result<(), Box<dyn std::error::Error>> {
    assert!(checker.errors.is_empty(), "{route}: {:?}", checker.errors);
    let state = checker
        .type_info
        .protocols
        .explicit_input_flow
        .iter()
        .find(|(owner, _)| owner.declaration_name == "owned_child")
        .map(|(_, state)| state)
        .ok_or_else(|| format!("{route}: missing owned_child flow"))?;
    let InputFlow::Checked { graph, .. } = state else {
        return Err(format!("{route}: owned_child was refused: {state:?}").into());
    };
    assert_eq!(graph.invocations.len(), 2, "{route}");
    assert!(
        graph.invocations.values().any(|invocation| {
            invocation.receiver_dependencies.is_empty()
                && invocation
                    .receiver
                    .is_some_and(|loan| matches!(graph.loans[loan.0].source.root, flow::Root::Temporary { .. }))
        }),
        "{route}: missing independent temporary receiver"
    );
    Ok(())
}

/// A fresh imported `Result` call may feed the compiler-selected `Result.map_err` combinator. The inner Package
/// function keeps its ordinary call fact; the builtin combinator publishes a call fact authenticated by its typed
/// operation, Member identity, callback signature and result. Same-spelled source methods and returned-view receivers
/// retain their separate ownership checks.
#[test]
fn builtin_result_map_err_keeps_fresh_and_stored_result_contracts() -> Result<(), Box<dyn std::error::Error>> {
    let provider = "pub def encode(value: int) -> Result[int, str]:\n    return Ok(value)\n";
    let consumer = "from views import encode\n\ndef use(value: Borrowed[int], proof: Owned[int] = 0) -> Result[int, int]:\n    return encode(value).map_err((_) => 1)\n";
    for (route, checker) in package_consumer_checkers(provider, consumer)? {
        assert_selected_map_err_call(route, &checker)?;
    }

    let method_provider = "pub class Encoder:\n    pub def encode(self) -> Result[int, str]:\n        return Ok(1)\n";
    assert_direct_method_result_map_err(method_provider)?;

    let stored_method_consumer = "from views import Encoder\n\ndef use_method(seed: Owned[int]) -> Result[int, int]:\n    encoder = Encoder()\n    result = encoder.encode()\n    return result.map_err((_) => 1)\n";
    for (route, checker) in package_consumer_checkers(method_provider, stored_method_consumer)? {
        let state = checker
            .type_info
            .protocols
            .explicit_input_flow
            .iter()
            .find(|(owner, _)| owner.declaration_name == "use_method")
            .map(|(_, state)| state)
            .ok_or_else(|| format!("{route}: missing stored method Result flow"))?;
        assert!(checker.errors.is_empty(), "{route}: {:?}", checker.errors);
        assert!(
            matches!(state, InputFlow::Checked { .. }),
            "{route}: stored Result read was refused"
        );
    }

    assert_user_map_err_is_refused()?;

    assert_returned_view_map_err_is_refused()?;
    Ok(())
}

/// The imported `encode` call keeps its ordinary Package function fact, and the compiler-selected `Result.map_err`
/// over its fresh result publishes a builtin Member call fact with its typed callback signature and result.
fn assert_selected_map_err_call(route: &str, checker: &TypeChecker) -> Result<(), Box<dyn std::error::Error>> {
    let (owner, flow) = checker
        .type_info
        .protocols
        .explicit_input_flow
        .iter()
        .find(|(owner, _)| owner.declaration_name == "use")
        .ok_or_else(|| format!("{route}: missing use flow"))?;
    let inner_span = checker
        .type_info
        .protocols
        .explicit_input_calls
        .iter()
        .find(|(_, call)| call.callee.declaration_name == "encode" && call.owner.as_ref() == Some(owner))
        .map(|(span, _)| *span)
        .ok_or_else(|| format!("{route}: missing imported encode call"))?;
    let inner = &checker.type_info.protocols.explicit_input_calls[&inner_span];
    assert!(
        matches!(
            &inner.callee.origin,
            incan_semantics_core::SymbolOrigin::Package { library, module_path }
                if library == "fixture_records" && module_path.iter().map(String::as_str).eq(["views"])
        ),
        "{route}: imported call lost Package origin: {:?}",
        inner.callee
    );
    assert_eq!(
        inner.callee.kind,
        incan_semantics_core::SemanticSourceTargetKind::Function,
        "{route}"
    );
    assert_eq!(inner.parameters.len(), 1, "{route}");
    assert_eq!(inner.parameters[0].ty, crate::symbols::ResolvedType::Int, "{route}");

    let outer_span = checker
        .type_info
        .calls
        .resolved_builtin_method_calls
        .iter()
        .find(|(_, operation)| {
            **operation
                == incan_lang::lang::builtins::BuiltinMethodId::Result(
                    incan_lang::lang::surface::result_methods::ResultMethodId::MapErr,
                )
        })
        .map(|(span, _)| *span)
        .ok_or_else(|| format!("{route}: missing selected Result.map_err operation"))?;
    let outer_identity = checker
        .type_info
        .resolved_identity(outer_span)
        .ok_or_else(|| format!("{route}: Result.map_err lost its builtin identity"))?;
    assert_eq!(
        outer_identity.namespace,
        incan_semantics_core::SymbolNamespace::Member,
        "{route}"
    );
    assert_eq!(
        outer_identity.origin,
        incan_semantics_core::SymbolOrigin::Builtin,
        "{route}"
    );
    assert_eq!(outer_identity.declaration_name, "Result.map_err", "{route}");
    assert_eq!(
        outer_identity.kind,
        incan_semantics_core::SemanticSourceTargetKind::Method,
        "{route}"
    );
    assert_ne!(outer_span, inner_span, "{route}");
    let outer = checker
        .type_info
        .protocols
        .explicit_input_calls
        .get(&outer_span)
        .ok_or_else(|| format!("{route}: selected Result.map_err has no InputCall"))?;
    assert_eq!(outer.owner.as_ref(), Some(owner), "{route}");
    assert_eq!(&outer.callee, outer_identity, "{route}");
    assert_eq!(outer.receiver, Some(crate::ast::Receiver::Immutable), "{route}");
    let [callback] = outer.parameters.as_slice() else {
        return Err(format!("{route}: Result.map_err retained the wrong callback arity").into());
    };
    let crate::symbols::ResolvedType::Function(callback_parameters, callback_result) = &callback.ty else {
        return Err(format!("{route}: Result.map_err callback is not a checked function").into());
    };
    assert_eq!(callback_parameters.len(), 1, "{route}");
    assert_eq!(callback_parameters[0].ty, crate::symbols::ResolvedType::Str, "{route}");
    assert_eq!(callback_result.as_ref(), &crate::symbols::ResolvedType::Int, "{route}");
    assert_eq!(
        checker.type_info.expr_type(outer_span),
        Some(&crate::symbols::ResolvedType::Generic(
            "Result".into(),
            vec![crate::symbols::ResolvedType::Int, crate::symbols::ResolvedType::Int],
        )),
        "{route}"
    );
    assert!(matches!(flow, InputFlow::Checked { .. }), "{route}: {flow:?}");
    assert!(checker.errors.is_empty(), "{route}: {:?}", checker.errors);
    Ok(())
}

/// A method call's fresh `Result` feeding `map_err` keeps its checked flow with a shared receiver loan, and a copied
/// flow whose receiver loan is moved onto the producer's span is refused on replay.
fn assert_direct_method_result_map_err(method_provider: &str) -> Result<(), Box<dyn std::error::Error>> {
    let method_consumer = "from views import Encoder\n\ndef use_method(seed: Owned[int]) -> Result[int, int]:\n    encoder = Encoder()\n    return encoder.encode().map_err((_) => 1)\n";
    let method_program = parsed(method_consumer)?;
    let method_function = method_program
        .declarations
        .iter()
        .find_map(|declaration| match &declaration.node {
            crate::ast::Declaration::Function(function) if function.name == "use_method" => Some(function),
            _ => None,
        })
        .ok_or("missing use_method function")?;
    for (route, checker) in package_consumer_checkers(method_provider, method_consumer)? {
        let (owner, flow) = checker
            .type_info
            .protocols
            .explicit_input_flow
            .iter()
            .find(|(owner, _)| owner.declaration_name == "use_method")
            .ok_or_else(|| format!("{route}: missing use_method flow"))?;
        let InputFlow::Checked { graph, .. } = flow else {
            return Err(format!("{route}: direct method Result did not retain checked flow: {flow:?}").into());
        };
        let (inner_span, inner) = checker
            .type_info
            .protocols
            .explicit_input_calls
            .iter()
            .find(|(_, call)| call.callee.declaration_name == "encode" && call.owner.as_ref() == Some(owner))
            .ok_or_else(|| format!("{route}: missing imported method producer"))?;
        assert_eq!(inner.kind, InputCallKind::Ordinary, "{route}");
        assert_eq!(inner.receiver, Some(crate::ast::Receiver::Immutable), "{route}");
        assert_eq!(
            inner.callee.kind,
            incan_semantics_core::SemanticSourceTargetKind::Method,
            "{route}"
        );
        let invocation = graph
            .invocations
            .get(inner_span)
            .ok_or_else(|| format!("{route}: method producer lost its invocation"))?;
        let receiver = invocation
            .receiver
            .ok_or_else(|| format!("{route}: method producer lost its receiver loan"))?;
        let loan = graph
            .loans
            .get(receiver.0)
            .ok_or_else(|| format!("{route}: method producer receiver loan is outside the graph"))?;
        assert_eq!(loan.kind, super::super::flow::LoanKind::Shared, "{route}");
        assert!(!loan.writable, "{route}");
        assert!(checker.errors.is_empty(), "{route}: {:?}", checker.errors);

        let mut corrupted = checker.type_info.clone();
        let InputFlow::Checked { graph, .. } = corrupted
            .protocols
            .explicit_input_flow
            .get_mut(owner)
            .ok_or_else(|| format!("{route}: missing copied method flow"))?
        else {
            return Err(format!("{route}: copied method flow is unavailable").into());
        };
        let receiver = graph
            .invocations
            .get(inner_span)
            .and_then(|invocation| invocation.receiver)
            .ok_or_else(|| format!("{route}: copied method producer lost its receiver"))?;
        graph
            .loans
            .get_mut(receiver.0)
            .ok_or_else(|| format!("{route}: copied method receiver loan is outside the graph"))?
            .span = *inner_span;
        assert!(
            corrupted.executable_function_input(owner, method_function).is_err(),
            "{route}: substituted method receiver span replayed"
        );
    }
    Ok(())
}

/// A user method that happens to be called `map_err` is not the builtin combinator: its borrowed argument stays on
/// the ordinary-argument refusal.
fn assert_user_map_err_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let user_source = "model Mapper:\n    value: int\n\n    def map_err(self, replacement: str) -> int:\n        return len(replacement)\n\ndef user_map(value: Borrowed[str], proof: Owned[int] = 0) -> int:\n    mapper = Mapper(value=1)\n    return mapper.map_err(value)\n";
    let user_program = parsed(user_source)?;
    let mut user = TypeChecker::default();
    if let Err(errors) = user.check_test_program(&user_program) {
        user.errors = errors;
    }
    let user_state = user
        .type_info
        .protocols
        .explicit_input_flow
        .iter()
        .find(|(owner, _)| owner.declaration_name == "user_map")
        .map(|(_, state)| state)
        .ok_or("missing user-selected map_err flow")?;
    let InputFlow::Unavailable(user_unavailable) = user_state else {
        return Err(format!("user-selected map_err acquired builtin admission: {user_state:?}").into());
    };
    assert_eq!(
        user_unavailable.reason,
        "ordinary argument requires inferred access or mutable binding facts"
    );
    assert_eq!(
        user_source.get(user_unavailable.span.start..user_unavailable.span.end),
        Some("value")
    );
    assert!(!user.errors.is_empty());
    assert!(
        user.errors
            .iter()
            .all(|error| error.stable_code() == Some("INCAN-T0123"))
    );
    Ok(())
}

/// A selected `map_err` stays refused when its returned-view receiver has no retained dependency proof.
fn assert_returned_view_map_err_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let view_source = "def result_view(value: Borrowed[Result[int, str]], marker: Owned[int] = 0) -> Borrowed[Result[int, str]] from value:\n    return value\n\ndef mapped_view(value: Borrowed[Result[int, str]], proof: Owned[int] = 0) -> Result[int, int]:\n    return result_view(value).map_err((_) => 1)\n";
    let view_program = parsed(view_source)?;
    let mut view = TypeChecker::default();
    if let Err(errors) = view.check_test_program(&view_program) {
        view.errors = errors;
    }
    let view_state = view
        .type_info
        .protocols
        .explicit_input_flow
        .iter()
        .find(|(owner, _)| owner.declaration_name == "mapped_view")
        .map(|(_, state)| state)
        .ok_or("missing returned-view Result receiver flow")?;
    let InputFlow::Unavailable(unavailable) = view_state else {
        return Err(format!("returned-view mapping has no executable dependency refusal: {view_state:?}").into());
    };
    assert_eq!(
        unavailable.reason,
        "selected Result.map_err receiver needs checked retained dependency facts"
    );
    assert_eq!(
        view_source.get(unavailable.span.start..unavailable.span.end),
        Some("result_view(value).map_err((_) => 1)")
    );
    assert!(
        view.errors
            .iter()
            .any(|error| error.message == "This error-mapping call cannot preserve the value it borrows")
    );
    Ok(())
}

/// A function with a `Borrowed[str]` input, called from another module, takes an owned local with no `&`, as a call
/// in its own module does (shape B1).
#[test]
fn imported_explicit_input_takes_its_value_type() -> Result<(), Box<dyn std::error::Error>> {
    let provider = "pub def text_size(content: Borrowed[str]) -> int:\n    return len(content)\n\npub def bump(mut counter: BorrowedMut[int]) -> None:\n    counter += 1\n";
    let consumer = "from views import bump, text_size\n\ndef main() -> int:\n    text = \"abc\"\n    mut count = 0\n    bump(count)\n    return text_size(text) + count\n";
    for (route, errors) in consumer_errors(provider, consumer)? {
        assert!(errors.is_empty(), "{route}: {errors:?}");
    }
    Ok(())
}

/// A generic explicit result imported from another module reads as the value it views: fields, methods, indexing,
/// iteration and comparison act as on that value (shape B2).
#[test]
fn imported_explicit_result_reads_as_its_value_type() -> Result<(), Box<dyn std::error::Error>> {
    let provider = "@derive(Eq)\npub model Entry:\n    pub name: str\n    pub count: int\n\n    pub def label(self) -> str:\n        return self.name\n\npub def borrowed_table[T](values: Borrowed[list[T]]) -> Borrowed[list[T]] from values:\n    return values\n";
    let consumer = "from views import Entry, borrowed_table\n\ndef main() -> int:\n    entries = [Entry(name=\"a\", count=1)]\n    table = borrowed_table(entries)\n    mut total = len(table)\n    for entry in table:\n        total += entry.count\n    if table[0].label() == \"a\" and table == entries:\n        total += table[0].count\n    return total\n";
    for (route, errors) in consumer_errors(provider, consumer)? {
        assert!(errors.is_empty(), "{route}: {errors:?}");
    }
    Ok(())
}

/// A native `&mut T` value is a `BorrowedMut[T]` value and lends shared access as a `Borrowed[T]` value, so it passes
/// to either explicit parameter, of a function or a method, with no adjustment. A native `&T` grants no exclusive
/// access, so passing it for `BorrowedMut[T]` is refused (shape A).
#[test]
fn native_reference_is_an_explicit_view_value() -> Result<(), Box<dyn std::error::Error>> {
    let declarations = "model State:\n    count: int\n\n    def bump(self, mut state: BorrowedMut[State], proof: Owned[int] = 0) -> int:\n        state.count += self.count\n        return state.count\n\ndef bump(mut state: BorrowedMut[State], proof: Owned[int] = 0) -> int:\n    state.count += 1\n    return state.count\n\ndef peek(state: Borrowed[State], proof: Owned[int] = 0) -> int:\n    return state.count\n\n";
    let admitted = format!(
        "{declarations}def exclusive(state: &mut State, step: State) -> int:\n    return bump(state) + peek(state) + step.bump(state)\n\ndef shared(state: &State) -> int:\n    return peek(state)\n"
    );
    let checker = checked(&admitted)?;
    let mismatches: Vec<_> = checker
        .errors
        .iter()
        .filter(|error| error.message.contains("type mismatch"))
        .collect();
    assert!(mismatches.is_empty(), "{mismatches:?}");
    let refused = format!("{declarations}def shared(state: &State) -> int:\n    return bump(state)\n");
    let checker = checked(&refused)?;
    assert!(
        checker
            .errors
            .iter()
            .any(|error| error.stable_code() == Some("INCAN-T0126")),
        "{:?}",
        checker.errors
    );
    Ok(())
}

/// A function with `Borrowed[T]` parameters is a callable value of the type a native signature spells with `&T`: the
/// two callable types are one type (shape C). An owned parameter still differs from a borrowed one.
#[test]
fn explicit_view_parameters_are_native_reference_parameters() -> Result<(), Box<dyn std::error::Error>> {
    let declarations = "def compare(left: Borrowed[float], right: Borrowed[float]) -> int:\n    return 0\n\ndef owned(left: Owned[float], right: Owned[float]) -> int:\n    return 0\n\ndef apply(order: Callable[(&float, &float) -> int]) -> int:\n    return 0\n\n";
    let admitted = format!("{declarations}def main() -> int:\n    return apply(compare)\n");
    let checker = checked(&admitted)?;
    let mismatches: Vec<_> = checker
        .errors
        .iter()
        .filter(|error| error.message.contains("mismatch"))
        .collect();
    assert!(mismatches.is_empty(), "{mismatches:?}");
    let refused = format!("{declarations}def main() -> int:\n    return apply(owned)\n");
    let checker = checked(&refused)?;
    assert!(
        checker.errors.iter().any(|error| error.message.contains("mismatch")),
        "{:?}",
        checker.errors
    );
    Ok(())
}

/// An imported explicit input whose value type names a nominal the caller does not import is still the same
/// contract: the caller's spelling of the parameter is its value type (shape B1).
#[test]
fn imported_explicit_input_names_a_nominal_its_caller_does_not_import() -> Result<(), Box<dyn std::error::Error>> {
    let provider = "pub model Entry:\n    pub count: int\n\npub def entries() -> list[Entry]:\n    return [Entry(count=1)]\n\npub def total(values: Borrowed[list[Entry]]) -> int:\n    return len(values)\n";
    let consumer =
        "from views import entries, total\n\ndef main() -> int:\n    items = entries()\n    return total(items)\n";
    for (route, errors) in consumer_errors(provider, consumer)? {
        assert!(errors.is_empty(), "{route}: {errors:?}");
    }
    Ok(())
}

/// Properties and immutable methods share result headers, body source proof, field disjointness and last-use
/// diagnostics. Missing or incorrect clauses and exclusive results from shared receivers get the same refusal.
#[test]
fn property_view_result_reads_as_its_value_type() -> Result<(), Box<dyn std::error::Error>> {
    let mut conflict_message = None;
    let mut failures = Vec::new();
    for (signature, read) in [
        ("property view ->", "frame.view"),
        ("def view(self) ->", "frame.view()"),
    ] {
        let owner = format!(
            "model Frame:\n    nominals: list[int]\n    count: int\n    {signature} Borrowed[list[int]] from self.nominals:\n        return self.nominals\n"
        );

        // ---- Shared and unbound result positions ----
        let accepted = format!(
            "{owner}\ndef main() -> int:\n    mut frame = Frame(nominals=[1, 2], count=1)\n    values = {read}\n    frame.count = 2\n    total = len(values) + frame.count\n    frame.nominals = []\n    return total\n"
        );
        let checker = checked(&accepted)?;
        if !checker.errors.is_empty() {
            failures.push(format!("{signature}: {:?}", checker.errors));
        }
        let direct =
            format!("{owner}\ndef main() -> int:\n    frame = Frame(nominals=[1, 2], count=1)\n    return {read}[0]\n");
        let checker = checked(&direct)?;
        if !checker
            .errors
            .iter()
            .any(|error| error.stable_code() == Some("INCAN-T0123"))
        {
            failures.push(format!("{signature}: unbound index: {:?}", checker.errors));
        }
        let unbound = format!(
            "{owner}\ndef main() -> int:\n    frame = Frame(nominals=[1, 2], count=1)\n    return len({read})\n"
        );
        let checker = checked(&unbound)?;
        if !checker
            .errors
            .iter()
            .any(|error| error.stable_code() == Some("INCAN-T0123"))
        {
            failures.push(format!("{signature}: unbound observer: {:?}", checker.errors));
        }
        let borrowed_receiver = format!(
            "{owner}\ndef observe(frame: Borrowed[Frame]) -> int:\n    values = {read}\n    return len(values)\n"
        );
        let checker = checked(&borrowed_receiver)?;
        if !checker.errors.is_empty() {
            failures.push(format!("{signature}: {:?}", checker.errors));
        }

        // ---- Conflict and header refusals ----
        let refused = format!(
            "{owner}\ndef main() -> int:\n    mut frame = Frame(nominals=[1, 2], count=1)\n    values = {read}\n    frame.nominals = []\n    return len(values)\n"
        );
        let checker = checked(&refused)?;
        if let Some(conflict) = checker
            .errors
            .iter()
            .find(|error| error.stable_code() == Some("INCAN-T0126"))
        {
            if let Some(previous) = conflict_message.as_ref() {
                if previous != &conflict.message {
                    failures.push(format!("{signature}: conflict differs: {}", conflict.message));
                }
            } else {
                conflict_message = Some(conflict.message.clone());
            }
        } else {
            failures.push(format!("{signature}: missing conflict: {:?}", checker.errors));
        }
        for (result, clause, body) in [
            ("Borrowed[list[int]]", "", "self.nominals"),
            ("Borrowed[list[int]]", " from missing", "self.nominals"),
            ("Borrowed[list[int]]", " from self.nominals", "[]"),
            ("Borrowed[list[int]]", " from self.nominals", "self.other"),
            ("Reference[list[int]]", " from self.nominals", "self.nominals"),
        ] {
            let invalid = format!(
                "model Frame:\n    nominals: list[int]\n    other: list[int]\n    {signature} {result}{clause}:\n        return {body}\n"
            );
            let checker = checked(&invalid)?;
            if !checker
                .errors
                .iter()
                .any(|error| error.stable_code() == Some("INCAN-T0124"))
            {
                failures.push(format!("{invalid}: {:?}", checker.errors));
            }
        }

        // ---- Other result modes and trait requirements ----
        let owned = format!(
            "model Frame:\n    count: int\n    {signature} Owned[int]:\n        return self.count\n\ndef observe(frame: Borrowed[Frame]) -> int:\n    value = {read}\n    return value + 1\n"
        );
        let checker = checked(&owned)?;
        if !checker.errors.is_empty() {
            failures.push(format!("{signature}: {:?}", checker.errors));
        }
        let carried = format!(
            "model Frame:\n    nominals: list[int]\n    {signature} Result[Borrowed[list[int]], str] from self.nominals:\n        return Ok(self.nominals)\n\ndef observe(frame: Borrowed[Frame]) -> Result[int, str]:\n    values = {read}?\n    return Ok(len(values))\n"
        );
        let checker = checked(&carried)?;
        if !checker.errors.is_empty() {
            failures.push(format!("{signature}: {:?}", checker.errors));
        }
        let trait_source = format!(
            "trait Viewed:\n    {signature} Borrowed[Self] from self\n\nmodel Frame with Viewed:\n    count: int\n    {signature} Borrowed[Self] from self:\n        return self\n"
        );
        let checker = checked(&trait_source)?;
        if !checker.errors.is_empty() {
            failures.push(format!("{trait_source}: {:?}", checker.errors));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

/// Replace a checked storage layout without replacing its source spelling. Both positive and negative prior answers
/// must follow the selected declaration. A sibling layout can change under its checked module identity too.
#[test]
fn borrow_layout_cache_matches_the_active_storage_revision() -> Result<(), Box<dyn std::error::Error>> {
    use crate::symbols::{SymbolKind, TypeInfo};
    use incan_lang::lang::types::ownership::OwnershipMode;

    let mut checker = checked("type Packet = newtype int\n")?;
    assert!(checker.errors.is_empty(), "{:?}", checker.errors);
    let name = ResolvedType::Named("Packet".into());
    let borrowed = ResolvedType::Generic(OwnershipMode::Borrowed.as_str().into(), vec![ResolvedType::Int]);
    assert!(checker.type_holds_borrow(&borrowed));
    assert!(!checker.type_holds_borrow(&name));
    assert!(!checker.type_holds_borrow(&name));

    let id = checker.symbols.lookup("Packet").ok_or("missing checked Packet")?;
    {
        let symbol = checker.symbols.get_mut(id).ok_or("missing Packet symbol")?;
        let SymbolKind::Type(TypeInfo::Newtype(layout)) = &mut symbol.kind else {
            return Err("Packet has no newtype layout".into());
        };
        layout.underlying = borrowed;
        layout.stored_borrows = None;
    }
    assert!(checker.type_holds_borrow(&name));
    let owned_layout = {
        let symbol = checker.symbols.get_mut(id).ok_or("missing Packet symbol")?;
        let SymbolKind::Type(TypeInfo::Newtype(layout)) = &mut symbol.kind else {
            return Err("Packet has no newtype layout".into());
        };
        let owned_layout = TypeInfo::Newtype(layout.clone());
        layout.underlying = ResolvedType::Int;
        layout.stored_borrows = None;
        owned_layout
    };
    assert!(!checker.type_holds_borrow(&name));
    let module = vec!["other".into()];
    checker.register_dependency_module_path_segments("other", module.clone());
    let remote = ResolvedType::Named(crate::symbols::module_qualified_nominal_name(&module, "Packet"));
    let symbols = [("Packet".into(), SymbolKind::Type(owned_layout))]
        .into_iter()
        .collect();
    checker
        .dependency_direct_member_symbols
        .insert("other".into(), Arc::new(symbols));
    assert!(checker.type_holds_borrow(&remote));
    let local = checker
        .lookup_type_info("Packet")
        .ok_or("missing owned Packet")?
        .clone();
    let symbols = [("Packet".into(), SymbolKind::Type(local))].into_iter().collect();
    checker
        .dependency_direct_member_symbols
        .insert("other".into(), Arc::new(symbols));
    assert!(!checker.type_holds_borrow(&remote));
    Ok(())
}

/// The stable codes of a checker's errors, in the order it reported them.
pub(super) fn error_codes(checker: &TypeChecker) -> Vec<Option<&'static str>> {
    checker.errors.iter().map(|error| error.stable_code()).collect()
}

/// A view type that a signature brings into a module keeps its loan there, whether or not the module imports the type:
/// each caller sees what a caller in the declaring module sees.
#[test]
fn imported_signatures_keep_the_loans_of_their_view_types() -> Result<(), Box<dyn std::error::Error>> {
    let provider = r#"pub class Reader:
    pub values: list[int]

pub class Selection:
    pub reader: Borrowed[Reader]

pub class Pair:
    pub first: Selection

pub def select(reader: Borrowed[Reader]) -> Selection from reader:
    return Selection(reader=reader)

pub def pair(reader: Borrowed[Reader]) -> Pair from reader:
    return Pair(first=Selection(reader=reader))

pub def consume(reader: Owned[Reader]) -> int:
    return len(reader.values)

pub def size(selection: Borrowed[Selection]) -> int:
    return len(selection.reader.values)

pub def same[T](value: T) -> T:
    return value
"#;
    let moved_while_borrowed = [Some("INCAN-T0126"), Some("INCAN-T0126")];
    let selected = "    reader = Reader(values=[1])\n    selection = select(reader)\n";
    let cases: [(&str, String, &[Option<&str>]); 4] = [
        (
            "a generic call returns its view",
            format!("{selected}    kept = same(selection)\n    gone = consume(reader)\n    return gone + size(kept)\n"),
            &moved_while_borrowed,
        ),
        (
            "the caller's own generic call returns its view",
            format!("{selected}    kept = echo(selection)\n    gone = consume(reader)\n    return gone + size(kept)\n"),
            &moved_while_borrowed,
        ),
        (
            "a field of a call's result is a view",
            "    reader = Reader(values=[1])\n    kept = pair(reader).first\n    gone = consume(reader)\n    return gone + size(kept)\n".into(),
            &moved_while_borrowed,
        ),
        (
            "the last use of a view precedes the move",
            format!("{selected}    kept = same(selection)\n    seen = size(kept)\n    return seen + consume(reader)\n"),
            &[],
        ),
    ];
    for (name, body, expected) in cases {
        let caller = format!("def echo[T](value: T) -> T:\n    return value\n\ndef main() -> int:\n{body}");
        let mut declaring = TypeChecker::default();
        if let Err(errors) = declaring.check_test_program(&parsed(&format!("{provider}\n{caller}"))?) {
            declaring.errors = errors;
        }
        assert_eq!(error_codes(&declaring), expected, "{name}: in the declaring module");
        for types in ["Pair, Reader, Selection", "Reader"] {
            let consumer = format!("from views import {types}, consume, pair, same, select, size\n\n{caller}");
            for (route, checker) in consumer_checkers(provider, &consumer)? {
                assert_eq!(error_codes(&checker), expected, "{name}: {route}, importing {types}");
            }
        }
    }
    Ok(())
}

/// A declaration whose layout the checker doesn't have can store a borrow; a type parameter's spelling is none.
#[test]
fn a_declaration_without_a_layout_may_hold_a_borrow() {
    let checker = TypeChecker::default();
    for unknown in [
        "__incan_carrier_class_5_7669657773_9_53656c656374696f6e",
        "pub::views::Selection",
    ] {
        assert!(
            checker.type_holds_borrow(&ResolvedType::Named(unknown.into())),
            "{unknown}"
        );
    }
    assert!(!checker.type_holds_borrow(&ResolvedType::Named("T".into())));
}
