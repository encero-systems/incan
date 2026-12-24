//! One table of union member kinds that the checker and lowering must answer alike: a union is a set element and a
//! dict key exactly when its carrier derives Eq and Hash.

use super::{BodyIrContext, ProviderOperationCatalog};
use crate::typechecker::diagnostic_test_support::checked_source;
use incan_lang::lang::derives::{self, DeriveId};

const DECLARATIONS: &str = "@derive(Eq, Hash)\nmodel Key:\n    id: int\n\nmodel Plain:\n    id: int\n\n@derive(Eq, Hash)\nenum Color:\n    Red\n    Blue\n\nenum Shade:\n    Light\n    Dark\n\n";

/// Each member joined with `int`, and whether such a union hashes.
const MEMBERS: &[(&str, bool)] = &[
    ("str", true),
    ("bool", true),
    ("bytes", true),
    ("i32", true),
    ("u8", true),
    ("decimal[5, 2]", true),
    ("float", false),
    ("f32", false),
    ("f64", false),
    ("tuple[str, bool]", true),
    ("tuple[str, float]", false),
    ("list[str]", true),
    ("list[float]", false),
    ("set[str]", false),
    ("dict[str, int]", false),
    ("Option[str]", true),
    ("Option[float]", false),
    ("Result[str, bool]", true),
    ("Key", true),
    ("Plain", false),
    ("Color", true),
    ("Shade", false),
    ("Callable[() -> int]", false),
];

/// Whether the checker refuses `set[int | member]` for its member lacking Eq or Hash, and the messages it gave.
fn checker_refuses_key(member: &str) -> Result<(bool, Vec<String>), Box<dyn std::error::Error>> {
    let source = format!("{DECLARATIONS}def keep(items: set[int | {member}]) -> int:\n    return len(items)\n");
    let (_, errors) = checked_source(&source, true)?;
    let refused = errors
        .iter()
        .any(|error| error.message.contains("cannot be a set element") && error.message.contains("does not implement"));
    Ok((refused, errors.into_iter().map(|error| error.message).collect()))
}

/// Check `source` with the standard `Callable` declaration published, and lower it.
fn lowered(source: &str) -> Result<incan_lowering::Plan, Box<dyn std::error::Error>> {
    let (checker, errors) = checked_source(source, true)?;
    if !errors.is_empty() {
        return Err(format!("{errors:?}").into());
    }
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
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
    let module = crate::body_ir::build_body_ir_module(&program, &[], &facts, &context);
    super::borrowed_plans::lower_modules(source, std::slice::from_ref(&module))
}

/// Whether the carrier lowering builds for `int | member` derives Eq and Hash.
fn carrier_hashes(member: &str) -> Result<bool, Box<dyn std::error::Error>> {
    let plan = lowered(&format!(
        "{DECLARATIONS}def hold(value: int | {member}) -> int:\n    return 0\n"
    ))?;
    let carrier = plan
        .enums
        .iter()
        .find(|declaration| declaration.source_type.starts_with("Union["))
        .ok_or_else(|| format!("{member}: no union carrier"))?;
    let derived = |derive: DeriveId| carrier.derives.iter().any(|name| name == derives::as_str(derive));
    Ok(derived(DeriveId::Eq) && derived(DeriveId::Hash))
}

/// The checker accepts a union key exactly when lowering derives the carrier's Eq and Hash, and then builds the set.
#[test]
fn the_checker_and_lowering_agree_on_which_unions_hash() -> Result<(), Box<dyn std::error::Error>> {
    let mut disagreements = Vec::new();
    for (member, hashes) in MEMBERS {
        let (refused, messages) = checker_refuses_key(member)?;
        let derived = carrier_hashes(member)?;
        if refused == *hashes || derived != *hashes {
            disagreements.push(format!(
                "{member}: expected {hashes}, checker refused {refused} {messages:?}, carrier hashes {derived}"
            ));
            continue;
        }
        if *hashes {
            let keys = format!(
                "{DECLARATIONS}def keep(items: set[int | {member}], table: dict[int | {member}, int]) -> int:\n    return len(items) + len(table)\n"
            );
            if let Err(error) = lowered(&keys) {
                disagreements.push(format!("{member}: accepted key is refused in lowering: {error}"));
            }
        }
    }
    assert!(disagreements.is_empty(), "{disagreements:#?}");
    Ok(())
}

/// A union nested in a key, or held by a hashed model's field, is checked member by member.
#[test]
fn a_nested_union_with_an_unhashable_member_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    for source in [
        "def keep(items: set[tuple[int | list[float], int]]) -> int:\n    return len(items)\n",
        "@derive(Eq, Hash)\nmodel Holder:\n    value: int | float\n",
    ] {
        let (_, errors) = checked_source(source, true)?;
        assert!(
            errors
                .iter()
                .any(|error| error.message.contains("'Float'") || error.message.contains("'float'")),
            "{source}: {errors:?}"
        );
    }
    Ok(())
}

/// A type parameter in a union key is refused, with or without Eq and Hash bounds, by a message that names it: the
/// union's carrier cannot carry the parameter's bounds, so lowering could not build the key.
#[test]
fn a_union_key_refuses_a_type_parameter_member() -> Result<(), Box<dyn std::error::Error>> {
    for source in [
        "def keep[T with (Eq, Hash)](items: set[int | T]) -> int:\n    return len(items)\n",
        "def keep[T](table: dict[str | T, int]) -> int:\n    return len(table)\n",
        "def keep[T with (Eq, Hash)](items: set[tuple[int | T, int]]) -> int:\n    return len(items)\n",
    ] {
        let (_, errors) = checked_source(source, true)?;
        assert!(
            errors
                .iter()
                .any(|error| error.message.contains("its union member 'T' is a type parameter")),
            "{source}: {errors:?}"
        );
    }
    let (_, errors) = checked_source(
        "def keep[T with (Eq, Hash)](items: set[T]) -> int:\n    return len(items)\n",
        true,
    )?;
    assert!(errors.is_empty(), "{errors:?}");
    Ok(())
}
