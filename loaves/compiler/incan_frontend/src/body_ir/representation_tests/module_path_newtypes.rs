//! Newtype constructions reached through a module path lower from their declaration's construction facts (#3852).

use super::{BodyIrContext, ProviderOperationCatalog, TypeChecker};

const LABELS: &str = "pub type Label = newtype str:\n    pub def text(self) -> str:\n        return self.0\n\npub type Positive = newtype int[gt=0]\n\npub type Percent = newtype float:\n    def from_underlying(value: float) -> Result[Percent, ValidationError]:\n        if value < 0.0 or value > 1.0:\n            return Err(ValidationError(\"percent out of range\"))\n        return Ok(Percent(value))\n";

const LOCAL_LABEL: &str = "type Label = newtype int:\n    def from_underlying(value: int) -> Result[Label, ValidationError]:\n        if value < 0:\n            return Err(ValidationError(\"negative\"))\n        return Ok(Label(value))\n";

/// The lowered `main` body of a consumer of `labels`, printed for inspection.
fn lowered_main(consumer_source: &str) -> Result<String, Box<dyn std::error::Error>> {
    let parse = |source: &str| -> Result<crate::ast::Program, String> {
        let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))
    };
    let labels = parse(LABELS)?;
    let consumer = parse(consumer_source)?;
    let consumer_path = vec!["consumer".to_owned()];
    let mut checker = TypeChecker::new();
    checker.set_current_module_path(Some(consumer_path.clone()));
    checker
        .check_test_program_with_imports(&consumer, &[("labels", &labels)])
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
    let module = super::build_body_ir_module(&consumer, &consumer_path, &facts, &context);
    let main = module
        .bodies
        .iter()
        .find(|body| body.name == "main")
        .ok_or("missing consumer main body")?;
    Ok(format!("{main:?}"))
}

/// Each kind of construction fact reaches a construction written through the module path, as through the imported
/// name: the checked hook is called, and a projected newtype value retains instance dispatch.
#[test]
fn module_path_newtype_constructions_lower() -> Result<(), Box<dyn std::error::Error>> {
    for (import, prefix) in [
        ("import labels", "labels."),
        ("from labels import Label, Positive, Percent", ""),
    ] {
        let source = format!(
            "{import}\n\ndef main() -> None:\n    println({prefix}Label(\"a\").text())\n    println({prefix}Label(\"a\").0.starts_with(\"a\"))\n    println({prefix}Positive(2).0)\n    println({prefix}Percent(0.5).0)\n"
        );
        let main = lowered_main(&source)?;
        assert!(!main.contains("Unsupported"), "{import}: {main}");
        assert!(main.contains("NewtypeHookExtract"), "{import}: {main}");
        assert!(main.contains("StartsWith"), "{import}: {main}");
    }
    Ok(())
}

/// A local newtype named like one reached through a module path keeps its own facts, and the module's newtype
/// never borrows the local one's checked hook.
#[test]
fn same_named_newtypes_keep_their_own_facts() -> Result<(), Box<dyn std::error::Error>> {
    let path_only = lowered_main(&format!(
        "import labels\n\n{LOCAL_LABEL}\n\ndef main() -> None:\n    println(labels.Label(\"a\").text())\n"
    ))?;
    assert!(!path_only.contains("Unsupported"), "{path_only}");
    assert!(!path_only.contains("NewtypeHookExtract"), "{path_only}");
    let both = lowered_main(&format!(
        "import labels\n\n{LOCAL_LABEL}\n\ndef main() -> None:\n    println(labels.Label(\"a\").text())\n    println(Label(3).0)\n"
    ))?;
    assert!(!both.contains("Unsupported"), "{both}");
    assert_eq!(both.matches("NewtypeHookExtract").count(), 1, "{both}");
    Ok(())
}
