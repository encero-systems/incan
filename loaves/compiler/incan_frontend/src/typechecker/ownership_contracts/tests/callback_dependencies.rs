//! Project the selected Data callback's result and value input under both source identities.

use incan_lang::lang::standard_packages::standard_package_namespace_policy;
use incan_semantics_core::{IncanInputAccess, SymbolOrigin};

use super::{InputFlow, TypeChecker};

const DATA: &str = "std/data";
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

// The mapped tuple keeps the captured optional model in the same declared result type.
const MAPPED_CAPTURE: &str = r#""""Reduce absent tuple payload inference through Result.map and a match."""

model Memory:
    """The nominal optional payload."""
    peak: int

def measured() -> Result[tuple[int, list[str], Option[Memory]], str]:
    """Return the fully typed measured branch."""
    return Ok((1, ["program"], Some(Memory(peak=2))))

def outputs() -> Result[tuple[int, list[str]], str]:
    """Return the original outputs."""
    return Ok((1, ["program"]))

def choose(flag: bool) -> Result[tuple[int, list[str], Option[Memory]], str]:
    """Both branches return the same declared optional payload."""
    absent: Option[Memory] = None
    result = match flag:
        true => measured()
        false => outputs().map((value) => (value[0], value[1], absent))
    return result

def main() -> None:
    """Use the branch with the absent payload."""
    println(choose(false).is_ok())
    println(choose(true).is_ok())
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

/// Closure results use ordinary move proofs before lowering; repeatability never grants a hidden capture clone,
/// and a borrowed result needs a source contract that closure signatures cannot yet carry.
/// A returned Callable owns its captures independently of whether invoking it consumes them.
#[test]
fn closure_result_ownership_is_checked_before_lowering() -> Result<(), Box<dyn std::error::Error>> {
    let returned = "def exercise(name: str) -> Callable[(int) -> list[str]]:\n    run: Callable[(int) -> list[str]] = (count) => [name.clone() for _ in range(count)]\n    run(1)\n    run(2)\n    return run\n";
    let once = "def exercise() -> str:\n    text = \"owned\"\n    take = () => text\n    return take()\n";
    let borrowed_bytes =
        "def exercise(seed: bytes) -> None:\n    take: Callable[() -> bytes] = () => seed\n    println(len(take()))\n";
    let repeated_bytes = borrowed_bytes.replace("    println(len(take()))", "    take()\n    take()");
    let repeated = once.replace("    return take()", "    first = take()\n    return take()");
    let cloned = "def exercise() -> list[int]:\n    items = [1]\n    take = () => items.clone()\n    first = take()\n    return take()\n";
    let borrowed =
        "def exercise(view: Borrowed[list[int]]) -> None:\n    take = () => view\n    println(len(take()))\n";
    let carried = borrowed
        .replace("() => view", "() => (1, Some(view))")
        .replace("println(len(take()))", "take()");
    let projected = "class Holder:\n    pub items: list[int]\n\ndef exercise() -> list[int]:\n    owner = Holder(items=[1])\n    take = () => owner.items\n    return take()\n";
    let repeated_projection = projected.replace("    return take()", "    first = take()\n    return take()");
    let frozen = "const VALUES: FrozenList[int] = [1]\n\ndef exercise() -> int:\n    values = VALUES\n    take = () => values\n    first = take()\n    return len(take())\n";
    let captured_carrier = "model Memory:\n    peak: int\n\ndef exercise() -> None:\n    absent: Option[Memory] = None\n    take = () => (1, [\"program\"], absent)\n    take()\n";
    let ordinary_observer = "def exercise[T](value: T, predicate: Callable[(T) -> bool]) -> Option[T]:\n    seed = \"owned\"\n    take = () => seed\n    first = take()\n    if predicate(value):\n        return Some(value)\n    return None\n";
    let snapshot =
        "def exercise() -> str:\n    text = \"owned\"\n    take = () => text\n    first = take()\n    return text\n";
    let ordinary_parent = "model Position:\n    line: int\nmodel Token:\n    position: Position\nmodel Failure:\n    position: Position\n\ndef read() -> Result[Token, str]:\n    return Ok(Token(position=Position(line=1)))\n\ndef exercise() -> Result[Failure, str]:\n    token = read()?\n    position = read()?.position\n    take = () => Failure(position=token.position)\n    return Ok(take())\n";
    let constructed = "model Failure:\n    message: str\nmodel Wrapped:\n    path: str\n    cause: Option[Failure]\n\ndef exercise() -> Wrapped:\n    path = \"root\"\n    wrap: Callable[(Failure) -> Wrapped] = (error) => Wrapped(path=path, cause=Some(error))\n    return wrap(Failure(message=\"failed\"))\n";
    let cloned_constructed = constructed.replace("path=path,", "path=path.clone(),").replace(
        "    return wrap(Failure(message=\"failed\"))",
        "    first = wrap(Failure(message=\"first\"))\n    return wrap(Failure(message=\"failed\"))",
    );
    let constructed_field = "model Position:\n    line: int\nclass Token:\n    pub position: Position\nmodel Failure:\n    position: Position\n\ndef exercise() -> Failure:\n    token = Token(position=Position(line=1))\n    wrap = () => Failure(position=token.position)\n    return wrap()\n";
    let through_call = "model Field:\n    shape: str\n\ndef take_field(field: Field) -> Field:\n    return field\n\ndef through_owned(field: Field) -> str:\n    return take_field(field).shape\n\ndef exercise(field: Field) -> str:\n    take = () => through_owned(field)\n    return take()\n";
    for (source, refused) in [
        (returned, false),
        (MAPPED_CAPTURE, false),
        (ordinary_observer, false),
        (snapshot, true),
        (ordinary_parent, false),
        (constructed, false),
        (&cloned_constructed, false),
        (constructed_field, false),
        (borrowed_bytes, false),
        (&repeated_bytes, true),
        (through_call, false),
        (once, false),
        (captured_carrier, false),
        (projected, false),
        (&repeated_projection, true),
        (frozen, false),
        (&repeated, true),
        (cloned, false),
        (borrowed, true),
        (&carried, true),
    ] {
        let checker = super::checked(source)?;
        if refused {
            assert!(
                checker
                    .errors
                    .iter()
                    .any(|error| error.stable_code() == Some("INCAN-T0126")),
                "{source}\n{:?}",
                checker.errors
            );
        } else {
            assert!(
                checker.errors.is_empty(),
                "{source}\n{:?}\nCALLS: {:#?}",
                checker.errors,
                checker.type_info.protocols.explicit_input_calls
            );
        }
    }
    returned_local_result_twins()?;
    mapped_match_edges_are_authenticated()?;
    for source in [
        returned.replace("    run(1)", "    println(name)\n    run(1)"),
        returned.replace("name: str", "name: Borrowed[str]"),
    ] {
        let checker = super::checked(&source)?;
        assert!(!checker.errors.is_empty(), "escaped capture was accepted: {source}");
        assert!(
            checker.errors.iter().any(|error| error
                .hints()
                .iter()
                .any(|hint| hint.contains("before constructing the Callable"))),
            "capture refusal did not explain independent construction storage: {:?}",
            checker.errors
        );
    }
    let checker = super::checked(once)?;
    let closure = checker
        .type_info
        .declarations
        .function_bindings_by_span
        .values()
        .filter_map(|binding| binding.identity.as_ref())
        .find(|identity| crate::closure_body::is_closure(identity))
        .ok_or("missing closure invocation proof")?;
    assert!(
        checker
            .type_info
            .closure_transfers(closure.declaration_span)
            .next()
            .is_some()
    );
    Ok(())
}

/// The result match's source-backed validator must reject omitted branch edges; loading its typed graph alone
/// authenticates the stored identities and does not replace the source execution check.
fn mapped_match_edges_are_authenticated() -> Result<(), Box<dyn std::error::Error>> {
    let checker = super::checked(MAPPED_CAPTURE)?;
    let tokens = crate::lexer::lex(MAPPED_CAPTURE).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let declaration = program.declarations.iter().find(|declaration| {
        matches!(&declaration.node, crate::ast::Declaration::Function(function) if function.name == "choose")
    }).ok_or("missing mapped source declaration")?;
    let crate::ast::Declaration::Function(function) = &declaration.node else {
        return Err("mapped source is not a function".into());
    };
    let owner = checker
        .type_info
        .declarations
        .function_bindings_by_span
        .get(&declaration.span)
        .and_then(|binding| binding.identity.as_ref())
        .ok_or("missing mapped result ownership proof")?;
    let source = super::CallableSource::Function(function);
    let proof = checker
        .type_info
        .checked_input_body(owner)?
        .ok_or("missing mapped proof")?;
    proof.validate_operation_coverage(source)?;
    let mut changed = checker.type_info.clone();
    let Some(InputFlow::Checked { graph, .. }) = changed.protocols.explicit_input_flow.get_mut(owner) else {
        return Err("missing checked mapped result graph".into());
    };
    let branch = graph
        .nodes
        .iter_mut()
        .find(|node| node.successors.len() > 1)
        .ok_or("mapped result has no branch")?;
    branch.successors.pop().ok_or("mapped branch has no edge")?;
    let altered = changed.checked_input_body(owner)?.ok_or("missing altered graph")?;
    assert!(
        altered.validate_operation_coverage(source).is_err(),
        "accepted a match proof with an omitted branch"
    );
    Ok(())
}

/// Captures transferred by closure results are unavailable at construction, including eager error callbacks.
/// Each explicit body clone leaves the enclosing owner available and points the refusal at its later read.
#[test]
fn closure_capture_transfers_precede_later_uses() -> Result<(), Box<dyn std::error::Error>> {
    let header =
        "@derive(Clone)\nmodel Failure:\n    path: str\n    detail: str\n\nclass Holder:\n    pub path: str\n\n";
    let forms = [
        (
            "direct",
            "def exercise(path: str) -> Result[int, Failure]:\n    input: Result[int, str] = Ok(1)\n    mapped = input.map_err((error) => Failure(path=path, detail=error))\n    println(path)\n    return mapped\n",
        ),
        (
            "chained",
            "def read(path: str) -> Result[int, str]:\n    return Ok(len(path))\n\ndef exercise(path: str) -> Result[Failure, Failure]:\n    file = read(path).map_err((error) => Failure(path=path, detail=error))?\n    return Ok(Failure(path=path, detail=str(file)))\n",
        ),
        (
            "method",
            "class Reader:\n    pub path: str\n    @staticmethod\n    pub def read(path: str) -> Result[int, str]:\n        return Ok(len(path))\n    @staticmethod\n    pub def exercise(path: str) -> Result[Reader, Failure]:\n        file = Reader.read(path).map_err((error) => Failure(path=path, detail=error))?\n        return Ok(Reader(path=path))\n",
        ),
        (
            "carrier_clone",
            "def exercise(path: str) -> None:\n    take = () => Some(path).clone()\n    println(path)\n    take()\n",
        ),
        (
            "constructed_clone",
            "def exercise(path: str) -> None:\n    take = () => [path].clone()\n    println(path)\n    take()\n",
        ),
        (
            "observed_constructor",
            "def exercise(path: str) -> None:\n    take = () => len([path])\n    println(path)\n    take()\n",
        ),
        (
            "owned_callable_input",
            "def consume(value: Owned[str]) -> int:\n    return len(value)\n\ndef exercise(path: str) -> None:\n    invoke: Callable[(Owned[str]) -> int] = consume\n    take = () => invoke(path)\n    println(path)\n    take()\n",
        ),
        (
            "bound",
            "def exercise(path: str) -> Result[int, Failure]:\n    input: Result[int, str] = Ok(1)\n    wrap: Callable[(str) -> Failure] = (error) => Failure(path=path, detail=error)\n    println(path)\n    return input.map_err(wrap)\n",
        ),
        (
            "nested",
            "def failure() -> Result[int, str]:\n    return Err(\"failed\")\n\ndef exercise(path: str) -> None:\n    outer = () => failure().map_err((error) => Failure(path=path, detail=error))\n    println(path)\n    outer()\n",
        ),
        (
            "field",
            "def exercise(owner: Holder) -> None:\n    take = () => Failure(path=owner.path, detail=\"field\")\n    println(owner.path)\n    take()\n",
        ),
        (
            "loop",
            "def exercise(path: str) -> None:\n    for index in range(2):\n        take = () => Failure(path=path, detail=\"loop\")\n        take()\n        println(path)\n",
        ),
        (
            "later_closure",
            "def exercise(path: str) -> None:\n    take = () => Failure(path=path, detail=\"first\")\n    later = () => len(path)\n    take()\n    later()\n",
        ),
    ];
    let mut failures = Vec::new();
    for (form, body) in forms {
        for cloned in [false, true] {
            let body = if cloned {
                body.replacen("invoke(path)", "invoke(path.clone())", 1)
                    .replacen("Some(path)", "Some(path.clone())", 1)
                    .replacen("[path]", "[path.clone()]", 1)
                    .replacen("path=path,", "path=path.clone(),", 1)
                    .replacen("path=owner.path,", "path=owner.path.clone(),", 1)
            } else {
                body.into()
            };
            let source = format!("{header}{body}");
            let checker = super::checked(&source)?;
            let valid = if cloned {
                checker.errors.is_empty()
            } else {
                let capture = if form == "field" { "owner" } else { "path" };
                let later_use = if form == "field" {
                    "owner.path"
                } else if form == "later_closure" {
                    "() => len(path)"
                } else {
                    "path"
                };
                checker.errors.iter().any(|error| {
                    error.stable_code() == Some("INCAN-T0126")
                        && error.message.contains(capture)
                        && source.get(error.span.start..error.span.end) == Some(later_use)
                        && error.related_spans().iter().any(|related| {
                            related.span.start < error.span.start
                                && related.label.contains("closure")
                                && related.label.contains(capture)
                        })
                        && error
                            .hints()
                            .iter()
                            .any(|hint| hint.contains(".clone()") && hint.contains("before constructing the Callable"))
                })
            };
            if !valid {
                failures.push(format!("{form} clone={cloned}: {:?}", checker.errors));
            }
        }
    }
    let fresh = "def main() -> None:\n    for index in range(2):\n        text = f\"row{index}\"\n        take = () => text\n        assert take() == f\"row{index}\"\n";
    let checker = super::checked(fresh)?;
    if !checker.errors.is_empty() {
        failures.push(format!("fresh loop captures: {:?}", checker.errors));
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

/// An escaping repeatable local owns its captures for every independently constructed result. Replacing the input
/// by a borrowed source keeps the existing escape refusal, even when the deferred result would clone it.
fn returned_local_result_twins() -> Result<(), Box<dyn std::error::Error>> {
    for (result, expression) in [
        ("str", "name.clone()"),
        ("list[str]", "[name.clone()]"),
        ("Label", "Label(value=name.clone())"),
        ("Option[Result[list[str], str]]", "Some(Ok([name.clone()]))"),
    ] {
        let source = format!(
            "model Label:\n    value: str\n\ndef exercise(name: str) -> Callable[(int) -> {result}]:\n    run: Callable[(int) -> {result}] = (count) => {expression}\n    return run\n"
        );
        let checker = super::checked(&source)?;
        assert!(checker.errors.is_empty(), "{source}\n{:?}", checker.errors);
        // A scalar-only environment may need no retained invocation graph. Authenticate every graph the checker
        // does retain instead of requiring a new flow obligation solely for the test.
        if let Some(owner) = checker
            .type_info
            .protocols
            .explicit_input_flow
            .keys()
            .find(|owner| owner.declaration_name == "exercise")
        {
            assert!(checker.type_info.checked_input_body(owner)?.is_some());
        }
        let borrowed = source.replace("name: str", "name: Borrowed[str]");
        let checker = super::checked(&borrowed)?;
        assert!(
            checker.errors.iter().any(|error| {
                error.stable_code() == Some("INCAN-T0123")
                    || error.message == "Cannot return a callable that borrows 'name'"
            }),
            "borrowed twin lost its escape diagnostic: {borrowed}\n{:?}",
            checker.errors,
        );
    }
    Ok(())
}
