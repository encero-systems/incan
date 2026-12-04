//! Inline match arms: an arm holding one statement stays on the arm's line whenever the parser reads that statement
//! as an inline arm body and the line fits, whatever kind of statement it is (#3831), and only then.

use std::collections::HashMap;

use incan_syntax::ast::{Expr, MatchArm, MatchBody, Statement};

use super::{Check, FormatCase, FormatConfig, format_parsed_source_with_config, lexer, parser, run_format_cases};

#[test]
fn inline_match_arm_cases() {
    run_format_cases(INLINE_MATCH_ARM_CASES);
}

const INLINE_MATCH_ARM_CASES: &[FormatCase] = &[
    FormatCase {
        // `scripts/test_relink_driver.incn`: two inline assert arms within 120 columns.
        name: "inline_assert_arms_that_fit_stay_inline",
        source: r#"def check(result: Result[int, str]) -> None:
    match result:
        Ok(_) => assert false, "a candidate's own standard Loaves were withdrawn"
        Err(reason) => assert "expected the disposable seed Loaf link" in reason, reason
"#,
        checks: &[Check::Unchanged, Check::Stable, Check::Parses],
        ..FormatCase::DEFAULT
    },
    FormatCase {
        // The same arm with a message that takes the arm's line past 120 columns goes to the block form, as any arm
        // whose line does not fit does.
        name: "inline_assert_arm_that_does_not_fit_goes_to_block_form",
        source: r#"def check(result: Result[int, str]) -> None:
    match result:
        Err(reason) => assert "expected the disposable seed Loaf link" in reason, f"a relink withdrew the seed: {reason}"
"#,
        checks: &[
            Check::Is(
                r#"def check(result: Result[int, str]) -> None:
    match result:
        Err(reason) =>
            assert "expected the disposable seed Loaf link" in reason, f"a relink withdrew the seed: {reason}"
"#,
            ),
            Check::Stable,
            Check::Parses,
        ],
        ..FormatCase::DEFAULT
    },
    FormatCase {
        name: "inline_arms_of_every_simple_statement_stay_inline",
        source: r#"def total(values: List[int]) -> int:
    mut total = 0
    for value in values:
        match value:
            0 => continue
            1 => break
            2 => pass
            3 => total = value
            4 => let doubled = value * 2
            5 => mut tripled = value * 3
            6 => total += value
            7 => print(value)
            8 => assert value > 0, "value must be positive"
            _ => return value
    return total
"#,
        checks: &[Check::Unchanged, Check::Stable, Check::Parses],
        ..FormatCase::DEFAULT
    },
];

/// The vocab every sample below is parsed with: a statement keyword (`when`), a block keyword (`route`) and an
/// expression-list clause with an item modifier (`query` / `SELECT ... for`).
fn sample_vocab() -> (
    HashMap<String, Vec<incan_vocab::KeywordRegistration>>,
    HashMap<String, Vec<incan_vocab::DslSurface>>,
) {
    let query = incan_vocab::VocabRegistration::new()
        .with_surface(
            incan_vocab::DslSurface::on_import("analytics.query").with_declaration(
                incan_vocab::DeclarationSurface::named("query")
                    .with_clause_body()
                    .with_clause(
                        incan_vocab::ClauseSurface::expr_list("SELECT")
                            .with_expression_item_modifiers([incan_vocab::ExpressionItemModifierSurface::expr("for")])
                            .required(),
                    ),
            ),
        )
        .metadata();
    let flow = incan_vocab::KeywordRegistration {
        activation: incan_vocab::KeywordActivation::OnImport {
            namespace: "flow".to_string(),
        },
        keywords: vec![
            incan_vocab::KeywordSpec::new("when", incan_vocab::KeywordSurfaceKind::ControlFlow),
            incan_vocab::KeywordSpec::block("route"),
        ],
        valid_decorators: Vec::new(),
    };
    let mut keywords = HashMap::new();
    keywords.insert("analytics".to_string(), query.keyword_registrations);
    keywords.insert("flow".to_string(), vec![flow]);
    let mut surfaces = HashMap::new();
    surfaces.insert("analytics".to_string(), query.dsl_surfaces);
    (keywords, surfaces)
}

fn parse_sample(source: &str) -> Result<incan_syntax::ast::Program, String> {
    let (keywords, surfaces) = sample_vocab();
    let tokens = lexer::lex(source).map_err(|errors| format!("lex errors: {errors:?}"))?;
    parser::parse_with_source(&tokens, None, Some(&keywords), Some(&surfaces), source)
        .map_err(|errors| format!("parse errors: {errors:?}"))
}

fn format_sample(source: &str) -> Result<String, String> {
    let program = parse_sample(source)?;
    format_parsed_source_with_config(source, &program, FormatConfig::default())
        .map_err(|error| format!("formatting failed: {error:?}"))
}

/// The first match arm in the program's first function, looking through vocab blocks.
fn first_arm(program: &incan_syntax::ast::Program) -> Option<MatchArm> {
    fn in_statements(statements: &[incan_syntax::ast::Spanned<Statement>]) -> Option<MatchArm> {
        statements.iter().find_map(|statement| match &statement.node {
            Statement::Expr(expr) => match &expr.node {
                Expr::Match(_, arms) => arms.first().map(|arm| arm.node.clone()),
                _ => None,
            },
            Statement::VocabBlock(block) => in_statements(&block.body),
            _ => None,
        })
    }
    program
        .declarations
        .iter()
        .find_map(|declaration| match &declaration.node {
            incan_syntax::ast::Declaration::Function(function) => in_statements(&function.body),
            _ => None,
        })
}

/// The sample of each statement kind in [`STATEMENT_SAMPLES`]. The match names every kind, so a new statement kind
/// does not compile until it has a sample, and the test below then holds the formatter to the parser for it.
fn sample_index(statement: &Statement) -> usize {
    match statement {
        Statement::Assignment(_) => 0,
        Statement::FieldAssignment(_) => 1,
        Statement::IndexAssignment(_) => 2,
        Statement::Return(_) => 3,
        Statement::If(_) => 4,
        Statement::Loop(_) => 5,
        Statement::While(_) => 6,
        Statement::For(_) => 7,
        Statement::Unsafe(_) => 8,
        Statement::Expr(_) => 9,
        Statement::VocabExpressionItem(_) => 10,
        Statement::Assert(_) => 11,
        Statement::Pass => 12,
        Statement::Break(_) => 13,
        Statement::Continue => 14,
        Statement::CompoundAssignment(_) => 15,
        Statement::TupleUnpack(_) => 16,
        Statement::TupleAssign(_) => 17,
        Statement::ChainedAssignment(_) => 18,
        Statement::Surface(_) => 19,
        Statement::VocabBlock(_) => 20,
    }
}

/// Where each sample's arm sits: an ordinary function, or the `SELECT` clause of a `query` block.
const PLAIN: &str = "import pub::flow\n\n\ndef main(value: int) -> None:\n    match value:\n        _ =>\n";
const IN_SELECT: &str = concat!(
    "import pub::analytics\n\n\ndef main(value: int) -> None:\n",
    "    query:\n        SELECT:\n            match value:\n                _ =>\n",
);

/// One block-form arm body of every statement kind, indexed by [`sample_index`], with the prefix it is written under.
const STATEMENT_SAMPLES: &[(&str, &str)] = &[
    (PLAIN, "total = value"),
    (PLAIN, "state.total = value"),
    (PLAIN, "totals[0] = value"),
    (PLAIN, "return value"),
    (PLAIN, "if value > 0:\n    pass"),
    (PLAIN, "loop:\n    break"),
    (PLAIN, "while value > 0:\n    pass"),
    (PLAIN, "for item in items:\n    pass"),
    (PLAIN, "unsafe:\n    pass"),
    (PLAIN, "log(value)"),
    (IN_SELECT, "amount for customer"),
    (PLAIN, "assert value > 0, \"value must be positive\""),
    (PLAIN, "pass"),
    (PLAIN, "break value"),
    (PLAIN, "continue"),
    (PLAIN, "total += value"),
    (PLAIN, "first, second = pair"),
    (PLAIN, "items[0], items[1] = items[1], items[0]"),
    (PLAIN, "first = second = value"),
    (PLAIN, "when value, 1"),
    (PLAIN, "route \"/home\":\n    pass"),
];

/// Writes `body` as the arm's block body, indented one level past the arm.
fn block_arm_source(prefix: &str, body: &str) -> String {
    let arm_indent = prefix
        .lines()
        .last()
        .map_or(0, |line| line.len() - line.trim_start().len());
    let indent = " ".repeat(arm_indent + 4);
    let lines: Vec<String> = body.lines().map(|line| format!("{indent}{line}\n")).collect();
    format!("{prefix}{}", lines.concat())
}

/// Writes the arm's body on the arm's line: its first line follows `=> `, and any further lines keep their place.
fn inline_arm_source(prefix: &str, body: &str) -> String {
    let block = block_arm_source(prefix, body);
    let arm_end = prefix.len() - 1;
    let body_start = block[prefix.len()..]
        .find(|character: char| character != ' ')
        .map_or(block.len(), |offset| prefix.len() + offset);
    format!("{} {}", &block[..arm_end], &block[body_start..])
}

/// The parser reads `body` as the inline body of an arm, as the same kind of statement it is in a block.
fn parser_reads_inline(prefix: &str, body: &str, index: usize) -> bool {
    let Ok(program) = parse_sample(&inline_arm_source(prefix, body)) else {
        return false;
    };
    match first_arm(&program).map(|arm| arm.body) {
        Some(MatchBody::Expr(expr)) => sample_index(&Statement::Expr(expr)) == index,
        Some(MatchBody::Block(statements)) => {
            matches!(statements.as_slice(), [statement] if sample_index(&statement.node) == index)
        }
        None => false,
    }
}

/// For every statement kind, the formatter writes an arm holding it inline exactly when the parser reads it inline:
/// the formatter's inline arms and the parser's `inline_statement` cannot drift apart.
#[test]
fn formatter_writes_an_arm_inline_exactly_when_the_parser_reads_it_inline() {
    let mut failures = Vec::new();
    for (index, (prefix, body)) in STATEMENT_SAMPLES.iter().enumerate() {
        let source = block_arm_source(prefix, body);
        let result = (|| -> Result<(), String> {
            let program = parse_sample(&source)?;
            let statement = match first_arm(&program).map(|arm| arm.body) {
                Some(MatchBody::Block(statements)) if statements.len() == 1 => statements[0].node.clone(),
                other => return Err(format!("expected a block arm of one statement, got {other:?}")),
            };
            if sample_index(&statement) != index {
                return Err(format!("sample parses as another statement kind: {statement:?}"));
            }
            let formatted = format_sample(&source)?;
            let parser_inline = parser_reads_inline(prefix, body, index);
            let formatter_inline = formatted.contains("_ => ");
            if parser_inline != formatter_inline {
                return Err(format!(
                    "parser inline: {parser_inline}, formatter inline: {formatter_inline}\n{formatted}"
                ));
            }
            parse_sample(&formatted)?;
            if format_sample(&formatted)? != formatted {
                return Err(format!("formatting is not stable:\n{formatted}"));
            }
            Ok(())
        })();
        if let Err(problem) = result {
            failures.push(format!("sample {index} `{body}`: {problem}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

/// A surface keyword statement arm stays as written, like any other inline arm.
#[test]
fn surface_keyword_statement_arm_stays_inline() -> Result<(), String> {
    let source = inline_arm_source(PLAIN, "when value, 1");
    let formatted = format_sample(&source)?;
    assert_eq!(formatted, source);
    assert_eq!(format_sample(&formatted)?, formatted);
    Ok(())
}
