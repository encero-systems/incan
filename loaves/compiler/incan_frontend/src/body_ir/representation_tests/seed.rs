use super::{BodyIrContext, ProviderOperationCatalog, TypeCheckInfo, TypeChecker, bir};

type CheckedSeed = (crate::ast::Program, TypeCheckInfo, bir::BodyIrModule);

/// Prepare identical checked inputs for the old module pass and the independent native operations. This whole
/// seed construction exists only in the verification harness and is never a record producer implementation.
pub(in crate::body_ir) fn checked_seed(source: &str) -> Result<CheckedSeed, Box<dyn std::error::Error>> {
    seed_with(source, TypeChecker::new())
}

/// Check a standalone seed whose callable annotations use the SDK prelude.
pub(super) fn checked_callable_seed(source: &str) -> Result<CheckedSeed, Box<dyn std::error::Error>> {
    checked_callable_seed_with_rust(source, Default::default())
}

/// Prepare the callable seed with `facts` standing in for the Rust items that `source` imports.
pub(super) fn checked_callable_seed_with_rust(
    source: &str,
    facts: std::collections::BTreeMap<String, incan_lang::interop::RustItemMetadata>,
) -> Result<CheckedSeed, Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let mut loaves = crate::typechecker::diagnostic_test_support::callable_prelude(directory.path())?;
    std::sync::Arc::make_mut(&mut loaves).add_rust_facts(&Default::default(), facts);
    let mut checker = TypeChecker::new();
    checker.set_loaves(loaves);
    seed_with(source, checker)
}

/// Prepare the same seed against a standard Loaf that publishes `declarations` in the standard `module`, such as
/// `derives.copying`, and through the prelude, as the installed SDK does.
pub(super) fn checked_seed_with_standard(
    source: &str,
    module: &str,
    declarations: &str,
) -> Result<CheckedSeed, Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let loaves = crate::typechecker::diagnostic_types_tests::published_prelude::published_prelude(
        declarations,
        module,
        directory.path(),
    )?;
    let mut checker = TypeChecker::new();
    checker.set_loaves(loaves);
    seed_with(source, checker)
}

/// Check `source` with `checker` and build its Body IR seed.
pub(super) fn seed_with(source: &str, mut checker: TypeChecker) -> Result<CheckedSeed, Box<dyn std::error::Error>> {
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
    let facts = checker.into_type_info();
    let providers = ProviderOperationCatalog::new();
    let context = BodyIrContext {
        modules: crate::body_ir::ContextModules::default(),
        provider_operations: &providers,
        registry_package: None,
        library_package: None,
        include_inline_tests: false,
        stored_callable_contracts: None,
    };
    let seed = super::build_module_seed(&program, &[], &facts, &context);
    Ok((program, facts, seed))
}
