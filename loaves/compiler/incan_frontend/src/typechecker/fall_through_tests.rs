//! A value-returning function whose body can end without a value is refused by the checker with `INCAN-T0155`, at the
//! statement where that path ends; a body whose every path returns, ends in a value, or never ends is accepted.

use crate::typechecker::diagnostic_test_support::checked_source;

/// The code, message, notes and spans of the errors `source` checks with.
fn errors(source: &str) -> Result<Vec<(Option<String>, String, String, crate::ast::Span)>, Box<dyn std::error::Error>> {
    let (_, errors) = checked_source(source, true)?;
    Ok(errors
        .iter()
        .map(|error| {
            (
                error.stable_code().map(str::to_owned),
                error.message.clone(),
                error.notes().join(" / "),
                error.span,
            )
        })
        .collect())
}

/// Assert that `source` is refused once with `INCAN-T0155` for `name`, whose declared type as the checker shows it
/// starts with `declared`, at the text `at`.
fn assert_falls_through(source: &str, name: &str, declared: &str, at: &str) -> Result<(), Box<dyn std::error::Error>> {
    let found = errors(source)?;
    let refused: Vec<_> = found
        .iter()
        .filter(|(code, ..)| code.as_deref() == Some("INCAN-T0155"))
        .collect();
    assert_eq!(refused.len(), 1, "{source}\n{found:?}");
    let (_, message, notes, span) = refused[0];
    assert_eq!(
        message,
        &format!("Function `{name}` can reach the end of its body without returning a value"),
        "{found:?}"
    );
    assert!(notes.contains(&format!("is declared to return `{declared}")), "{notes}");
    assert!(
        source[span.start..span.end].starts_with(at),
        "{:?} at {span:?}",
        &source[span.start..span.end]
    );
    Ok(())
}

/// Assert that `source` checks with no `INCAN-T0155`.
fn assert_ends(source: &str) -> Result<(), Box<dyn std::error::Error>> {
    let found = errors(source)?;
    assert!(
        found.iter().all(|(code, ..)| code.as_deref() != Some("INCAN-T0155")),
        "{source}\n{found:?}"
    );
    Ok(())
}

/// An `if` that returns with no `else` after it leaves the other path with no value, an `Option` result included.
#[test]
fn an_if_with_no_else_at_the_end_falls_through() -> Result<(), Box<dyn std::error::Error>> {
    assert_falls_through(
        "def first(n: int) -> Option[int]:\n    if n > 0:\n        return Some(n)\n",
        "first",
        "Option[Int]",
        "if n > 0",
    )?;
    assert_falls_through(
        "def check(n: int) -> Result[None, str]:\n    if n > 0:\n        return Err(\"big\")\n",
        "check",
        "Result[",
        "if n > 0",
    )
}

/// A `for` loop that returns from inside, and a `while` loop on a condition, can both end.
#[test]
fn a_loop_that_can_end_at_the_end_falls_through() -> Result<(), Box<dyn std::error::Error>> {
    assert_falls_through(
        "def find(n: int) -> int:\n    for i in range(n):\n        if i == 1:\n            return i\n",
        "find",
        "Int",
        "for i in",
    )?;
    assert_falls_through(
        "def count(n: int) -> int:\n    mut i = 0\n    while i < n:\n        i += 1\n",
        "count",
        "Int",
        "while i < n",
    )?;
    assert_falls_through(
        "def count(n: int) -> int:\n    mut i = 0\n    loop:\n        i += 1\n        if i > n:\n            break\n",
        "count",
        "Int",
        "loop",
    )
}

/// A statement match one of whose block arms can end names that arm; one whose every arm leaves is accepted.
#[test]
fn a_match_of_block_arms_one_of_which_can_end_falls_through_at_that_arm() -> Result<(), Box<dyn std::error::Error>> {
    assert_falls_through(
        "def pick(n: int) -> int:\n    match n:\n        1 =>\n            x = 1\n            println(x)\n        _ => return 0\n",
        "pick",
        "Int",
        "1 =>",
    )?;
    assert_ends(
        "def pair(left: Option[int], right: Option[int]) -> Option[int]:\n    match left:\n        Some(a) =>\n            \
match right:\n                Some(b) => return Some(a + b)\n                None => return None\n        None => return None\n",
    )
}

/// A path inside an `if` with an `else` that ends without a value is named at its own last statement.
#[test]
fn a_branch_that_ends_without_a_value_is_named() -> Result<(), Box<dyn std::error::Error>> {
    assert_falls_through(
        "def pick(n: int) -> int:\n    if n > 0:\n        return 1\n    else:\n        mut m = n\n        m += 1\n",
        "pick",
        "Int",
        "m += 1",
    )
}

/// A body that returns on every path, ends in a value, or never reaches its end is accepted, as lowering builds it.
#[test]
fn bodies_whose_every_path_returns_or_never_ends_are_accepted() -> Result<(), Box<dyn std::error::Error>> {
    assert_ends("def next_one(n: int) -> int:\n    n + 1\n")?;
    assert_ends("def pick(n: int) -> int:\n    if n > 0:\n        1\n    else:\n        2\n")?;
    assert_ends("def pick(n: int) -> int:\n    if n > 0:\n        return 1\n    else:\n        return 2\n")?;
    assert_ends("def pick(n: int) -> int:\n    match n:\n        1 => 10\n        _ => return 0\n")?;
    assert_ends(
        "def spin(n: int) -> int:\n    mut i = 0\n    loop:\n        i += 1\n        if i > n:\n            return i\n",
    )?;
    assert_ends(
        "def spin(n: int) -> int:\n    mut i = 0\n    while true:\n        i += 1\n        if i > n:\n            return i\n",
    )?;
    assert_ends("def log(message: str) -> None:\n    println(message)\n")?;
    assert_ends("def stub(n: int) -> int:\n    ...\n")?;
    assert_ends("def stub(n: int) -> int:\n    \"\"\"Return the next number.\"\"\"\n    ...\n")?;
    assert_ends("trait Named:\n    def name(self) -> str:\n        \"\"\"Return the name.\"\"\"\n        ...\n")
}

/// A chain of `isinstance` tests with no `else` whose last test the checker's narrowing proves true leaves no path to
/// the end, as lowering builds it; a chain that leaves a member of the union untested falls through.
#[test]
fn an_isinstance_chain_that_covers_the_union_ends() -> Result<(), Box<dyn std::error::Error>> {
    assert_ends(
        "def text(value: Union[str, int]) -> str:\n    if isinstance(value, str):\n        return value\n    \
         elif isinstance(value, int):\n        return str(value)\n",
    )?;
    assert_ends(
        "def text(value: Union[str, int, bool]) -> str:\n    if isinstance(value, str):\n        return value\n    \
         elif isinstance(value, int):\n        return str(value)\n    elif isinstance(value, bool):\n        \
         return \"flag\"\n",
    )?;
    assert_falls_through(
        "def text(value: Union[str, int, bool]) -> str:\n    if isinstance(value, str):\n        return value\n    \
         elif isinstance(value, int):\n        return str(value)\n",
        "text",
        "Str",
        "if isinstance",
    )
}

/// Separate `if` statements whose `isinstance` tests each return cover the union as an `elif` chain does, a newtype
/// member included: lowering knows the value is the one member left. Any other statement between them, or a member no
/// test covers, leaves a path to the end.
#[test]
fn separate_isinstance_tests_that_cover_the_union_end() -> Result<(), Box<dyn std::error::Error>> {
    assert_ends(
        "def text(value: Union[str, int]) -> str:\n    if isinstance(value, str):\n        return value\n    \
         if isinstance(value, int):\n        return str(value)\n",
    )?;
    assert_ends(
        "type LocalPath = newtype str\n\ndef normalize(value: LocalPath | str) -> LocalPath:\n    \
         if isinstance(value, str):\n        return LocalPath(value)\n    if isinstance(value, LocalPath):\n        \
         return value\n",
    )?;
    assert_falls_through(
        "def text(value: Union[str, int, bool]) -> str:\n    if isinstance(value, str):\n        return value\n    \
         if isinstance(value, int):\n        return str(value)\n",
        "text",
        "Str",
        "if isinstance(value, int)",
    )?;
    assert_falls_through(
        "def text(value: Union[str, int]) -> str:\n    if isinstance(value, str):\n        return value\n    \
         println(\"between\")\n    if isinstance(value, int):\n        return str(value)\n",
        "text",
        "Str",
        "if isinstance(value, int)",
    )
}

/// A block that ends in `assert false` never continues, so a match arm or a branch ending in it leaves no path to the
/// end; an assertion on any other condition continues.
#[test]
fn a_block_ending_in_assert_false_ends() -> Result<(), Box<dyn std::error::Error>> {
    assert_ends(
        "def kind(n: Option[int]) -> int:\n    match n:\n        Some(value) => return value\n        None =>\n            \
         assert false, \"no value\"\n",
    )?;
    assert_ends("def pick(n: int) -> int:\n    if n > 0:\n        return 1\n    else:\n        assert false\n")?;
    assert_falls_through(
        "def pick(n: int) -> int:\n    if n > 0:\n        return 1\n    else:\n        assert n < 0\n",
        "pick",
        "Int",
        "assert n < 0",
    )
}

/// An `if` whose condition lowering folds to a constant runs only the branch it selects: the literal `true`, or a name
/// that the statement just before binds to a literal. A literal `false` branch never runs.
#[test]
fn an_if_on_a_constant_condition_runs_only_the_selected_branch() -> Result<(), Box<dyn std::error::Error>> {
    assert_ends("def one() -> int:\n    if true:\n        return 1\n")?;
    assert_ends("def one() -> int:\n    ready = true\n    if ready:\n        return 1\n")?;
    assert_ends(
        "def one(n: int) -> int:\n    if false:\n        println(\"never\")\n    elif true:\n        return n\n",
    )?;
    assert_falls_through(
        "def one(n: int) -> int:\n    if false:\n        return 1\n",
        "one",
        "Int",
        "if false",
    )
}
