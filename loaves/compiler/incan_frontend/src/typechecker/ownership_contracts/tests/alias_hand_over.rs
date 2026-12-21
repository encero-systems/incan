//! A read-only local alias consumed at its last use hands its source over (RFC 129).

use super::checked;

/// The ownership refusals of one checked program.
fn ownership_errors(source: &str) -> Result<Vec<crate::diagnostics::CompileError>, Box<dyn std::error::Error>> {
    let checker = checked(source)?;
    Ok(checker
        .errors
        .into_iter()
        .filter(|error| matches!(error.stable_code(), Some("INCAN-T0001" | "INCAN-T0123" | "INCAN-T0126")))
        .collect())
}

/// Returning, storing or passing on an alias at its last use moves the parameter it borrows, as moving the
/// parameter itself would; no borrow is still live at that transfer.
#[test]
fn a_consumed_alias_hands_its_source_over_at_its_last_use() -> Result<(), Box<dyn std::error::Error>> {
    let cells = [
        (
            "return",
            "def pass_on(source: Generator[int]) -> Generator[int]:\n    alias = source\n    return alias\n",
        ),
        (
            "annotated",
            "def pass_on(source: Generator[int]) -> Generator[int]:\n    alias: Generator[int] = source\n    return alias\n",
        ),
        (
            "stored",
            "def keep(source: Generator[int]) -> list[Generator[int]]:\n    alias = source\n    held = [alias]\n    return held\n",
        ),
        (
            "branches",
            "def pass_on(source: Generator[int], flag: bool) -> Generator[int]:\n    alias = source\n    if flag:\n        return alias\n    return alias\n",
        ),
    ];
    for (label, source) in cells {
        let checker = checked(source)?;
        assert!(checker.errors.is_empty(), "{label}: {:?}\n{source}", checker.errors);
    }
    Ok(())
}

/// An alias used after a transfer of its value keeps its borrow, and the refusal names that alias rather than an
/// expression nobody wrote.
#[test]
fn a_transfer_before_the_alias_is_used_again_names_the_alias() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def keep(source: Generator[int]) -> list[list[Generator[int]]]:\n    alias = source\n    held = [alias]\n    return [held, [alias]]\n";
    let errors = ownership_errors(source)?;
    let conflict = errors
        .iter()
        .find(|error| error.stable_code() == Some("INCAN-T0001"))
        .ok_or_else(|| format!("missing alias conflict: {errors:?}"))?;
    assert_eq!(
        conflict.message,
        "cannot move `source` while `alias` is still reading it"
    );
    let start = source.find("[alias]").ok_or("missing transfer")? + 1;
    assert_eq!(conflict.span.start, start);
    let related = conflict.related_spans();
    assert_eq!(related.len(), 3, "{conflict:?}");
    assert_eq!(source.get(related[0].span.start..related[0].span.end), Some("source"));
    assert_eq!(related[0].label, "`alias` reads `source` from here");
    assert_eq!(related[1].label, "`source` is moved here");
    assert_eq!(related[2].span.start, source.rfind("alias").ok_or("missing later use")?);
    assert_eq!(related[2].label, "`alias` is used again here");
    assert_eq!(
        conflict.hints(),
        [
            "finish using `alias` before moving `source`, or initialize `alias` from `source.clone()` when it should own an independent value"
        ]
    );
    assert!(
        errors
            .iter()
            .all(|error| !error.message.contains("generator expression")),
        "{errors:?}"
    );
    Ok(())
}

/// Another alias of the same source that is still used later keeps the source borrowed through the transfer.
#[test]
fn a_live_sibling_alias_refuses_the_hand_over() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def keep(source: Generator[int]) -> list[list[Generator[int]]]:\n    first = source\n    second = source\n    held = [second]\n    return [held, [first]]\n";
    let errors = ownership_errors(source)?;
    let conflict = errors
        .iter()
        .find(|error| error.stable_code() == Some("INCAN-T0001"))
        .ok_or_else(|| format!("missing sibling conflict: {errors:?}"))?;
    assert_eq!(
        conflict.message,
        "cannot move `source` while `first` is still reading it"
    );
    assert_eq!(
        conflict.span.start,
        source.find("[second]").ok_or("missing transfer")? + 1
    );
    Ok(())
}

/// Reading the source after the hand-over reads a moved value.
#[test]
fn the_source_is_moved_after_the_hand_over() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def keep(source: Generator[int]) -> list[list[Generator[int]]]:\n    alias = source\n    held = [alias]\n    return [held, [source]]\n";
    let errors = ownership_errors(source)?;
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].stable_code(), Some("INCAN-T0126"));
    assert_eq!(
        errors[0].message,
        "This storage may already have been moved on a path reaching this operation"
    );
    assert_eq!(
        errors[0].span.start,
        source.rfind("source").ok_or("missing later read")?
    );
    Ok(())
}

/// A writable alias of a read-only parameter stays refused (RFC 129), and the refusal names the alias and the two
/// spellings that run: a copy of the value, or a writable parameter.
#[test]
fn a_writable_alias_of_a_read_only_parameter_names_both_spellings() -> Result<(), Box<dyn std::error::Error>> {
    let source = "pub def total(extra: int) -> int:\n    mut sum = extra\n    sum += 1\n    return sum\n";
    let errors = ownership_errors(source)?;
    let [refusal] = errors.as_slice() else {
        return Err(format!("expected one refusal: {errors:?}").into());
    };
    assert_eq!(refusal.stable_code(), Some("INCAN-T0126"));
    let hints = refusal.hints().join("\n");
    for spelling in ["`sum`", "`mut sum = extra.clone()`", "`def total(mut extra: int)`"] {
        assert!(hints.contains(spelling), "the hint omits {spelling}: {hints}");
    }
    Ok(())
}
