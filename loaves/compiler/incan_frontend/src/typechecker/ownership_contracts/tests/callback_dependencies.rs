//! Project the selected Data callback's result and value input under both source identities.

use incan_lang::lang::standard_packages::standard_package_namespace_policy;
use incan_semantics_core::{IncanInputAccess, SymbolOrigin};

use super::{InputFlow, TypeChecker};

const DATA: &str = "incan_stdlib_data";
const SELECT: &str = r#"
enum TomlError:
    InvalidPath

def exercise[T](
    text: Borrowed[str],
    select: Callable[(Borrowed[str]) -> Result[T, TomlError]],
    proof: Owned[int] = 0,
) -> Result[Option[T], TomlError]:
    return Ok(Some(select(text)?))
"#;
const BORROWED_RESULT: &str = r#"
class View:
    pub value: Borrowed[str]

def exercise(text: Borrowed[str], select: Callable[(Borrowed[str]) -> Result[View, str]], proof: Owned[int] = 0) -> Result[int, str]:
    selected = select(text)?
    return Ok(len(selected.value))
"#;
const TEXT: &str = r#"
def exercise(base: Borrowed[str], select: Callable[(str) -> Result[int, str]], proof: Owned[int] = 0) -> Result[int, str]:
    selected = base + "/x"
    result = select(selected)
    return result
"#;

/// A checked callback keeps its result and moves whole text in both profiles. No profile grants a borrowed result
/// without a source or access to a local after its transfer.
#[test]
fn callback_result_and_transfer_follow_the_selected_header() -> Result<(), Box<dyn std::error::Error>> {
    let reused = TEXT.replace("    return result", "    println(selected)\n    return result");
    for package in [None, Some(DATA)] {
        for (source, code, moves) in [
            (SELECT, None, false),
            (BORROWED_RESULT, Some("INCAN-T0123"), false),
            (TEXT, None, true),
            (&reused, Some("INCAN-T0126"), false),
        ] {
            let checker = checked_as(source, package)?;
            if let Some(code) = code {
                assert!(
                    checker.errors.iter().any(|error| error.stable_code() == Some(code)),
                    "{package:?}: {source}\n{:?}",
                    checker.errors
                );
                continue;
            }
            assert!(checker.errors.is_empty(), "{package:?}: {source}\n{:?}", checker.errors);
            let (owner, state) = checker
                .type_info
                .protocols
                .explicit_input_flow
                .iter()
                .find(|(owner, _)| owner.declaration_name == "exercise")
                .ok_or("missing callback source flow")?;
            assert_eq!(
                matches!(&owner.origin, SymbolOrigin::Package { library, .. } if library == DATA),
                package.is_some()
            );
            let InputFlow::Checked { graph, .. } = state else {
                return Err(format!("{package:?}: callback body has no checked graph: {state:?}").into());
            };
            let selected = graph
                .invocations
                .values()
                .find(|call| call.callee.declaration_name == "select")
                .ok_or("missing selected callback invocation")?;
            let [slot] = selected.arguments.as_slice() else {
                return Err("expected one callback slot".into());
            };
            assert_eq!(
                slot.access,
                if moves {
                    IncanInputAccess::Owned
                } else {
                    IncanInputAccess::Shared
                }
            );
            assert!(checker.type_info.checked_input_body(owner)?.is_some());
        }
    }
    Ok(())
}

/// An identically named binding in a sibling module or a foreign package cannot stand in for the selected callback.
#[test]
fn callback_proof_refuses_a_different_origin() -> Result<(), Box<dyn std::error::Error>> {
    let checker = checked_as(SELECT, Some(DATA))?;
    let (site, selected) = checker
        .type_info
        .protocols
        .explicit_input_calls
        .iter()
        .find(|(_, call)| call.callee.declaration_name == "select")
        .ok_or("missing checked callback selection")?;
    let owner = selected.owner.as_ref().ok_or("callback has no caller identity")?;
    assert!(checker.type_info.checked_input_body(owner)?.is_some());
    for (library, module) in [(DATA, "sibling"), ("foreign_fixture", "toml")] {
        let mut substituted = checker.type_info.clone();
        let mismatched = substituted
            .protocols
            .explicit_input_calls
            .get_mut(site)
            .ok_or("missing callback call fact")?;
        mismatched.callee.origin = SymbolOrigin::Package {
            library: library.into(),
            module_path: vec![module.into()],
        };
        assert!(
            substituted.checked_input_body(owner).is_err(),
            "accepted callback fact from {library}::{module}"
        );
    }
    Ok(())
}

/// Use the Data module's lexical name on both routes, toggling only its canonical package identity.
fn checked_as(source: &str, package: Option<&str>) -> Result<TypeChecker, Box<dyn std::error::Error>> {
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let directory = tempfile::tempdir()?;
    let mut checker = TypeChecker::new();
    checker.set_loaves(crate::typechecker::diagnostic_test_support::callable_prelude(
        directory.path(),
    )?);
    checker.set_current_module_path(Some(vec!["toml".into()]));
    checker.set_current_package_identity(package.map(str::to_owned));
    checker.set_own_standard_package(standard_package_namespace_policy(DATA).ok_or("missing Data namespace policy")?);
    if let Err(errors) = checker.check_standard_package_with_imports(&program, &[]) {
        checker.errors = errors;
    }
    Ok(checker)
}
