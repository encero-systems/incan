//! A module sealed from its checked rows answers its consumers as the checker-derived seal did, for the facts that seal
//! prepared on the checker: its input contracts, its private storage, and its derive metadata.

use std::sync::Arc;

use super::super::provider_partitions;
use super::{ModuleDependencyInterface, Program, TypeChecker};

/// A derivable trait with the native derive that implements it, a function with an explicit ownership contract, and a
/// public class that stores a private one.
const PROVIDER: &str = concat!(
    "__derives__ = [Show]\n\n",
    "@rust.derive(\"serde::Serialize\")\n",
    "pub trait Show:\n    def show(self) -> str:\n        return \"shown\"\n\n",
    "class Inner:\n    pub values: list[int]\n\n    pub def size(self) -> int:\n        return len(self.values)\n\n",
    "pub class Outer:\n    inner: Inner\n\n    pub def count(self) -> int:\n        return self.inner.size()\n\n",
    "pub def total(values: Borrowed[list[int]], proof: Owned[int] = 0) -> int:\n    mut sum = 0\n",
    "    for value in values:\n        sum = sum + value\n    return sum + proof\n",
    "\npub const ANSWER: int = 6 * 7\n",
    "pub const SUMMARY: str = \"stable\"\n",
    "pub const FORMS: FrozenList[str] = [\"a\", \"b\"]\n",
);

/// The parsed program of `source`.
fn program(source: &str) -> Result<Program, String> {
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))
}

/// A checker that checked `source` as the module `parts`.
fn checked(source: &Program) -> Result<TypeChecker, String> {
    let mut checker = TypeChecker::new();
    checker.set_current_module_path(Some(vec!["parts".to_owned()]));
    checker.register_dependency_module_path_segments("parts", vec!["parts".to_owned()]);
    checker
        .check_test_program(source)
        .map_err(|errors| format!("parts: {errors:?}"))?;
    Ok(checker)
}

/// The namespace of `parts` sealed the checker-derived way, with the preparation that seal does on the checker.
fn sealed_from_checker(checker: &mut TypeChecker, source: &Program) -> Arc<ModuleDependencyInterface> {
    let exports: Arc<[_]> = crate::module::exported_symbols(source).into();
    checker
        .dependency_exports
        .insert("parts".to_owned(), Arc::clone(&exports));
    let module_path = checker.prepare_current_provider_seal("parts", source, true);
    let facts = provider_partitions::partition(checker, std::slice::from_ref(&module_path), &[])
        .pop()
        .unwrap_or_default();
    checker.seal_module_dependency_interface("parts", module_path, exports, true, None, facts)
}

/// Every table that a consumer reads from the namespace sealed from rows holds what the checker-derived seal put there.
#[test]
fn a_namespace_sealed_from_rows_holds_what_the_checker_derived_seal_held() -> Result<(), String> {
    let source = program(PROVIDER)?;
    let mut by_rows = checked(&source)?;
    let from_rows = by_rows.seal_current_module_dependency_interface(
        "parts",
        &source,
        crate::module::exported_symbols(&source).into(),
        true,
    );
    assert!(
        from_rows.checked_rows().is_some(),
        "`parts` was not sealed from its rows"
    );
    let from_checker = sealed_from_checker(&mut checked(&source)?, &source);
    let prepared = [
        "input_contracts",
        "private_borrows",
        "derivable_modules",
        "derivable_trait_identities",
        "module_traits",
        "trait_rust_derive_paths",
    ];
    let empty = from_checker
        .snapshot()
        .tables
        .iter()
        .filter(|table| prepared.contains(&table.name) && table.entries.is_empty())
        .map(|table| table.name)
        .collect::<Vec<_>>();
    assert_eq!(empty, Vec::<&str>::new(), "the provider exercises every prepared table");
    // Tables that differ by route, not by what a consumer reads: the rows route carries the rows it was built from,
    // keeps a derive entry's trait in the identity scope under a key no type name can spell, and writes no record for
    // a module without registry definitions, where the checker route writes an empty one.
    let by_route = ["symbol_rows", "declaration_nominal_scopes", "registry_definitions"];
    let mut differing = Vec::new();
    for (table, other) in from_checker.snapshot().tables.iter().zip(&from_rows.snapshot().tables) {
        if !by_route.contains(&table.name) && table.entries != other.entries {
            differing.push(format!("{}: {:?} / {:?}", table.name, table.entries, other.entries));
        }
    }
    assert_eq!(differing, Vec::<String>::new());
    Ok(())
}

/// A consumer that derives the provider's trait, checked against the provider's source, the checker-derived namespace
/// and the namespace sealed from rows, is refused alike.
#[test]
fn a_consumer_derives_a_provider_trait_alike_through_both_seals() -> Result<(), String> {
    let source = program(PROVIDER)?;
    let from_rows = checked(&source)?.seal_current_module_dependency_interface(
        "parts",
        &source,
        crate::module::exported_symbols(&source).into(),
        true,
    );
    let from_checker = sealed_from_checker(&mut checked(&source)?, &source);
    let consumer = program(concat!(
        "from parts import Show, Outer, total\n\n",
        "@derive(Show)\nmodel Item:\n    x: int\n\n",
        "def main() -> None:\n    println(total([1, 2]))\n    println(Item(x=1).show())\n",
    ))?;
    let empty = program("")?;
    let refusals = |interface: Option<Arc<ModuleDependencyInterface>>| {
        let mut checker = TypeChecker::new();
        checker.set_current_module_path(Some(vec!["main".to_owned()]));
        checker.register_dependency_module_path_segments("parts", vec!["parts".to_owned()]);
        let read = match interface {
            Some(interface) => {
                checker.select_dependency_interfaces(vec![interface]);
                vec![("parts", &empty)]
            }
            None => vec![("parts", &source)],
        };
        let refused = checker.check_test_program_with_imports(&consumer, &read).err();
        refused
            .unwrap_or_default()
            .into_iter()
            .map(|error| error.message)
            .collect::<Vec<_>>()
    };
    let by_source = refusals(None);
    assert_eq!(
        (refusals(Some(from_checker)), refusals(Some(from_rows))),
        (by_source.clone(), by_source)
    );
    Ok(())
}
