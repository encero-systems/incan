//! Check authored native fixtures and retain the same selected Rust facts through Body IR construction.

use std::sync::Arc;

use incan_frontend::body_ir::{BodyIrContext, ContextModules, ProviderOperationCatalog, build_body_ir_module};
use incan_frontend::loaf_index::LoafIndex;
use incan_frontend::{lexer, parser, typechecker::TypeChecker};
use incan_semantics_core::body_ir::BodyIrModule;

/// Produce the fixture's single checked namespace before either executable reader starts.
pub(super) fn check_fixture(source: &str) -> Result<BodyIrModule, Box<dyn std::error::Error>> {
    check_fixture_for(source, None)
}

/// Check a fixture under the selected authored package when it publishes a library.
pub(super) fn check_fixture_for(
    source: &str,
    library: Option<&str>,
) -> Result<BodyIrModule, Box<dyn std::error::Error>> {
    check_fixture_in(source, library, vec!["lease".into()])
}

/// Check a synthetic authored source in the canonical module that owns its declared runtime carrier.
pub(super) fn check_fixture_in(
    source: &str,
    library: Option<&str>,
    owner: Vec<String>,
) -> Result<BodyIrModule, Box<dyn std::error::Error>> {
    check_fixture_with_loaves(source, library, owner, crate::adapter::fixture_prelude::selected()?)
}

/// Check source with the native facts its consumer selected, then share those facts with Body IR construction.
/// The caller supplies the unit's own index for executable fixtures and the shared prelude for in-memory fixtures.
pub(super) fn check_fixture_with_loaves(
    source: &str,
    library: Option<&str>,
    owner: Vec<String>,
    loaves: Arc<LoafIndex>,
) -> Result<BodyIrModule, Box<dyn std::error::Error>> {
    let tokens = lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let parsed = parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = TypeChecker::new();
    checker.set_loaves(loaves.clone());
    checker.set_current_module_path(Some(owner.clone()));
    checker.set_current_package_identity(library.map(str::to_owned));
    checker.check_program(&parsed).map_err(|errors| format!("{errors:?}"))?;
    let (contracts, diagnostics) = incan_frontend::typechecker::StoredCallableContracts::settle([(
        checker.type_info().stored_callable_evidence(),
        true,
    )]);
    if !diagnostics.is_empty() {
        return Err(format!("{diagnostics:?}").into());
    }
    let providers = ProviderOperationCatalog::new();
    let mut module = build_body_ir_module(
        &parsed,
        &owner,
        checker.type_info(),
        &BodyIrContext {
            modules: ContextModules::default(),
            provider_operations: &providers,
            registry_package: None,
            library_package: library,
            include_inline_tests: false,
            stored_callable_contracts: Some(&contracts),
        },
    );
    module.string_conversion_contract = incan_frontend::body_ir::compilation_string_conversion_contract(
        [&parsed],
        &loaves,
        &std::collections::BTreeSet::new(),
    )
    .ok_or("unsupported fixture string conversion contract identity")?;
    Ok(module)
}
