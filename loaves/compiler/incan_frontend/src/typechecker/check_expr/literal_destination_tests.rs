//! A literal that needs a destination finds it in an `Option` or union destination: a decimal literal takes the one
//! decimal member, an unsuffixed float literal the one `f32` member, and a bytes literal the one frozen bytes member,
//! as an integer literal takes the one numeric member and a string literal the one frozen string member.

use crate::typechecker::TypeChecker;

/// The message of each error the checker refuses `source` with; none when it passes.
fn refusals(source: &str) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = TypeChecker::new();
    Ok(match checker.check_test_program(&program) {
        Ok(()) => Vec::new(),
        Err(errors) => errors.into_iter().map(|error| error.message).collect(),
    })
}

/// Verify that decimal, float and bytes literals are accepted at a union or `Option` destination that holds one
/// member of their kind, as a declared value, a returned value and an argument.
#[test]
fn literals_take_the_one_member_of_their_kind() -> Result<(), Box<dyn std::error::Error>> {
    for source in [
        "def price() -> int | decimal[5, 2]:\n    value: int | decimal[5, 2] = 19.99d\n    return value\n",
        "def price() -> Option[decimal[5, 2]]:\n    return 19.99d\n",
        "def take(value: str | decimal[5, 2]) -> None:\n    pass\n\ndef main() -> None:\n    take(0.5d)\n",
        "def ratio() -> f32 | str:\n    value: f32 | str = 1.5\n    return value\n",
        "def ratio() -> Option[f32]:\n    return -1.5\n",
        "def raw() -> FrozenBytes | int:\n    value: FrozenBytes | int = b\"a\"\n    return value\n",
        "def raw() -> Option[FrozenBytes]:\n    return b\"a\"\n",
    ] {
        assert_eq!(refusals(source)?, Vec::<String>::new(), "{source}");
    }
    Ok(())
}

/// Verify, by the start of each message, that the member a literal takes still bounds it, that a destination with no
/// member of the literal's kind still refuses it, and that a union of two decimal formats is refused where it is
/// written.
#[test]
fn the_member_a_literal_takes_still_bounds_it() -> Result<(), Box<dyn std::error::Error>> {
    let cases = [
        (
            "def price() -> int | decimal[3, 1]:\n    return 19.99d\n",
            "Decimal literal 19.99d has 2 fractional digit(s)",
        ),
        (
            "def price() -> int | str:\n    return 19.99d\n",
            "Decimal literal 19.99d requires a decimal destination",
        ),
        (
            "def ratio() -> Option[f32]:\n    return 1e39\n",
            "Float literal 1e39 does not fit in",
        ),
        (
            "def price() -> decimal[5, 2] | decimal[8, 3]:\n    return 19.99d\n",
            "An anonymous union cannot distinguish multiple decimal precision/scale formats",
        ),
    ];
    for (source, expected) in cases {
        let messages = refusals(source)?;
        assert!(
            messages.iter().any(|message| message.starts_with(expected)),
            "{source}: {messages:?}"
        );
    }
    Ok(())
}
