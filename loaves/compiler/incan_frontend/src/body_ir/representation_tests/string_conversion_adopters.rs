//! A type that adopts the standard `TryFrom[str]` with its own `try_from` is converted by that method when a generic
//! body calls the trait slot through its type parameter, as `std.environ`'s `get_as[T]` does.

use super::{BodyIrContext, ProviderOperationCatalog, TypeChecker};
use incan_semantics_core::body_ir::StringConversionContract;

/// The standard conversion trait as `std.traits.convert` publishes it.
const CONVERT: &str =
    "pub trait TryFrom[T]:\n    @classmethod\n    def try_from(cls, value: T) -> Result[Self, str]: ...\n";

/// A model adopting the trait with its own method, converted through a generic body's type parameter.
const ADOPTER: &str = r#"from std.traits.convert import TryFrom


model Deployment with TryFrom[str]:
    name: str

    @classmethod
    def try_from(cls, value: str) -> Result[Self, str]:
        if len(value) == 0:
            return Err("deployment must not be empty")
        return Ok(Deployment(name=value))


def parse[T with TryFrom[str]](text: str) -> Result[T, str]:
    return T.try_from(text)


def count() -> int:
    match parse[Deployment]("blue"):
        Ok(deployment) => return len(deployment.name)
        Err(_) => return 0
"#;

/// The generic body's call reaches the adopter's own `try_from` under the selected conversion contract; it was
/// refused as an automatic newtype conversion the model does not have.
#[test]
fn a_try_from_adopter_converts_through_its_own_method_in_a_generic_body() -> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let loaves = crate::typechecker::diagnostic_types_tests::published_prelude::published_prelude(
        CONVERT,
        "traits.convert",
        directory.path(),
    )?;
    let mut checker = TypeChecker::new();
    checker.set_loaves(loaves.clone());
    let tokens = crate::lexer::lex(ADOPTER).map_err(|errors| format!("{errors:?}"))?;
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
    let mut module = crate::body_ir::build_body_ir_module(&program, &[], &facts, &context);
    let contract = crate::body_ir::compilation_string_conversion_contract([&program], &loaves, &Default::default())
        .ok_or("no conversion contract")?;
    assert!(
        matches!(contract, StringConversionContract::Selected(_)),
        "{contract:?}"
    );
    module.string_conversion_contract = contract;
    let plan = super::borrowed_plans::lower_modules(ADOPTER, std::slice::from_ref(&module))?;
    assert!(
        plan.functions
            .iter()
            .all(|function| !function.name.starts_with("__incan_string_try_from")),
        "an adopter has no automatic conversion root"
    );
    Ok(())
}
