//! A nominal declaration answers what it stores, private declarations included, for every module that reads it.

use std::sync::Arc;

use super::one_type::{consumer_checkers, error_codes, parsed};
use crate::symbols::ResolvedType;
use crate::typechecker::{CheckedNamespaceInterface, TypeChecker};

/// Check `consumer` against the interface restored from the record of its dependency `views`.
fn restored_consumer(provider: &str, consumer: &str) -> Result<TypeChecker, Box<dyn std::error::Error>> {
    let provider = parsed(provider)?;
    let path = vec!["views".to_string()];
    let mut declaring = TypeChecker::default();
    declaring.set_current_module_path(Some(path.clone()));
    declaring
        .check_test_program(&provider)
        .map_err(|errors| format!("{errors:?}"))?;
    let recorded = CheckedNamespaceInterface::from_checked("views", &path, &provider, &declaring)?
        .ok_or("the provider published no namespace")?;
    let restored = CheckedNamespaceInterface::from_wire_value(recorded.wire_value()?)?.installable()?;
    let mut checker = TypeChecker::default();
    checker.register_dependency_module_path_segments("views", path);
    checker.select_dependency_interfaces(vec![restored]);
    if let Err(errors) = checker.check_test_program_with_imports(&parsed(consumer)?, &[("views", &provider)]) {
        checker.errors = errors;
    }
    Ok(checker)
}

/// Whether a type holds a borrow is a fact of its declaration, private storage included. A module that can't resolve a
/// private stored type, or that gets a private type from a signature, sees what a caller in the declaring module sees.
#[test]
fn private_storage_decides_a_loan_in_every_module() -> Result<(), Box<dyn std::error::Error>> {
    let provider = |storage: &str| {
        format!(
            r#"{storage}

pub class Reader:
    pub text: str

pub model Backing:
    pub length: int
    source: Source

    @staticmethod
    pub def of(reader: Borrowed[Reader]) -> Backing{{from}}:
        return Backing(length=1, source={{made}})

pub model Outer:
    pub inner: Backing

pub def opened(reader: Borrowed[Reader]) -> Backing{{from}}:
    return Backing.of(reader)

pub def raw(reader: Borrowed[Reader]) -> Source{{from}}:
    return {{made}}

pub def wrapped(reader: Borrowed[Reader]) -> Outer{{from}}:
    return Outer(inner=Backing.of(reader))

pub def size(value: Borrowed[Backing]) -> int:
    return value.length

pub def raw_size(value: Borrowed[Source]) -> int:
    return 1

pub def outer_size(value: Borrowed[Outer]) -> int:
    return value.inner.length

pub def consume(reader: Owned[Reader]) -> int:
    return len(reader.text)
"#
        )
    };
    let owned = |storage: &str, made: &str| provider(storage).replace("{from}", "").replace("{made}", made);
    let view = |storage: &str, made: &str| {
        provider(storage)
            .replace("{from}", " from reader")
            .replace("{made}", made)
    };
    let moved_while_borrowed = [Some("INCAN-T0126"), Some("INCAN-T0126")];
    let providers: [(&str, String, &[Option<&str>]); 4] = [
        (
            "an owned payload",
            owned("enum Source:\n    Of(str)\n    Empty", "Source.Of(reader.text)"),
            &[],
        ),
        (
            "a view payload",
            view("enum Source:\n    Of(Borrowed[Reader])\n    Empty", "Source.Of(reader)"),
            &moved_while_borrowed,
        ),
        (
            "a view behind a private type alias",
            view(
                "class View:\n    pub reader: Borrowed[Reader]\n\ntype Source = View",
                "View(reader=reader)",
            ),
            &moved_while_borrowed,
        ),
        (
            "an owned payload of a private generic type",
            owned(
                "model Box[T]:\n    pub value: T\n\ntype Source = Box[str]",
                "Box(value=reader.text)",
            ),
            &[],
        ),
    ];
    for (name, provider, expected) in providers {
        for (made, used) in [("opened", "size"), ("raw", "raw_size"), ("wrapped", "outer_size")] {
            let caller = format!(
                "def main() -> int:\n    reader = Reader(text=\"a\")\n    kept = {made}(reader)\n    gone = consume(reader)\n    return gone + {used}(kept)\n"
            );
            let mut declaring = TypeChecker::default();
            if let Err(errors) = declaring.check_test_program(&parsed(&format!("{provider}\n{caller}"))?) {
                declaring.errors = errors;
            }
            assert_eq!(
                error_codes(&declaring),
                expected,
                "{name}, {made}: {:?}",
                declaring.errors
            );
            let consumer = format!("from views import Reader, {made}, {used}, consume\n\n{caller}");
            let mut checkers = consumer_checkers(&provider, &consumer)?;
            checkers.push(("restored", restored_consumer(&provider, &consumer)?));
            for (route, checker) in checkers {
                assert_eq!(
                    error_codes(&checker),
                    expected,
                    "{name}, {made}: {route}: {:?}",
                    checker.errors
                );
            }
        }
    }
    Ok(())
}

/// A type is answered for once its module's forward references name their declarations: a view type declared further
/// down counts, stored directly or behind another type, in the declaring module and in a module that reads it.
#[test]
fn a_view_type_declared_later_counts_as_a_loan() -> Result<(), Box<dyn std::error::Error>> {
    let holders = ["Wrapped", "Kept", "Held", "Chosen", "Parent", "Outer"];
    let source = |field: &str| {
        format!(
            r#"pub type Wrapped = newtype View

pub model Kept:
    view: View

pub class Held:
    view: View

pub enum Chosen:
    Of(View)
    Empty

pub class Parent extends Base:
    pub size: int

pub model Outer:
    pub kept: Kept

pub class Base:
    view: View

pub class View:
    pub reader: {field}

pub class Reader:
    pub text: str
"#
        )
    };
    let consumer = "from views import Wrapped, Kept, Held, Chosen, Parent, Outer\n\ndef main() -> int:\n    return 1\n";
    for (field, expected) in [("Borrowed[Reader]", true), ("Reader", false)] {
        let provider = source(field);
        let mut declaring = TypeChecker::default();
        declaring
            .check_test_program(&parsed(&provider)?)
            .map_err(|errors| format!("{field}: {errors:?}"))?;
        let mut checkers = vec![("declaring", declaring)];
        checkers.extend(consumer_checkers(&provider, consumer)?);
        checkers.push(("restored", restored_consumer(&provider, consumer)?));
        for (route, checker) in checkers {
            assert!(checker.errors.is_empty(), "{field}, {route}: {:?}", checker.errors);
            for name in holders {
                assert_eq!(
                    checker.type_holds_borrow(&ResolvedType::Named(name.to_string())),
                    expected,
                    "{field}, {route}: {name}"
                );
            }
        }
    }
    Ok(())
}

/// Modules that import each other are collected before one of them is checked. A private type there keeps its loan too,
/// whichever module is collected first.
#[test]
fn an_import_cycle_keeps_the_loans_of_its_private_types() -> Result<(), Box<dyn std::error::Error>> {
    let views = "from peer import Reader, View, bump\n\nenum Source:\n    Of(View)\n\npub model Backing:\n    pub length: int\n    source: Source\n\n    @staticmethod\n    pub def of(reader: Borrowed[Reader]) -> Backing{from}:\n        return Backing(length=bump(1), source=Source.Of(View({made})))\n\npub def opened(reader: Borrowed[Reader]) -> Backing{from}:\n    return Backing.of(reader)\n\npub def size(value: Borrowed[Backing]) -> int:\n    return value.length\n";
    let peer = "from views import Backing\n\npub class Reader:\n    pub text: str\n\npub class View:\n    pub {field}\n\npub def bump(value: int) -> int:\n    return value + 1\n\npub def twice(value: Borrowed[Backing]) -> int:\n    return value.length * 2\n\npub def consume(reader: Owned[Reader]) -> int:\n    return len(reader.text)\n";
    let caller = parsed(
        "from peer import Reader, consume\nfrom views import opened, size\n\ndef main() -> int:\n    reader = Reader(text=\"a\")\n    kept = opened(reader)\n    gone = consume(reader)\n    return gone + size(kept)\n",
    )?;
    let moved_while_borrowed = [Some("INCAN-T0126"), Some("INCAN-T0126")];
    let cases: [(&str, [&str; 3], &[Option<&str>]); 2] = [
        ("an owned payload", ["", "text=reader.text", "text: str"], &[]),
        (
            "a view payload",
            [" from reader", "reader=reader", "reader: Borrowed[Reader]"],
            &moved_while_borrowed,
        ),
    ];
    for (name, [from, made, field], expected) in cases {
        let views = parsed(&views.replace("{from}", from).replace("{made}", made))?;
        let peer = parsed(&peer.replace("{field}", field))?;
        for modules in [
            [("views", &views), ("peer", &peer)],
            [("peer", &peer), ("views", &views)],
        ] {
            let configured = || {
                let mut checker = TypeChecker::default();
                for (module, _) in modules {
                    checker.register_dependency_module_path_segments(module, vec![module.to_string()]);
                }
                checker
            };
            let component =
                modules.map(|(module, program)| (module, program, Arc::from(crate::module::exported_symbols(program))));
            let interfaces = configured().build_dependency_interface_component(&component, &modules, true);
            let mut checker = configured();
            checker.select_dependency_interfaces(interfaces);
            if let Err(errors) = checker.check_test_program_with_imports(&caller, &modules) {
                checker.errors = errors;
            }
            assert_eq!(
                error_codes(&checker),
                expected,
                "{name}, {} first: {:?}",
                modules[0].0,
                checker.errors
            );
        }
    }
    Ok(())
}
