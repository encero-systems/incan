//! A raises assertion defers its checked call and message inside separate call-scoped frames.

/// Argument evaluation, non-unit results, lent captures and mutation all remain inside the panic boundary.
#[test]
fn raises_calls_and_messages_keep_their_deferred_frames() -> Result<(), Box<dyn std::error::Error>> {
    imported_helper_forms_keep_the_common_binding()?;
    let source = r#"
model Counter:
    value: int

def explode(value: str) -> int:
    return int(value)

def change(mut counter: Counter, value: str) -> None:
    counter.value += 1
    _ = int(value)

def main() -> None:
    text = "bad"
    assert explode(text) raises ValueError, f"invalid {text}"
    assert explode(str(int("bad argument"))) raises ValueError, str(int("unused message"))
    mut counter = Counter(value=0)
    assert change(counter, text) raises ValueError
    assert counter.value == 1
    assert change(counter, text) raises ValueError, f"count {counter.value}"
"#;
    let plan = super::borrowed_plans::lowered(source)?;
    let main = plan
        .functions
        .iter()
        .find(|function| function.name == "main")
        .ok_or("no assertion frame")?;
    let main = format!("{:?}", main.blocks);
    assert!(main.contains("raises_failure"), "{main}");
    assert!(main.contains("SwitchBool"), "{main}");
    assert!(!main.contains("assert_raises_with_message"), "{main}");
    assert!(main.contains("assert_raises_value"), "{main}");
    let moving = r#"def consume(values: Generator[int], label: str) -> None:
    assert values.count() == 1
    _ = int(label)

def main() -> None:
    values = (value for value in [1])
    label = "bad"
    assert consume(values, label) raises ValueError
    assert label == "bad"
"#;
    let _ = super::borrowed_plans::lowered(moving)?;
    Ok(())
}

/// Parse the producer and consumers through the ordinary source frontend.
fn parsed(source: &str) -> Result<crate::ast::Program, Box<dyn std::error::Error>> {
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    Ok(crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?)
}

/// Publish the testing helper with its actual standard owner and retain its declaration frame for Body IR binding.
fn testing_helper(
    directory: &std::path::Path,
) -> Result<(std::sync::Arc<crate::loaf_index::LoafIndex>, super::bir::BodyIrModule), Box<dyn std::error::Error>> {
    use crate::api_metadata::{
        CHECKED_API_METADATA_SCHEMA_VERSION, CheckedApiMetadataPackage, collect_checked_api_metadata,
        materialize_checked_api_public_namespaces,
    };
    use incan_lang::lang::{stdlib, testing};
    let prelude = crate::typechecker::diagnostic_test_support::callable_prelude(directory)?;
    let module = testing::STDLIB_TESTING_MODULE;
    let package = stdlib::find_namespace(module)
        .and_then(|namespace| namespace.package)
        .ok_or("no testing owner")?;
    let path = vec![module.to_owned()];
    let source = parsed("pub def assert_raises[E](block: Callable[() -> None], msg: str = \"\") -> None:\n    pass\n")?;
    let mut provider = super::TypeChecker::new();
    provider.set_current_package_identity(Some(package.into()));
    provider.set_current_module_path(Some(path.clone()));
    provider.set_loaves(prelude);
    provider
        .check_test_program(&source)
        .map_err(|errors| format!("{errors:?}"))?;
    let exports = crate::library_exports::collect_checked_public_exports(&source, &provider);
    let mut api = CheckedApiMetadataPackage {
        schema_version: CHECKED_API_METADATA_SCHEMA_VERSION,
        package: None,
        modules: vec![collect_checked_api_metadata(&source, &provider, path.clone())],
        public_namespaces: Vec::new(),
    };
    materialize_checked_api_public_namespaces(&mut api)?;
    let mut manifest = crate::library_manifest::LibraryManifest::new(package, "0.6.0");
    manifest
        .contract_metadata
        .identity_graph
        .extend_checked_api_exports(package, &api, &[(path.clone(), exports)])?;
    manifest.contract_metadata.api = Some(api);
    manifest
        .write_checked_interface(&directory.join(format!("{}.incnlib", incan_loaf_names::artifact_stem(package))))?;
    let primitives = stdlib::find_namespace(stdlib::STDLIB_PRELUDE_SEGMENT)
        .and_then(|namespace| namespace.package)
        .ok_or("no prelude owner")?;
    let loaves = std::sync::Arc::new(crate::loaf_index::LoafIndex::deferred(
        [package, primitives].map(|package| (package.to_owned(), package.to_owned(), directory.to_owned(), true)),
    )?);
    let facts = provider.into_type_info();
    let operations = super::ProviderOperationCatalog::new();
    let context = super::BodyIrContext {
        modules: Default::default(),
        provider_operations: &operations,
        registry_package: None,
        library_package: Some(package),
        include_inline_tests: false,
        stored_callable_contracts: None,
    };
    let module = crate::body_ir::build_body_ir_module(&source, &path, &facts, &context);
    Ok((loaves, module))
}

/// The published helper uses the ordinary fixed-slot and tuple-spread binder, including a trailing function default.
fn imported_helper_forms_keep_the_common_binding() -> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let (loaves, provider) = testing_helper(directory.path())?;
    let source = r#"from std.testing import assert_raises as raises

def plain() -> None:
    _ = int("bad")

def configurable(step: int = 1) -> None:
    _ = int("bad")

def message() -> str:
    return "computed"

def main() -> None:
    raises[ValueError](plain)
    raises[ValueError](plain, message())
    raises[ValueError](msg=message(), block=plain)
    raises[ValueError](*(plain, "computed"))
    arguments = (plain, "computed")
    raises[ValueError](*arguments)
    raises[ValueError](configurable)
"#;
    let program = parsed(source)?;
    let mut checker = super::TypeChecker::new();
    checker.set_loaves(loaves);
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
    let facts = checker.into_type_info();
    let operations = super::ProviderOperationCatalog::new();
    let context = super::BodyIrContext {
        modules: crate::body_ir::ContextModules::new(std::slice::from_ref(&provider), &[]),
        provider_operations: &operations,
        registry_package: None,
        library_package: None,
        include_inline_tests: false,
        stored_callable_contracts: None,
    };
    let module = crate::body_ir::build_body_ir_module(&program, &[], &facts, &context);
    let inputs = incan_lowering::SourceInputs {
        sources: vec![source.into()],
        files: vec!["app.incn".into()],
        ..Default::default()
    };
    let result = incan_lowering::unit_plan(
        &[module],
        &inputs,
        0,
        "library",
        &mut Vec::new(),
        &mut incan_lowering::PlanAdmissions::default(),
    )?;
    assert!(matches!(result, incan_lowering::UnitPlanning::Complete(Some(_))));
    Ok(())
}
