//! A provider module's own imports stay in its lexical scope: a consumer that declares a type of the same name reads
//! its own declaration, not the provider's import.

use std::sync::Arc;

use crate::typechecker::TypeChecker;
use crate::typechecker::diagnostic_types_tests::published_prelude::published_prelude;

/// Lex and parse `source`; refuses it with the lexer's or the parser's errors.
fn parse(source: &str) -> Result<crate::ast::Program, Box<dyn std::error::Error>> {
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    Ok(crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?)
}

/// A module that imports a standard model named `Metadata` does not lend that name to a module that imports it and
/// declares its own `Metadata`: the consumer's fields are its own model's fields.
#[test]
fn a_providers_standard_import_does_not_replace_the_consumers_own_type() -> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let loaves = published_prelude(
        "pub model Metadata:\n    pub entries: int\n",
        "traits.callable",
        directory.path(),
    )?;
    let helper = parse("from std.traits.callable import Metadata\n\n\npub def helper() -> int:\n    return 1\n")?;
    let consumer = parse(
        "from helper import helper\n\n\nmodel Metadata:\n    pub succeeded: bool\n\n\n\
         pub def reads_own_model() -> bool:\n    return Metadata(succeeded=helper() == 1).succeeded\n",
    )?;
    let path = vec!["helper".to_owned()];
    let mut provider = TypeChecker::new();
    provider.set_current_module_path(Some(path));
    provider.set_loaves(Arc::clone(&loaves));
    provider
        .check_test_program(&helper)
        .map_err(|errors| format!("helper: {errors:?}"))?;
    let exports = crate::module::exported_symbols(&helper).into();
    let interface = provider.seal_current_module_dependency_interface("helper", &helper, exports, true);
    // The sealed interface the driver selects, and the provider's source collected again.
    for interfaces in [vec![interface], Vec::new()] {
        let mut checker = TypeChecker::new();
        checker.set_current_module_path(Some(vec!["meta".to_owned()]));
        checker.set_loaves(Arc::clone(&loaves));
        checker.select_dependency_interfaces(interfaces);
        checker
            .check_test_program_with_imports(&consumer, &[("helper", &helper)])
            .map_err(|errors| format!("{errors:?}"))?;
    }
    Ok(())
}
