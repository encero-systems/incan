//! A value read as a truth value must be a `bool` wherever it is read and whatever holds it: a condition, a `while`, an
//! `assert`, `not`, and either side of `and` and `or` refuse a set, a dictionary, a list, a tuple, a text or an int,
//! whether a local or a static holds it, with the one message. A `bool` passes everywhere, and a condition still takes
//! a type with RFC 068 `__bool__`.

use crate::typechecker::TypeChecker;
use crate::typechecker::diagnostic_test_support::callable_prelude;

/// The non-`bool` kinds: the annotation, a value of it, and the type the refusal names.
const KINDS: [(&str, &str, &str); 6] = [
    ("set[str]", "{\"a\"}", "Set[Str]"),
    ("dict[str, int]", "{\"a\": 1}", "Dict[Str, Int]"),
    ("list[str]", "[\"a\"]", "List[Str]"),
    ("tuple[int, int]", "(1, 2)", "Tuple[Int, Int]"),
    ("str", "\"a\"", "Str"),
    ("int", "1", "Int"),
];

/// The places that read a truth value, as one or more lines of `run`'s body around `VALUE`.
const PLACES: [&str; 7] = [
    "    if VALUE:\n        println(\"yes\")",
    "    while VALUE:\n        return",
    "    assert VALUE",
    "    println(not VALUE)",
    "    if VALUE and flag:\n        println(\"yes\")",
    "    if flag and VALUE:\n        println(\"yes\")",
    "    println(flag or VALUE)",
];

/// A module where a local or the static `HELD` holds a value of `kind`, and `run` reads it at `place`.
fn source(annotation: &str, value: &str, place: &str, static_held: bool) -> String {
    if static_held {
        let body = place.replace("VALUE", "HELD");
        format!("static HELD: {annotation} = {value}\n\n\ndef run(flag: bool) -> None:\n{body}\n")
    } else {
        let body = place.replace("VALUE", "held");
        format!("def run(flag: bool) -> None:\n    held: {annotation} = {value}\n{body}\n")
    }
}

/// The messages the checker refuses `source` with; none when it passes.
fn refusals(source: &str) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let mut checker = TypeChecker::new();
    checker.set_loaves(callable_prelude(directory.path())?);
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    Ok(match checker.check_test_program(&program) {
        Ok(()) => Vec::new(),
        Err(errors) => errors.into_iter().map(|error| error.message).collect(),
    })
}

/// Verify that every place refuses every non-`bool` kind, held by a local or a static, once and with the same message.
#[test]
fn a_truth_value_of_another_type_is_refused_wherever_it_is_read() -> Result<(), Box<dyn std::error::Error>> {
    for (annotation, value, named) in KINDS {
        for place in PLACES {
            for static_held in [false, true] {
                let program = source(annotation, value, place, static_held);
                let expected = format!("Type mismatch: expected 'bool', found '{named}'");
                assert_eq!(refusals(&program)?, vec![expected], "refused once:\n{program}");
            }
        }
    }
    Ok(())
}

/// Verify the controls: a `bool`, held by a local or a static, passes every place, and a condition takes `__bool__`.
#[test]
fn a_bool_passes_everywhere_and_a_condition_takes_its_hook() -> Result<(), Box<dyn std::error::Error>> {
    for place in PLACES {
        for static_held in [false, true] {
            let program = source("bool", "True", place, static_held);
            assert_eq!(refusals(&program)?, Vec::<String>::new(), "passes:\n{program}");
        }
    }
    let hooked = "model Flag:\n    pub on: bool\n\n    def __bool__(self) -> bool:\n        return self.on\n\n\n\
                  def run() -> None:\n    flag = Flag(on=True)\n    if flag:\n        println(\"yes\")\n";
    assert_eq!(refusals(hooked)?, Vec::<String>::new(), "a condition calls `__bool__`");
    Ok(())
}
