//! A kept body holds the scopes its request read again, shared with the request's witnesses and never copied.

use std::sync::Arc;

use incan_frontend::body_ir::{BodyIrContext, ContextModules, ProviderOperationCatalog, build_body_ir_module};
use incan_frontend::{lexer, parser, typechecker::TypeChecker};
use incan_semantics_core::body_ir::{BodyIrModule, SharedIdentities};
use incan_semantics_core::executable_representation::visit_executable_namespace_scopes;

/// Two functions whose bodies name nominal types, so the module holds more than one executable scope.
const SCOPED: &str = "class Counter:\n    pub value: int\n\nclass Total:\n    pub sum: int\n\n\
    def total() -> int:\n    return Counter(value=2).value\n\ndef sum() -> int:\n    return Total(sum=3).sum\n";

/// Check `SCOPED` and build its Body IR as the graph route does.
fn scoped_module() -> Result<BodyIrModule, Box<dyn std::error::Error>> {
    let tokens = lexer::lex(SCOPED).map_err(|errors| format!("{errors:?}"))?;
    let parsed = parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let owner = vec!["lease".to_owned()];
    let mut checker = TypeChecker::new();
    checker.set_loaves(crate::adapter::fixture_prelude::selected()?);
    checker.set_current_module_path(Some(owner.clone()));
    checker.check_program(&parsed).map_err(|errors| format!("{errors:?}"))?;
    let providers = ProviderOperationCatalog::new();
    Ok(build_body_ir_module(
        &parsed,
        &owner,
        checker.type_info(),
        &BodyIrContext {
            modules: ContextModules::default(),
            provider_operations: &providers,
            registry_package: None,
            library_package: None,
            include_inline_tests: false,
            stored_callable_contracts: None,
        },
    ))
}

/// Every scope the body holds, in visiting order.
fn scopes(body: &mut BodyIrModule) -> Vec<SharedIdentities> {
    let mut held = Vec::new();
    visit_executable_namespace_scopes(body, |scope| held.push(Arc::clone(scope)));
    held
}

/// The scope read again replaces the one the body held wherever it held it; every other scope stays the same value.
#[test]
fn a_kept_body_holds_the_scope_its_request_read_again() -> Result<(), Box<dyn std::error::Error>> {
    let mut body = scoped_module()?;
    let before = scopes(&mut body);
    let stale = before
        .iter()
        .find(|scope| !scope.is_empty())
        .ok_or("the module holds no scope")?
        .clone();
    let current: SharedIdentities = Arc::new((*stale).clone());
    super::install_reread_scopes(&mut body, &[(Arc::clone(&stale), Arc::clone(&current))]);
    let after = scopes(&mut body);
    assert_eq!(before.len(), after.len());
    for (was, now) in before.iter().zip(&after) {
        let expected = if Arc::ptr_eq(was, &stale) { &current } else { was };
        assert!(
            Arc::ptr_eq(now, expected),
            "a body scope does not hold the request's bindings"
        );
    }
    assert!(after.iter().any(|scope| Arc::ptr_eq(scope, &current)));
    Ok(())
}
