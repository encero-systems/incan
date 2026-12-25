//! What the braces of an f-string interpolation may hold: one expression, optionally followed by a format spec, and
//! nothing else. Each row writes one interpolation and states what the interpolation holds or where it is refused.

use super::{CompileError, Declaration, Expr, FStringFormat, FStringPart, Literal, Statement, lexer, parse};

/// What one interpolation must give.
enum Expect {
    /// The interpolation parses, and the check accepts what it holds.
    Holds(fn(&Expr, &FStringFormat) -> bool),
    /// The interpolation is refused with an error that starts at the first occurrence of `at` inside the braces and
    /// whose message, hint or note contains `says`.
    Refused { at: &'static str, says: &'static str },
    /// The f-string is refused as a whole with an error whose message contains `says`.
    RefusedWhole { says: &'static str },
}

struct InterpolationCase {
    name: &'static str,
    /// The f-string's text between its quotes; it uses single quotes for any string inside it.
    text: &'static str,
    expect: Expect,
}

const PARAMETERS: &str = "def render(a: int, b: int, c: bool, d: dict[str, int]) -> str:\n";

fn ident(expr: &Expr, name: &str) -> bool {
    matches!(expr, Expr::Ident(found) if found == name)
}

const INTERPOLATION_CASES: &[InterpolationCase] = &[
    InterpolationCase {
        name: "two_expressions_with_a_space",
        text: "{a b}",
        expect: Expect::Refused {
            at: "b}",
            says: "found `b`",
        },
    },
    InterpolationCase {
        name: "two_expressions_with_a_comma",
        text: "{a, b}",
        expect: Expect::Refused {
            at: ", b",
            says: "found `,`",
        },
    },
    InterpolationCase {
        name: "an_expression_followed_by_a_keyword",
        text: "{1 if c else 0}",
        expect: Expect::Refused {
            at: "if",
            says: "no conditional expression",
        },
    },
    InterpolationCase {
        name: "an_expression_followed_by_words",
        text: "{1 if 1 2 3 nonsense}",
        expect: Expect::Refused {
            at: "if",
            says: "found `if`",
        },
    },
    InterpolationCase {
        name: "an_unclosed_call",
        text: "{g(a}",
        expect: Expect::Refused {
            at: "}",
            says: "Expected ')'",
        },
    },
    InterpolationCase {
        name: "an_empty_pair_of_braces",
        text: "{}",
        expect: Expect::Refused {
            at: "{}",
            says: "Expected an expression",
        },
    },
    InterpolationCase {
        name: "braces_holding_only_spaces",
        text: "{ }",
        expect: Expect::Refused {
            at: "{ }",
            says: "Expected an expression",
        },
    },
    InterpolationCase {
        name: "a_trailing_operator",
        text: "{a +}",
        expect: Expect::Refused {
            at: "}",
            says: "Expected expression",
        },
    },
    InterpolationCase {
        name: "an_expression_with_spaces_around_it",
        text: "{ a + b }",
        expect: Expect::Holds(|expr, format| {
            matches!(expr, Expr::Binary(..)) && matches!(format, FStringFormat::Display)
        }),
    },
    InterpolationCase {
        name: "an_expression_followed_by_the_debug_spec",
        text: "{a:?}",
        expect: Expect::Holds(|expr, format| ident(expr, "a") && matches!(format, FStringFormat::Debug)),
    },
    InterpolationCase {
        name: "an_expression_followed_by_another_format_spec",
        text: "{a:>5}",
        expect: Expect::Holds(|expr, format| {
            ident(expr, "a") && matches!(format, FStringFormat::Unsupported(spec) if spec == ">5")
        }),
    },
    InterpolationCase {
        name: "the_debug_spec_followed_by_more_text",
        text: "{a:? b}",
        expect: Expect::Refused {
            at: "b}",
            says: "found `b`",
        },
    },
    InterpolationCase {
        name: "an_expression_followed_by_an_equals_sign",
        text: "{a=}",
        expect: Expect::Refused {
            at: "=",
            says: "found `=`",
        },
    },
    InterpolationCase {
        name: "an_expression_followed_by_a_comment",
        text: "{a # note}",
        expect: Expect::Refused {
            at: "#",
            says: "found `#`",
        },
    },
    InterpolationCase {
        name: "an_interpolation_without_its_closing_brace_ends_at_its_line",
        text: "{a",
        expect: Expect::RefusedWhole {
            says: "Unterminated f-string",
        },
    },
    InterpolationCase {
        name: "a_call_wrapped_over_lines_inside_its_parentheses",
        text: "{max(\n    a,\n    b,\n)}",
        expect: Expect::Holds(|expr, _| matches!(expr, Expr::Call(_, _, args) if args.len() == 2)),
    },
    InterpolationCase {
        name: "a_nested_fstring",
        text: "{f'{a}'}",
        expect: Expect::Holds(|expr, _| matches!(expr, Expr::FString(parts) if parts.len() == 1)),
    },
    InterpolationCase {
        name: "a_string_literal_that_holds_a_closing_brace",
        text: "{d['}']}",
        expect: Expect::Holds(|expr, _| {
            matches!(
                expr,
                Expr::Index(base, key)
                    if ident(&base.node, "d")
                        && matches!(&key.node, Expr::Literal(Literal::String(text)) if text == "}")
            )
        }),
    },
];

/// Lex and parse one row's program and return the row's interpolation, or the errors that refuse it.
fn interpolation(source: &str) -> Result<(Expr, FStringFormat), Vec<CompileError>> {
    let tokens = lexer::lex(source)?;
    let program = parse(&tokens)?;
    let Declaration::Function(function) = &program.declarations[0].node else {
        return Err(Vec::new());
    };
    let Statement::Return(Some(value)) = &function.body[0].node else {
        return Err(Vec::new());
    };
    let Expr::FString(parts) = &value.node else {
        return Err(Vec::new());
    };
    parts
        .iter()
        .find_map(|part| match part {
            FStringPart::Expr { expr, format } => Some((expr.node.clone(), format.clone())),
            FStringPart::Literal(_) => None,
        })
        .ok_or_else(Vec::new)
}

/// The text of every message, note and hint of `error`.
fn error_text(error: &CompileError) -> String {
    let mut text = error.message.clone();
    for line in error.hints().iter().chain(error.notes()) {
        text.push('\n');
        text.push_str(line);
    }
    text
}

/// Check one row and describe how it differs from what it expects.
fn check_row(case: &InterpolationCase) -> Option<String> {
    let source = format!("{PARAMETERS}  return f\"{}\"\n", case.text);
    let text_start = source.find(case.text).unwrap_or_default();
    let outcome = interpolation(&source);
    let held = |outcome: &Result<(Expr, FStringFormat), Vec<CompileError>>| match outcome {
        Ok((expr, format)) => format!("accepted, holds {expr:?} with {format:?}"),
        Err(errors) => format!(
            "refused: {:?}",
            errors
                .iter()
                .map(|error| (error_text(error), error.span.start))
                .collect::<Vec<_>>()
        ),
    };
    match (&case.expect, &outcome) {
        (Expect::Holds(check), Ok((expr, format))) if check(expr, format) => None,
        (Expect::Refused { at, says }, Err(errors)) => {
            let at_start = text_start + case.text.find(at).unwrap_or_default();
            match errors.first() {
                Some(error) if error.span.start == at_start && error_text(error).contains(says) => None,
                _ => Some(format!(
                    "expected a refusal at byte {at_start} saying {says:?}; {}",
                    held(&outcome)
                )),
            }
        }
        (Expect::RefusedWhole { says }, Err(errors)) if errors.iter().any(|error| error_text(error).contains(says)) => {
            None
        }
        _ => Some(held(&outcome)),
    }
}

#[test]
fn fstring_interpolation_holds_one_expression_and_its_format_spec() {
    let failures: Vec<String> = INTERPOLATION_CASES
        .iter()
        .filter_map(|case| check_row(case).map(|problem| format!("{} `{}`: {problem}", case.name, case.text)))
        .collect();
    assert!(
        failures.is_empty(),
        "{} interpolation row(s) failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
