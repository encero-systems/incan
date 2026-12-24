//! Trait-owned inputs retain their permissions across implementation spelling and module boundaries.

use super::{OwnershipMode, ResolvedType, TypeChecker, checked};

/// Inherited shared access forbids mutation and transfer even when an implementation writes an ordinary parameter.
#[test]
fn inherited_shared_inputs_enforce_body_permissions() -> Result<(), Box<dyn std::error::Error>> {
    for (body, immutable) in [("value.append(7)", true), ("consume(value)", false)] {
        let source = format!(
            "def consume(value: Owned[list[int]]) -> None:\n    pass\ntrait Observer:\n    def observe(self, value: Borrowed[list[int]]) -> None:\n        pass\nclass Reader with Observer:\n    def observe(self, mut value: list[int]) -> None:\n        {body}\n"
        );
        let checker = checked(&source)?;
        assert!(
            checker.errors.iter().any(|error| if immutable {
                error.message == "Cannot mutate 'value' - parameter is immutable"
            } else {
                error.stable_code() == Some("INCAN-T0126")
            }),
            "{source}: {:?}",
            checker.errors
        );
    }
    Ok(())
}

/// Explicit contrary spellings and competing trait contracts cannot quietly select one ABI by adoption order.
#[test]
fn trait_input_conflicts_are_source_diagnostics() -> Result<(), Box<dyn std::error::Error>> {
    for source in [
        "trait Observer:\n    def observe[T](self, value: Borrowed[T]) -> None:\n        pass\nclass Reader with Observer:\n    def observe[T](self, value: Owned[T]) -> None:\n        pass\n",
        "trait Reader:\n    def use[T](self, value: Borrowed[T]) -> None:\n        pass\ntrait Taker:\n    def use[T](self, value: Owned[T]) -> None:\n        pass\nclass Both with Reader, Taker:\n    def use[T](self, value: T) -> None:\n        pass\n",
    ] {
        let checker = checked(source)?;
        assert!(
            checker
                .errors
                .iter()
                .any(|error| error.stable_code() == Some("INCAN-T0123") && error.message.contains("ownership")),
            "{source}: {:?}",
            checker.errors
        );
    }
    Ok(())
}

/// An inherited generic supertrait contract and a distinct implementation binder close to the implementation's type.
#[test]
fn trait_inputs_close_generics_and_supertraits() -> Result<(), Box<dyn std::error::Error>> {
    for source in [
        "trait Observer[A]:\n    def observe(self, value: Borrowed[A]) -> None:\n        pass\ntrait TextObserver with Observer[str]:\n    def ready(self) -> bool:\n        return true\nclass Reader with TextObserver:\n    def observe(self, value: str) -> None:\n        pass\ndef run() -> None:\n    reader = Reader()\n    text = \"hello\"\n    reader.observe(text)\n    assert len(text) == 5\n",
        "trait Observer:\n    def observe[T](self, value: Borrowed[T]) -> None:\n        pass\nclass Reader with Observer:\n    def observe[U](self, value: U) -> None:\n        pass\ndef run() -> None:\n    reader = Reader()\n    reader.observe(\"hello\")\n",
    ] {
        let checker = checked(source)?;
        assert!(checker.errors.is_empty(), "{source}: {:?}", checker.errors);
        let contract = checker
            .type_info
            .declarations
            .ownership_contracts
            .iter()
            .filter(|(identity, _)| identity.declaration_name == "observe")
            .max_by_key(|(identity, _)| identity.declaration_span.start)
            .map(|(_, contract)| contract)
            .ok_or("missing implementation contract")?;
        assert_eq!(contract.modes[0].mode, OwnershipMode::Borrowed);
    }
    Ok(())
}

/// Imported trait facts remain authoritative when a consumer supplies a plain implementation.
#[test]
fn imported_trait_inputs_are_inherited() -> Result<(), Box<dyn std::error::Error>> {
    let dependency = "pub trait Observes:\n    def observe[T](self, value: Borrowed[T]) -> None:\n        pass\n";
    let source = "from protocols import Observes\nclass Observer with Observes:\n    def observe[T](self, value: T) -> None:\n        pass\ndef run() -> None:\n    observer = Observer()\n    value = \"hello\"\n    observer.observe(value)\n    assert len(value) == 5\n";
    let dependency_tokens = crate::lexer::lex(dependency).map_err(|errors| format!("{errors:?}"))?;
    let dependency = crate::parser::parse(&dependency_tokens).map_err(|errors| format!("{errors:?}"))?;
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = TypeChecker::new();
    checker
        .check_test_program_with_imports(&program, &[("protocols", &dependency)])
        .map_err(|errors| format!("{errors:?}"))?;
    let crate::ast::Declaration::Class(owner) = &program.declarations[1].node else {
        return Err("missing Observer".into());
    };
    let binding = checker
        .type_info
        .declarations
        .method_bindings_by_span
        .get(&owner.methods[0].span)
        .ok_or("missing implementation binding")?;
    let identity = binding.identity.as_ref().ok_or("missing identity")?;
    let contract = checker
        .type_info
        .declarations
        .ownership_contracts
        .get(identity)
        .ok_or("missing imported contract")?;
    assert_eq!(contract.modes[0].mode, OwnershipMode::Borrowed);
    assert!(
        matches!(&binding.params[0].ty, ResolvedType::Generic(name, _) if name == "Borrowed"),
        "{binding:?}"
    );

    // Qualified trait results hide an adopter; they do not declare stored view fields.
    let provider = super::one_type::parsed("pub trait Serialize:\n    def size(self) -> int: ...\n")?;
    for (imports, result) in [
        ("from serde.json import Serialize", "Serialize"),
        ("from serde import json", "json.Serialize"),
        ("import serde", "serde.json.Serialize"),
    ] {
        let source = format!("{imports}\ndef make(value: {result}) -> {result}:\n    return value\n");
        let mut checker = TypeChecker::new();
        checker.register_dependency_module_path_segments("serde_json", vec!["serde".into(), "json".into()]);
        let result =
            checker.check_test_program_with_imports(&super::one_type::parsed(&source)?, &[("serde_json", &provider)]);
        assert!(result.is_ok(), "{source}: {result:?}");
    }
    Ok(())
}

/// Refreshing a dependency must remove its old input contracts, not retain them by stale declaration spans.
#[test]
fn dependency_refresh_replaces_input_contracts() -> Result<(), Box<dyn std::error::Error>> {
    let mut checker = TypeChecker::new();
    for (source, expected) in [
        (
            "pub trait Observes:\n    def observe(self, value: Borrowed[str]) -> None:\n        pass\n",
            1,
        ),
        (
            "pub trait Observes:\n    def observe(self, value: str) -> None:\n        pass\n",
            0,
        ),
    ] {
        let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        checker.import_module(&program, "protocols");
        assert_eq!(checker.dependency_input_contracts.len(), expected);
    }
    Ok(())
}

/// Every concrete owner and explicitly targeted slot retains its own inherited permission.
#[test]
fn trait_input_contracts_cover_nominal_owners_and_targets() -> Result<(), Box<dyn std::error::Error>> {
    for declaration in [
        "model Reader with Observer:\n    marker: int\n    def observe[T](self, value: T) -> None:\n        pass\n",
        "enum Reader with Observer:\n    Ready\n    def observe[T](self, value: T) -> None:\n        pass\n",
        "type Reader = newtype int with Observer:\n    def observe[T](self, value: T) -> None:\n        pass\n",
        "class Reader with Observer, Taker:\n    def observe[T](self, value: T) for Observer -> None:\n        pass\n    def observe[T](self, value: T) for Taker -> None:\n        pass\n",
    ] {
        let source = format!(
            "trait Observer:\n    def observe[T](self, value: Borrowed[T]) -> None:\n        pass\ntrait Taker:\n    def observe[T](self, value: Owned[T]) -> None:\n        pass\n{declaration}"
        );
        let checker = checked(&source)?;
        assert!(checker.errors.is_empty(), "{source}: {:?}", checker.errors);
        let modes: Vec<_> = checker
            .type_info
            .declarations
            .ownership_contracts
            .iter()
            .filter(|(identity, _)| identity.declaration_span.start >= source.len() - declaration.len())
            .flat_map(|(_, contract)| contract.modes.iter().map(|mode| mode.mode))
            .collect();
        assert!(modes.contains(&OwnershipMode::Borrowed), "{source}: {modes:?}");
        if declaration.contains("for Taker") {
            assert!(modes.contains(&OwnershipMode::Owned), "{source}: {modes:?}");
        }
    }
    Ok(())
}

/// Overloads implementing different instantiations inherit only their matching slot, not sibling permissions.
#[test]
fn distinct_trait_instantiations_keep_distinct_input_contracts() -> Result<(), Box<dyn std::error::Error>> {
    let source = "trait Observer[T]:\n    def observe(self, value: Borrowed[T]) -> None: ...\nclass Both with Observer[int], Observer[str]:\n    def observe(self, value: int) -> None:\n        pass\n    def observe(self, value: str) -> None:\n        pass\n";
    let checker = checked(source)?;
    assert!(checker.errors.is_empty(), "{:?}", checker.errors);
    Ok(())
}
