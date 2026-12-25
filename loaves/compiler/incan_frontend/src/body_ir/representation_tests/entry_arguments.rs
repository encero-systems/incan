//! A dictionary entry passed as an argument is the entry's place under the loan that produced it, as a returned view
//! passed as an argument is (reference, "Returned views"): each parameter kind gets what the place itself gets.
use super::borrowed_plans::lowered;

/// The checker's refusals of `source`, rendered for assertion messages.
fn refusals(source: &str) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let (_, errors) = crate::typechecker::diagnostic_test_support::checked_source(source, true)?;
    Ok(errors.iter().map(|error| format!("{error:?}")).collect())
}

/// The rendered blocks of the lowered function named `name`.
fn blocks(plan: &incan_lowering::Plan, name: &str) -> Result<String, String> {
    plan.functions
        .iter()
        .find(|function| function.name == name)
        .map(|function| format!("{:?}", function.blocks))
        .ok_or_else(|| format!("missing function {name}"))
}

const ENTRY_ARGUMENTS: &str = r#"
def total(values: list[int]) -> int:
    return len(values)

def grow(mut values: list[int]) -> None:
    values.append(9)

def show(value: int) -> None:
    println(value)

def bump(mut value: int) -> None:
    value += 1

def read_bound(word: str) -> int:
    mut table: dict[str, list[int]] = {}
    lines = table.setdefault(word, [])
    return total(lines)

def grow_bound(mut table: dict[str, list[int]], word: str) -> None:
    mut lines = table.setdefault(word, [])
    grow(lines)

def grow_direct(mut table: dict[str, list[int]], word: str) -> None:
    grow(table.setdefault(word, []))

def count_bound(mut counts: dict[str, int], word: str) -> None:
    count = counts.setdefault(word, 0)
    show(count)
    bump(count)
"#;

/// A plain and a `mut` parameter take a `setdefault` entry, bound or not, as its place: a plain slot reads it, a `mut`
/// slot writes the stored list, and no list is copied out of the dict. A scalar entry copies into scalar slots.
#[test]
fn a_setdefault_entry_passes_as_its_place() -> Result<(), Box<dyn std::error::Error>> {
    let errors = refusals(ENTRY_ARGUMENTS)?;
    assert!(errors.is_empty(), "{errors:?}");
    let plan = lowered(ENTRY_ARGUMENTS)?;
    for name in ["read_bound", "grow_bound", "grow_direct"] {
        let body = blocks(&plan, name)?;
        assert!(!body.contains("clone_list"), "{name}: {body}");
    }
    Ok(())
}

/// An entry of a dict parameter passed to a plain parameter gets what the element itself gets: in a body that declares
/// an explicit ownership contract, both are refused with `INCAN-T0123` until the plain parameter's access is proved.
#[test]
fn an_entry_of_a_parameter_gets_what_its_element_gets() -> Result<(), Box<dyn std::error::Error>> {
    let total = "def total(values: list[int]) -> int:\n    return len(values)\n\n";
    for body in [
        "def f(mut table: dict[str, list[int]], word: str, proof: Owned[int] = 0) -> int:\n    lines = table.setdefault(word, [])\n    return total(lines)\n",
        "def f(mut table: dict[str, list[int]], word: str, proof: Owned[int] = 0) -> int:\n    return total(table[word])\n",
    ] {
        let errors = refusals(&format!("{total}{body}"))?;
        assert!(
            errors.iter().any(|error| error.contains("INCAN-T0123")),
            "{body}\n{errors:?}"
        );
    }
    Ok(())
}

/// An `Owned[T]` parameter moves its argument, which the entry's loan does not grant: refused with `INCAN-T0126`, as
/// for a local bound to a returned view.
#[test]
fn an_owned_parameter_refuses_a_bound_setdefault_entry() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def take(values: Owned[list[int]]) -> int:\n    return len(values)\n\ndef f(mut table: dict[str, list[int]], word: str) -> int:\n    lines = table.setdefault(word, [])\n    return take(lines)\n";
    let errors = refusals(source)?;
    assert!(errors.iter().any(|error| error.contains("INCAN-T0126")), "{errors:?}");
    assert!(!errors.iter().any(|error| error.contains("INCAN-T0123")), "{errors:?}");
    Ok(())
}

/// A lookup payload that cannot be copied, passed to a plain parameter, stays refused with `INCAN-T0118`: the checker
/// cannot yet prove that the parameter is only read, and the payload has no copy to give it.
#[test]
fn a_plain_parameter_refuses_an_uncopyable_lookup_payload() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def numbers() -> Generator[int]:\n    yield 1\n\ndef peek(stream: Generator[int]) -> int:\n    return 0\n\ndef f(streams: dict[str, Generator[int]], key: str) -> int:\n    if let Some(stream) = streams.get(key):\n        return peek(stream)\n    return 0\n";
    let errors = refusals(source)?;
    assert!(errors.iter().any(|error| error.contains("INCAN-T0118")), "{errors:?}");
    assert!(!errors.iter().any(|error| error.contains("INCAN-T0123")), "{errors:?}");
    Ok(())
}

/// An `Owned[T]` parameter cannot take the view `setdefault` returns, bound or not: the call is refused with
/// `INCAN-T0126`, as for a bound entry, instead of being checked and then failing to lower.
#[test]
fn an_owned_parameter_refuses_a_direct_setdefault_entry() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def take(values: Owned[list[int]]) -> int:\n    return len(values)\n\ndef f(mut table: dict[str, list[int]], word: str) -> int:\n    return take(table.setdefault(word, []))\n";
    let errors = refusals(source)?;
    assert!(errors.iter().any(|error| error.contains("INCAN-T0126")), "{errors:?}");
    Ok(())
}

/// No other way of reaching a dict's value moves it out of the dict into an `Owned[T]` parameter: an index, of a
/// parameter, a `mut` parameter or a local, and a `get` payload are each refused.
#[test]
fn an_owned_parameter_takes_no_stored_dict_value() -> Result<(), Box<dyn std::error::Error>> {
    let take = "def take(values: Owned[list[int]]) -> int:\n    return len(values)\n\n";
    for body in [
        "def f(table: dict[str, list[int]], word: str) -> int:\n    return take(table[word])\n",
        "def f(mut table: dict[str, list[int]], word: str) -> int:\n    return take(table[word])\n",
        "def f(word: str) -> int:\n    table = {\"a\": [1]}\n    return take(table[word])\n",
        "def f(table: dict[str, list[int]], word: str) -> int:\n    if let Some(found) = table.get(word):\n        return take(found)\n    return 0\n",
    ] {
        let errors = refusals(&format!("{take}{body}"))?;
        assert!(!errors.is_empty(), "{body}");
    }
    Ok(())
}
