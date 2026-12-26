//! A generator's later `for` clause over a list of the enclosing frame reads that list in place, as its first source
//! does (generators.md): the generator keeps a shared dependency on the list until its last use.

use super::checked;

/// Changing the list a later clause iterates while the generator is still used is refused at the change, and the
/// refusal names the list, the clause and both ways out.
#[test]
fn a_change_to_a_later_clause_list_while_the_generator_is_used_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def main() -> None:\n    outer = [10, 20]\n    mut inner = [1, 2]\n    g = (x + y for x in outer for y in inner)\n    inner.append(3)\n    println(g.collect())\n";
    let checker = checked(source)?;
    assert_eq!(checker.errors.len(), 1, "{:?}", checker.errors);
    let conflict = &checker.errors[0];
    assert_eq!(conflict.stable_code(), Some("INCAN-T0001"));
    assert_eq!(conflict.message, "cannot change `inner` while `g` is still reading it");
    let labels: Vec<_> = conflict
        .related_spans()
        .iter()
        .map(|related| (source.get(related.span.start..related.span.end), related.label.as_str()))
        .collect();
    assert!(
        labels.contains(&(Some("inner"), "its later `for` clause iterates `inner` here")),
        "{labels:?}"
    );
    let clause = source.rfind("in inner").ok_or("missing clause")? + "in ".len();
    assert!(
        conflict
            .related_spans()
            .iter()
            .any(|related| related.span.start == clause),
        "the clause's source is named: {labels:?}"
    );
    assert_eq!(
        conflict.hints(),
        ["finish using `g` before changing `inner`, or iterate over `inner.clone()` to use a copy"]
    );
    Ok(())
}

/// The same change after the generator's last use is accepted, and so is an explicit snapshot.
#[test]
fn a_change_after_the_last_use_or_to_a_snapshot_source_is_accepted() -> Result<(), Box<dyn std::error::Error>> {
    for source in [
        "def main() -> None:\n    outer = [10, 20]\n    mut inner = [1, 2]\n    g = (x + y for x in outer for y in inner)\n    println(g.collect())\n    inner.append(3)\n    println(inner)\n",
        "def main() -> None:\n    outer = [10, 20]\n    mut inner = [1, 2]\n    g = (x + y for x in outer for y in inner.clone())\n    inner.append(3)\n    println(g.collect())\n",
    ] {
        let checker = checked(source)?;
        assert!(checker.errors.is_empty(), "{:?}\n{source}", checker.errors);
    }
    Ok(())
}

/// A returned generator reads a parameter's list from a later clause as it does from its first source: a plain list
/// parameter is the callee's own and moves into the generator, and a borrowed one is the result's declared dependency.
/// Neither form is refused, for either clause.
#[test]
fn a_returned_generator_reads_a_parameter_list_in_a_later_clause_as_in_its_first()
-> Result<(), Box<dyn std::error::Error>> {
    for parameter in ["list[int]", "Borrowed[list[int]]"] {
        for generator in ["(y for y in inner)", "(x + y for x in outer for y in inner)"] {
            let source = format!(
                "def build(outer: list[int], inner: {parameter}) -> Generator[int]:\n    return {generator}\n\n\ndef main() -> None:\n    held = [1, 2]\n    println(build([10, 20], held).collect())\n"
            );
            let checker = checked(&source)?;
            assert!(checker.errors.is_empty(), "{:?}\n{source}", checker.errors);
        }
    }
    Ok(())
}
