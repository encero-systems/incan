//! A generator or iterator that reads a local list in place cannot leave the body that owns the list: returned,
//! yielded, or carried out in a tuple or list. Built at the list's last use, it takes the list and leaves freely.

use super::{checked, source_graph};

/// What the flow recorded for `source`'s exits and loans, shown when an expected refusal is missing.
fn flow_report(source: &str) -> String {
    match source_graph(source) {
        Ok(Ok(graph)) => {
            let nodes = graph
                .nodes
                .iter()
                .enumerate()
                .map(|(index, node)| format!("{index}: {:?} {:?} -> {:?}", node.event, node.span, node.successors))
                .collect::<Vec<_>>();
            let loans = graph
                .loans
                .iter()
                .enumerate()
                .map(|(index, loan)| {
                    format!(
                        "{index}: {:?} parent {:?} span {:?}",
                        loan.source, loan.parent, loan.span
                    )
                })
                .collect::<Vec<_>>();
            format!(
                "escapes {:?}\ndependent {:?}\nloans\n{}\nnodes\n{}",
                graph.lazy_escapes,
                graph.dependent_locals,
                loans.join("\n"),
                nodes.join("\n")
            )
        }
        Ok(Err(unavailable)) => format!("no flow: {unavailable:?}"),
        Err(error) => format!("no graph: {error}"),
    }
}

/// The rendered errors of `source`: message, related labels and hints.
fn refusals(source: &str) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let checker = checked(source)?;
    Ok(checker
        .errors
        .iter()
        .map(|error| {
            let related = error
                .related_spans()
                .iter()
                .map(|related| related.label.clone())
                .collect::<Vec<_>>();
            format!(
                "{:?} {} | {} | {}",
                error.stable_code(),
                error.message,
                related.join(" / "),
                error.hints().join(" / ")
            )
        })
        .collect())
}

/// A returned generator whose list is used again after the generator is built would read the list after the
/// function returns; the refusal names the generator, the list and where it ends, and gives both fixes.
#[test]
fn a_returned_generator_over_a_list_used_afterwards_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let found = refusals(
        "def build() -> Generator[str]:\n    inner = [\"a\", \"b\"]\n    g = (y for y in inner)\n    println(len(inner))\n    return g\n",
    )?;
    assert_eq!(
        found.len(),
        1,
        "{found:?}\n{}",
        flow_report(
            "def build() -> Generator[str]:\n    inner = [\"a\", \"b\"]\n    g = (y for y in inner)\n    println(len(inner))\n    return g\n"
        )
    );
    for expected in [
        "Some(\"INCAN-T0001\") `g` cannot be returned: it reads `inner`, which ends when `build` returns",
        "`g` reads `inner` in place from here",
        "`inner` is used again here, so `g` borrows it instead of taking it",
        "`inner` ends when `build` returns",
        "Build `g` after the last use of `inner`, so `inner` moves into it, or return `g.collect()`",
    ] {
        assert!(found[0].contains(expected), "{expected}: {found:?}");
    }
    Ok(())
}

/// Every exit and every reader form: an iterator, a later `for` clause, a list built inside a loop that the next turn
/// reads again, a tuple or list literal carrying the reader, a plain list parameter the body owns, and a reader
/// yielded from a generator function.
#[test]
fn every_exit_of_a_reader_that_borrows_a_local_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    for source in [
        "def build() -> Iterator[int]:\n    inner = [1, 2]\n    it = inner.iter()\n    println(len(inner))\n    return it\n",
        "def build() -> Generator[int]:\n    outer = [10, 20]\n    inner = [1, 2]\n    g = (x + y for x in outer for y in inner)\n    println(len(inner))\n    return g\n",
        "def build() -> tuple[Generator[int], int]:\n    inner = [1, 2]\n    g = (y for y in inner)\n    return (g, len(inner))\n",
        "def build() -> list[Generator[int]]:\n    inner = [1, 2]\n    g = (y for y in inner)\n    println(len(inner))\n    return [g]\n",
        "def build(rounds: int) -> Generator[int]:\n    inner = [1, 2]\n    for _ in range(rounds):\n        g = (y for y in inner)\n        if rounds > 3:\n            return g\n    return (y for y in [0])\n",
        "def build(inner: list[int]) -> Generator[int]:\n    g = (y for y in inner)\n    println(len(inner))\n    return g\n",
        "def build() -> Generator[Generator[int]]:\n    inner = [1, 2]\n    g = (y for y in inner)\n    yield g\n    println(len(inner))\n",
    ] {
        let found = refusals(source)?;
        assert!(
            found
                .iter()
                .any(|error| error.contains("INCAN-T0001") && error.contains("reads `inner`")),
            "{source}\n{found:?}\n{}",
            flow_report(source)
        );
    }
    Ok(())
}

/// A reader built at its list's last use takes the list, so returning it is accepted, as it was before; so is a
/// reader over a `Borrowed` parameter's list, the caller's declared dependency, and a collected result. A plain list
/// parameter is the body's own, as a local is.
#[test]
fn a_reader_that_takes_its_list_or_reads_a_parameter_leaves_freely() -> Result<(), Box<dyn std::error::Error>> {
    for source in [
        "def build() -> Generator[int]:\n    inner = [1, 2]\n    println(len(inner))\n    g = (y for y in inner)\n    return g\n",
        "def build() -> Generator[int]:\n    outer = [10, 20]\n    inner = [1, 2]\n    g = (x + y for x in outer for y in inner)\n    return g\n",
        "def build(inner: Borrowed[list[int]]) -> Generator[int]:\n    g = (y for y in inner)\n    println(len(inner))\n    return g\n",
        "def build() -> list[int]:\n    inner = [1, 2]\n    g = (y for y in inner)\n    println(len(inner))\n    return g.collect()\n",
    ] {
        let found = refusals(source)?;
        assert!(found.is_empty(), "{source}\n{found:?}");
    }
    Ok(())
}
