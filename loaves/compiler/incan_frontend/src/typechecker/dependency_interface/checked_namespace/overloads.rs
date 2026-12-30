//! An overloaded spelling in a checked namespace: the namespace publishes the overload set as its members, each under
//! its own canonical identity, so a consumer checked against the published namespace resolves and refuses each call
//! exactly as a consumer checked against the provider's source does.

use std::collections::BTreeMap;

use super::{
    Arc, CanonicalSymbolId, CheckedNamespaceInterface, CompileError, FunctionOverloadInfo, ModuleDependencyInterface,
    Program, Symbol, SymbolKind, TypeChecker, TypeInfo,
};

/// A provider with two overload sets: `convert` selects by its argument type, and any call of `pick` with one
/// argument matches both of its overloads.
const PROVIDER: &str = concat!(
    "pub def convert(value: int) -> str:\n    return str(value)\n\n",
    "pub def convert(value: str) -> str:\n    return value\n\n",
    "pub def pick(value: int) -> int:\n    return value\n\n",
    "pub def pick(value: int, extra: int = 0) -> int:\n    return value + extra\n",
);

/// The parsed program of `source`, with lexer or parser errors rendered as the failure.
fn program(source: &str) -> Result<Program, String> {
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))
}

/// The single-segment logical path of the module `name`.
fn path(name: &str) -> Vec<String> {
    vec![name.to_owned()]
}

/// A checker for the module `name` that knows the provider's logical path.
fn configured(name: &str) -> TypeChecker {
    let mut checker = TypeChecker::new();
    checker.set_current_module_path(Some(path(name)));
    checker.register_dependency_module_path_segments("conversions", path("conversions"));
    checker
}

/// The provider's source, its checker, and its namespace as a consumer installs it from the published record.
fn provider() -> Result<(Program, TypeChecker, Arc<ModuleDependencyInterface>), String> {
    let source = program(PROVIDER)?;
    let mut checker = configured("conversions");
    checker
        .check_test_program(&source)
        .map_err(|errors| format!("{errors:?}"))?;
    let retained = CheckedNamespaceInterface::from_checked("conversions", &path("conversions"), &source, &checker)?
        .ok_or("an overloaded module published no checked namespace")?;
    let installed = CheckedNamespaceInterface::from_wire_value(retained.wire_value()?)?.installable()?;
    Ok((source, checker, installed))
}

/// The canonical identity of each overload of `name` the provider's own check declared, in source order.
fn declared_overloads(checker: &TypeChecker, name: &str) -> Result<Vec<CanonicalSymbolId>, String> {
    let symbol = checker.symbols.lookup(name).ok_or("missing overload set")?;
    let Some(Symbol {
        kind: SymbolKind::FunctionOverloads(overloads),
        ..
    }) = checker.symbols.get(symbol)
    else {
        return Err(format!("`{name}` is not an overload set"));
    };
    overloads
        .iter()
        .map(|overload| {
            checker
                .type_info()
                .declarations
                .function_bindings_by_span
                .get(&overload.span)
                .and_then(|binding| binding.identity.clone())
                .ok_or_else(|| format!("an overload of `{name}` has no declared identity"))
        })
        .collect()
}

/// Check `consumer` against the provider's source (cold) or its published namespace (warm).
fn check_consumer(
    consumer: &Program,
    provider: &Program,
    installed: &Arc<ModuleDependencyInterface>,
    warm: bool,
) -> Result<TypeChecker, Vec<CompileError>> {
    let mut checker = configured("main");
    if warm {
        checker.select_dependency_interfaces(vec![Arc::clone(installed)]);
        let empty = program("").map_err(|message| vec![CompileError::type_error(message, Default::default())])?;
        checker.check_test_program_with_imports(consumer, &[("conversions", &empty)])?;
    } else {
        checker.check_test_program_with_imports(consumer, &[("conversions", provider)])?;
    }
    Ok(checker)
}

/// An overloaded module publishes a checked namespace whose overload set keeps every member under its own identity.
#[test]
fn an_overloaded_module_publishes_each_overload_under_its_identity() -> Result<(), String> {
    let (_, checker, installed) = provider()?;
    for name in ["convert", "pick"] {
        let Some(SymbolKind::FunctionOverloads(published)) = installed.direct_member_symbols.get(name) else {
            return Err(format!("the published `{name}` is not an overload set"));
        };
        let identities = published
            .iter()
            .map(|overload| overload.identity.clone())
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| format!("a published overload of `{name}` has no identity"))?;
        assert_eq!(identities, declared_overloads(&checker, name)?, "{name}");
        let Some(Symbol {
            kind: SymbolKind::FunctionOverloads(declared),
            ..
        }) = checker
            .symbols
            .lookup(name)
            .and_then(|symbol| checker.symbols.get(symbol))
        else {
            return Err(format!("`{name}` is not a declared overload set"));
        };
        let emitted = |overloads: &[FunctionOverloadInfo]| {
            overloads
                .iter()
                .map(|overload| overload.info.emitted_name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(emitted(published), emitted(declared), "{name}: emitted overload names");
    }
    Ok(())
}

/// A consumer resolves each overloaded call through the published namespace to the overload a cold check selects.
#[test]
fn a_consumer_resolves_each_overload_through_the_published_namespace() -> Result<(), String> {
    let (source, checker, installed) = provider()?;
    let consumer = program(
        "from conversions import convert\n\ndef main() -> None:\n    println(convert(1))\n    println(convert(\"x\"))\n",
    )?;
    let declared = declared_overloads(&checker, "convert")?;
    let mut routes = Vec::new();
    for warm in [false, true] {
        let checked = check_consumer(&consumer, &source, &installed, warm).map_err(|errors| format!("{errors:?}"))?;
        let mut selected = checked
            .type_info()
            .references
            .resolved_identities
            .iter()
            .filter(|(_, identity)| declared.contains(identity))
            .map(|(span, identity)| (span.start, identity.clone()))
            .collect::<Vec<_>>();
        selected.sort();
        routes.push(selected.into_iter().map(|(_, identity)| identity).collect::<Vec<_>>());
    }
    assert_eq!(routes[0], declared, "a cold check selected other overloads");
    assert_eq!(routes[1], routes[0], "the published namespace resolved other overloads");
    Ok(())
}

/// A call two overloads both accept is refused through the published namespace with the cold check's diagnostic.
#[test]
fn an_ambiguous_overloaded_call_is_refused_through_the_published_namespace() -> Result<(), String> {
    let (source, _, installed) = provider()?;
    let consumer = program("from conversions import pick\n\ndef main() -> None:\n    println(pick(1))\n")?;
    let mut refusals = Vec::new();
    for warm in [false, true] {
        let errors = check_consumer(&consumer, &source, &installed, warm)
            .err()
            .ok_or("an ambiguous overloaded call was accepted")?;
        refusals.push(errors.iter().map(|error| error.message.clone()).collect::<Vec<_>>());
    }
    assert_eq!(
        refusals[0],
        vec!["Call to overloaded function 'pick' is ambiguous".to_owned()]
    );
    assert_eq!(refusals[1], refusals[0]);
    Ok(())
}

/// A facade that re-exports an overload set under another name publishes its namespace, and a consumer of the
/// facade resolves each overload through it as through the facade's source.
#[test]
fn a_reexported_overload_set_publishes_its_facade() -> Result<(), String> {
    let (provider_source, _, provider_installed) = provider()?;
    let facade = program("pub from conversions import convert as relayed\n")?;
    let mut checker = configured("facade");
    checker.register_dependency_module_path_segments("facade", path("facade"));
    checker.select_dependency_interfaces(vec![Arc::clone(&provider_installed)]);
    let empty = program("")?;
    checker
        .check_test_program_with_imports(&facade, &[("conversions", &empty)])
        .map_err(|errors| format!("{errors:?}"))?;
    let retained = CheckedNamespaceInterface::from_checked("facade", &path("facade"), &facade, &checker)?
        .ok_or("a facade re-exporting an overload set published no checked namespace")?;
    let installed = CheckedNamespaceInterface::from_wire_value(retained.wire_value()?)?.installable()?;
    let consumer = program("from facade import relayed\n\ndef main() -> None:\n    println(relayed(1))\n")?;
    let mut warm = configured("main");
    warm.register_dependency_module_path_segments("facade", path("facade"));
    warm.select_dependency_interfaces(vec![Arc::clone(&provider_installed), installed]);
    warm.check_test_program_with_imports(&consumer, &[("conversions", &empty), ("facade", &empty)])
        .map_err(|errors| format!("warm: {errors:?}"))?;
    let mut cold = configured("main");
    cold.register_dependency_module_path_segments("facade", path("facade"));
    cold.check_test_program_with_imports(&consumer, &[("conversions", &provider_source), ("facade", &facade)])
        .map_err(|errors| format!("cold: {errors:?}"))?;
    Ok(())
}

/// A provider with overloaded and ordinary methods, whose declaration keys are the same through source and records.
const PACES: &str = concat!(
    "pub enum Pace:\n    Slow\n    Fast\n\n",
    "    pub def grow(self, by: int) -> int:\n        return 1 + by\n\n",
    "    pub def grow(self, by: str) -> int:\n        return len(by)\n",
    "    pub def label(self) -> str:\n        return \"pace\"\n",
);

/// Own, source-import and published-namespace collection agree on ordinary and overloaded method keys. Each call
/// through the published namespace still resolves to its exact overload.
#[test]
fn an_overloaded_method_publishes_each_overload_s_key() -> Result<(), String> {
    let source = program(PACES)?;
    let mut checker = TypeChecker::new();
    checker.set_current_module_path(Some(path("paces")));
    checker
        .check_test_program(&source)
        .map_err(|errors| format!("{errors:?}"))?;
    let retained = CheckedNamespaceInterface::from_checked("paces", &path("paces"), &source, &checker)?
        .ok_or("an enum with overloads published no checked namespace")?;
    let installed = CheckedNamespaceInterface::from_wire_value(retained.wire_value()?)?.installable()?;
    let own = checker
        .own_method_keys()
        .map(|(method, key)| (method.clone(), key))
        .collect::<BTreeMap<_, _>>();
    let mut declared = own
        .keys()
        .filter(|method| method.declaration_name == "grow")
        .cloned()
        .collect::<Vec<_>>();
    declared.sort_by_key(|method| method.declaration_span);
    assert_eq!(declared.len(), 2, "each overload of `grow` has a key");
    assert_ne!(
        own[&declared[0]], own[&declared[1]],
        "the overloads of `grow` share a key"
    );
    assert_eq!(
        *installed.member_keys, own,
        "the published keys differ from the provider's own"
    );
    let consumer = program(concat!(
        "from paces import Pace\n\ndef main() -> None:\n",
        "    println(Pace.Slow.grow(2))\n    println(Pace.Fast.grow(\"abc\"))\n",
    ))?;
    let mut warm = TypeChecker::new();
    warm.set_current_module_path(Some(path("main")));
    warm.register_dependency_module_path_segments("paces", path("paces"));
    warm.select_dependency_interfaces(vec![Arc::clone(&installed)]);
    let empty = program("")?;
    warm.check_test_program_with_imports(&consumer, &[("paces", &empty)])
        .map_err(|errors| format!("{errors:?}"))?;
    assert_eq!(warm.dependency_member_keys, own, "the consumer holds other keys");
    let mut cold = TypeChecker::new();
    cold.set_current_module_path(Some(path("main")));
    cold.register_dependency_module_path_segments("paces", path("paces"));
    cold.check_test_program_with_imports(&consumer, &[("paces", &source)])
        .map_err(|errors| format!("cold: {errors:?}"))?;
    assert_eq!(
        cold.dependency_member_keys, own,
        "fresh source interfaces must publish the declaring module's signature-bearing method keys"
    );
    let mut selected = warm
        .type_info()
        .references
        .resolved_identities
        .iter()
        .filter(|(_, identity)| own.contains_key(identity))
        .map(|(span, identity)| (span.start, identity.clone()))
        .collect::<Vec<_>>();
    selected.sort();
    let selected = selected.into_iter().map(|(_, identity)| identity).collect::<Vec<_>>();
    assert_eq!(
        selected, declared,
        "a call through the published namespace reached another overload"
    );
    Ok(())
}

/// A provider whose model adopts one trait for two type arguments with two methods of one name and one signature.
const TAGS: &str = concat!(
    "pub trait Tag[T]:\n    def label(self) -> str: ...\n\n",
    "pub model Boxed with (Tag[int], Tag[str]):\n    pub n: int = 0\n\n",
    "    def label(self) -> str:\n        return \"int\"\n\n",
    "    def label(self) -> str:\n        return \"str\"\n",
);

/// The provider `source` checked as the module `tags`.
fn checked_tags(source: &Program) -> Result<TypeChecker, String> {
    let mut checker = TypeChecker::new();
    checker.set_current_module_path(Some(path("tags")));
    checker
        .check_test_program(source)
        .map_err(|errors| format!("{errors:?}"))?;
    Ok(checker)
}

/// The keys of the methods named `name` that the model `model` declares, in declaration order.
fn model_method_keys(
    checker: &TypeChecker,
    model: &str,
    name: &str,
) -> Result<Vec<(CanonicalSymbolId, String)>, String> {
    let Some(Symbol {
        kind: SymbolKind::Type(TypeInfo::Model(info)),
        ..
    }) = checker
        .symbols
        .lookup(model)
        .and_then(|symbol| checker.symbols.get(symbol))
    else {
        return Err(format!("`{model}` is not a model"));
    };
    let declared = info
        .method_overloads
        .get(name)
        .into_iter()
        .flatten()
        .filter_map(|method| method.identity.clone())
        .collect::<Vec<_>>();
    let mut keys = checker
        .own_method_keys()
        .filter(|(method, _)| declared.contains(method))
        .map(|(method, key)| (method.clone(), key))
        .collect::<Vec<_>>();
    keys.sort_by_key(|(method, _)| method.declaration_span);
    Ok(keys)
}

/// Two methods of one signature that implement two instantiations of one trait publish two keys, and a consumer holds
/// both as the provider's own check gave them.
#[test]
fn methods_implementing_two_instantiations_of_one_trait_publish_two_keys() -> Result<(), String> {
    let source = program(TAGS)?;
    let checker = checked_tags(&source)?;
    let keys = model_method_keys(&checker, "Boxed", "label")?;
    assert_eq!(keys.len(), 2, "each method `label` has a key");
    assert_ne!(keys[0].1, keys[1].1, "the two methods `label` share a key");
    let retained = CheckedNamespaceInterface::from_checked("tags", &path("tags"), &source, &checker)?
        .ok_or("a model with two trait instantiations published no checked namespace")?;
    let installed = CheckedNamespaceInterface::from_wire_value(retained.wire_value()?)?.installable()?;
    let consumer =
        program("from tags import Boxed\n\ndef main() -> None:\n    value = Boxed(n=1)\n    println(value.n)\n")?;
    let mut cold = TypeChecker::new();
    cold.set_current_module_path(Some(path("main")));
    cold.register_dependency_module_path_segments("tags", path("tags"));
    cold.check_test_program_with_imports(&consumer, &[("tags", &source)])
        .map_err(|errors| format!("cold: {errors:?}"))?;
    for (method, key) in &keys {
        assert_eq!(installed.member_keys.get(method), Some(key), "a published key differs");
        assert_eq!(
            cold.dependency_member_keys.get(method),
            Some(key),
            "a source-import key differs"
        );
    }
    Ok(())
}

/// Two methods whose keys are really equal still stop publication with the internal error that names both.
#[test]
fn two_methods_of_one_key_stop_publication() -> Result<(), String> {
    let source = program(PACES)?;
    let mut checker = TypeChecker::new();
    checker.set_current_module_path(Some(path("paces")));
    checker
        .check_test_program(&source)
        .map_err(|errors| format!("{errors:?}"))?;
    let identities = &mut checker.type_info.declarations.source_identities;
    let mut grows = identities
        .keys()
        .filter(|method| method.declaration_name == "grow")
        .cloned()
        .collect::<Vec<_>>();
    grows.sort_by_key(|method| method.declaration_span);
    let [first, second] = grows.as_slice() else {
        return Err(format!("expected two methods `grow`, found {}", grows.len()));
    };
    let shared = identities[first].clone();
    identities.insert(second.clone(), shared);
    let Err(error) = CheckedNamespaceInterface::from_checked("paces", &path("paces"), &source, &checker) else {
        return Err("two methods of one key were published".into());
    };
    assert!(
        error.to_string().contains("two methods have the key"),
        "another error stopped publication: {error}"
    );
    Ok(())
}
