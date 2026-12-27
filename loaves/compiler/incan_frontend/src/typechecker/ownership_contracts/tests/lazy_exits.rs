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
/// generator expression over a `Borrowed` parameter's existing snapshot, and a collected result.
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

/// Every carrier of a reader of a caller-owned list needs a declared source; local forwarding cannot erase it.
#[test]
fn borrowed_list_reader_returns_require_a_source() -> Result<(), Box<dyn std::error::Error>> {
    let mut missing = Vec::new();
    for (shape, prefix, result, expression) in [
        ("direct", "", "Iterator[int]", "xs.iter()"),
        ("tuple", "", "tuple[Iterator[int], int]", "(xs.iter(), 0)"),
        ("list", "", "list[Iterator[int]]", "[xs.iter()]"),
        ("option", "", "Option[Iterator[int]]", "Some(xs.iter())"),
        ("result", "", "Result[Iterator[int], str]", "Ok(xs.iter())"),
        (
            "model",
            "model Reader:\n    cursor: Iterator[int]\n\n",
            "Reader",
            "Reader(cursor=xs.iter())",
        ),
        ("enumerate", "", "Iterator[(int, int)]", "xs.iter().enumerate()"),
        ("zip", "", "Iterator[(int, int)]", "xs.iter().zip([10, 20].iter())"),
        ("map", "", "Iterator[int]", "xs.iter().map((x) => x + 1)"),
        ("filter", "", "Iterator[int]", "xs.iter().filter((x) => x > 0)"),
        ("take", "", "Iterator[int]", "xs.iter().take(2)"),
        ("skip", "", "Iterator[int]", "xs.iter().skip(1)"),
        ("chain", "", "Iterator[int]", "xs.iter().chain([4].iter())"),
        ("take_while", "", "Iterator[int]", "xs.iter().take_while((x) => x > 0)"),
        ("skip_while", "", "Iterator[int]", "xs.iter().skip_while((x) => x > 0)"),
        ("flat_map", "", "Iterator[int]", "xs.iter().flat_map((x) => [x, x])"),
        ("batch", "", "Iterator[list[int]]", "xs.iter().batch(2)"),
        ("builtin zip", "", "Iterator[(int, int)]", "zip(xs, [10, 20])"),
    ] {
        let source = format!("{prefix}def gen(xs: list[int]) -> {result}:\n    return {expression}\n");
        let found = refusals(&source)?;
        if found.is_empty() {
            let checker = checked(&source)?;
            missing.push(format!("{shape}: {:?}", super::flow_summary(&checker)));
        }
    }
    for (shape, source) in [
        (
            "reader parameter",
            "def identity(reader: Iterator[int]) -> Iterator[int]:\n    return reader\n",
        ),
        (
            "adapted reader parameter",
            "def identity(reader: Iterator[int]) -> Iterator[int]:\n    return reader.take(2)\n",
        ),
        (
            "list extraction",
            "def gen(xs: list[int]) -> Iterator[int]:\n    return [xs.iter()][0]\n",
        ),
        (
            "option extraction",
            "def gen(xs: list[int]) -> Iterator[int]:\n    return Some(xs.iter()).unwrap_or([0].iter())\n",
        ),
        (
            "local alias",
            "def gen(xs: list[int]) -> Iterator[int]:\n    reader = xs.iter()\n    return reader\n",
        ),
        (
            "two calls",
            "def gen(xs: list[int]) -> Iterator[int]:\n    return xs.iter()\n\ndef forward(xs: list[int]) -> Iterator[int]:\n    return gen(xs)\n",
        ),
        (
            "method field",
            "model Bag:\n    items: list[int]\n\n    def gen(self) -> Iterator[int]:\n        return self.items.iter()\n",
        ),
        (
            "borrowed parameter",
            "def gen(xs: Borrowed[list[int]]) -> Iterator[int]:\n    reader = xs.iter()\n    return reader\n",
        ),
        (
            "closure holding reader",
            "def gen(xs: list[int]) -> Callable[() -> int]:\n    reader = xs.iter()\n    return () => reader.sum()\n",
        ),
        (
            "scope exit",
            "def gen(xs: list[int]) -> Iterator[int]:\n    return xs.iter()\n\ndef make() -> Iterator[int]:\n    values = [1, 2, 3]\n    return gen(values)\n",
        ),
        (
            "append",
            "def gen(xs: list[int]) -> Iterator[int]:\n    return xs.iter()\n\ndef main() -> None:\n    mut values = [1, 2, 3]\n    g = gen(values)\n    for i in range(5000):\n        values.append(i)\n    println(g.take(3).sum())\n",
        ),
    ] {
        let found = refusals(source)?;
        if found.is_empty() {
            let checker = checked(source)?;
            missing.push(format!("{shape}: {:?}", super::flow_summary(&checker)));
        }
    }
    assert!(missing.is_empty(), "accepted without a result source: {missing:?}");
    let originals = include_str!("../../../../tests/fixtures/ownership/lazy_result_sources.incn");
    let found = refusals(originals)?;
    assert!(
        found
            .iter()
            .any(|error| error.contains("INCAN-T0001") && error.contains("xs")),
        "{found:?}"
    );
    declared_reader_sources()?;
    registered_reader_declarations()?;
    Ok(())
}

/// The existing result-source contract admits a valid loan and refuses its invalidation at every caller boundary.
fn declared_reader_sources() -> Result<(), Box<dyn std::error::Error>> {
    let declared = "def gen(xs: Borrowed[list[int]]) -> Iterator[int] from xs:\n    return xs.iter()\n\n";
    for source in [
        format!(
            "{declared}def main() -> None:\n    mut values = [1, 2, 3]\n    g = gen(values)\n    println(g.sum())\n    values.append(4)\n"
        ),
        format!(
            "{declared}def main() -> None:\n    values = [1, 2, 3]\n    g = gen(values).take(2).map((x) => x + 1)\n    println(g.sum())\n"
        ),
        format!(
            "{declared}def forward(xs: Borrowed[list[int]]) -> Iterator[int] from xs:\n    return gen(xs)\n\ndef main() -> None:\n    values = [1, 2, 3]\n    println(forward(values).sum())\n"
        ),
        "def gen(xs: Owned[list[int]]) -> Iterator[int]:\n    return xs.iter()\n".to_owned(),
        "def gen(xs: list[int]) -> Generator[int]:\n    return (x for x in xs)\n".to_owned(),
        "def gen(xs: list[int]) -> Generator[int]:\n    read = () => (x for x in xs)\n    return read()\n".to_owned(),
        "def gen() -> Iterator[int]:\n    read = () => [1, 2, 3].iter()\n    return read()\n".to_owned(),
        "def gen(xs: list[int]) -> Callable[() -> int]:\n    return () => xs.iter().sum()\n".to_owned(),
    ] {
        let found = refusals(&source)?;
        assert!(found.is_empty(), "{source}\n{found:?}");
    }
    for source in [
        format!("{declared}def make() -> Iterator[int]:\n    values = [1, 2, 3]\n    return gen(values)\n"),
        format!("{declared}def main() -> None:\n    mut values = [1, 2, 3]\n    g = gen(values)\n    values.append(4)\n    println(g.sum())\n"),
        format!("{declared}def main() -> None:\n    mut values = [1, 2, 3]\n    g = gen(values).take(2).map((x) => x + 1)\n    values.append(4)\n    println(g.sum())\n"),
        "def wrong(xs: Borrowed[list[int]], other: Borrowed[list[int]]) -> Iterator[int] from xs:\n    return other.iter()\n".to_owned(),
        "def wrong(xs: Borrowed[list[int]], other: Borrowed[list[int]]) -> Iterator[int] from xs:\n    reader = other.iter()\n    return reader\n".to_owned(),
        "model Bag:\n    items: list[int]\n\n    def gen(self) -> Iterator[int]:\n        reader = self.items.iter()\n        return reader\n".to_owned(),
        "model Shadow:\n    count: int\n\n    def chain(self, other: Iterator[int]) -> Iterator[int]:\n        return other\n".to_owned(),
    ] {
        let found = refusals(&source)?;
        assert!(found.iter().any(|error| error.contains("INCAN-T0001")), "{source}\n{found:?}");
    }
    for (body, refused) in [
        ("    println(g.sum())\n    bag.items.append(4)\n", false),
        ("    bag.items.append(4)\n    println(g.sum())\n", true),
    ] {
        let source = format!(
            "model Bag:\n    items: list[int]\n\n    def gen(self) -> Iterator[int] from self.items:\n        return self.items.iter()\n\ndef main() -> None:\n    mut bag = Bag(items=[1, 2, 3])\n    g = bag.gen()\n{body}"
        );
        let found = refusals(&source)?;
        assert_eq!(
            !found.is_empty(),
            refused,
            "{source}\n{found:?}\n{:?}",
            super::flow_summary(&checked(&source)?)
        );
    }
    for body in [
        "    println(g.sum())\n    values.append(4)\n",
        "    values.append(4)\n    println(g.sum())\n",
    ] {
        let source = format!(
            "{declared}def main() -> None:\n    mut values = [1, 2, 3]\n    f = gen\n    g = f(values)\n{body}"
        );
        let found = refusals(&source)?;
        assert!(
            found.iter().any(|error| error.contains("INCAN-T0123")),
            "{source}\n{found:?}"
        );
    }
    reader_callable_and_aggregate_boundaries(declared)?;
    generic_reader_sources(declared)
}

/// Generic results use the selected source slot in both source and published package calls.
fn generic_reader_sources(declared: &str) -> Result<(), Box<dyn std::error::Error>> {
    let keep = "def keep[T](value: T) -> T:\n    return value\n\n";
    for (consumer, refused) in [
        (
            "def main() -> None:\n    mut values = [1, 2, 3]\n    g = keep(gen(values))\n    println(g.sum())\n    values.append(4)\n",
            false,
        ),
        (
            "def main() -> None:\n    mut values = [1, 2, 3]\n    g = keep(gen(values))\n    values.append(4)\n    println(g.sum())\n",
            true,
        ),
        (
            "def make() -> Iterator[int]:\n    values = [1, 2, 3]\n    return keep(gen(values))\n",
            true,
        ),
    ] {
        let source = format!("{declared}{keep}{consumer}");
        let found = refusals(&source)?;
        assert_eq!(
            !found.is_empty(),
            refused,
            "{source}\n{found:?}\n{:?}",
            super::flow_summary(&checked(&source)?)
        );
    }
    let choose = "def choose[T](first: T, second: T) -> T:\n    return first\n\n";
    let source = format!(
        "{declared}{choose}def make() -> Iterator[int]:\n    values = [1, 2, 3]\n    return choose(gen(values), [4].iter())\n"
    );
    let found = refusals(&source)?;
    assert!(!found.is_empty(), "ambiguous generic source accepted: {source}");
    let provider = format!("pub {declared}pub {keep}");
    for (body, refused) in [
        ("    println(g.sum())\n    values.append(4)\n", false),
        ("    values.append(4)\n    println(g.sum())\n", true),
    ] {
        let consumer = format!(
            "from views import gen, keep\n\ndef main() -> None:\n    mut values = [1, 2, 3]\n    g = keep(gen(values)).take(2)\n{body}"
        );
        for (route, checker) in super::one_type::package_consumer_checkers(&provider, &consumer)? {
            assert_eq!(
                !checker.errors.is_empty(),
                refused,
                "{route}: {consumer}\n{:?}",
                checker.errors
            );
        }
    }
    Ok(())
}

/// A callable conversion cannot erase a source, and inferred aggregate storage retains the reader's dependency.
fn reader_callable_and_aggregate_boundaries(declared: &str) -> Result<(), Box<dyn std::error::Error>> {
    let mut missing = Vec::new();
    for source in [
        "model Bag:\n    items: list[int]\n\n    def gen(self) -> Iterator[int] from self.items:\n        return self.items.iter()\n\ndef main() -> None:\n    bag = Bag(items=[1, 2, 3])\n    f = bag.gen\n".to_owned(),
        "def make(xs: Borrowed[list[int]]) -> Iterator[int]:\n    read = () => xs.iter()\n    return read()\n".to_owned(),
        "def make(xs: Borrowed[list[int]]) -> Iterator[int]:\n    read = () => [0].iter().chain(xs.iter())\n    return read()\n".to_owned(),
        format!("{declared}def make(xs: Borrowed[list[int]]) -> Iterator[int]:\n    return [gen(xs)][0]\n"),
        format!("{declared}def main() -> None:\n    mut values = [1, 2, 3]\n    readers = [gen(values)]\n    values.append(4)\n    println(readers[0].sum())\n"),
        format!("{declared}def main() -> None:\n    mut values = [1, 2, 3]\n    reader = Some(gen(values))\n    values.append(4)\n    println(reader.unwrap_or([0].iter()).sum())\n"),
        format!("{declared}def keep[T](value: T) -> T:\n    return value\n\ndef main() -> None:\n    mut values = [1, 2, 3]\n    f = partial keep[Iterator[int]]()\n    g = f(gen(values))\n    values.append(4)\n    println(g.sum())\n"),
        format!("{declared}def keep[T](value: T) -> T:\n    return value\n\ndef main() -> None:\n    mut values = [1, 2, 3]\n    f = partial keep(value=gen(values))\n    g = f()\n    values.append(4)\n    println(g.sum())\n"),
    ] {
        let found = refusals(&source)?;
        if found.is_empty() {
            missing.push(source);
        }
    }
    assert!(missing.is_empty(), "reader sources erased: {missing:?}");
    reader_carrier_dependencies(declared)?;
    let ended = format!(
        "{declared}def main() -> None:\n    mut values = [1, 2, 3]\n    reader = Some(gen(values))\n    println(reader.unwrap_or([0].iter()).sum())\n    values.append(4)\n"
    );
    let found = refusals(&ended)?;
    assert!(found.is_empty(), "ended carrier dependency remained live: {found:?}");
    Ok(())
}

/// Carriers, aggregates and extracted payloads preserve computed source loans until the reader's last use.
fn reader_carrier_dependencies(declared: &str) -> Result<(), Box<dyn std::error::Error>> {
    // ---- Readers carried through ordinary and explicit bodies ----
    let mut failures = Vec::new();
    for signature in ["def main() -> None:", "def main(seed: Owned[int]) -> None:"] {
        for (binding, extraction) in [
            ("reader = Some(gen(values))", "reader.unwrap_or([0].iter())"),
            ("reader = Some(gen(values))", "reader.unwrap()"),
            ("reader = Ok(gen(values))", "reader.unwrap_or([0].iter())"),
            ("reader = Ok(gen(values))", "reader.unwrap()"),
            ("reader = Some(Ok(gen(values)))", "reader.unwrap().unwrap()"),
            ("reader = Some([gen(values)])", "reader.unwrap()[0]"),
            ("reader = Some([gen(values)][0])", "reader.unwrap()"),
            ("reader = [gen(values)]", "reader[0]"),
            ("reader = [gen(values)][0]", "reader"),
            (
                "carrier = Some((gen(values), 0))\n    reader, count = carrier.unwrap()",
                "reader",
            ),
            ("reader = [Some(gen(values))]", "reader[0].unwrap()"),
            ("carrier = (gen(values), 0)\n    reader, count = carrier", "reader"),
            ("reader = Some(gen(values)).unwrap()", "reader"),
            ("reader = Ok(gen(values)).unwrap_or([0].iter())", "reader"),
            ("carrier = Some(gen(values))\n    reader = carrier.unwrap()", "reader"),
            (
                "carrier = Ok(gen(values))\n    reader = carrier.unwrap_or([0].iter())",
                "reader",
            ),
        ] {
            for before_use in [false, true] {
                let mutation = "    values.append(4)\n";
                let source = format!(
                    "{declared}{signature}\n    mut values = [1, 2, 3]\n    {binding}\n{}    println({extraction}.sum())\n{}",
                    if before_use { mutation } else { "" },
                    if before_use { "" } else { mutation },
                );
                let found = refusals(&source)?;
                if found.is_empty() == before_use {
                    failures.push(format!(
                        "{source}\n{found:?}\n{:?}",
                        super::flow_summary(&checked(&source)?)
                    ));
                }
            }
        }
        for (constructor, variant, other) in [
            ("Some", "Some", "None"),
            ("Ok", "Ok", "Err(_)"),
            ("Err", "Err", "Ok(_)"),
        ] {
            for before_use in [false, true] {
                let mutation = "    values.append(4)\n";
                let source = format!(
                    "{declared}{signature}\n    mut values = [1, 2, 3]\n    mut reader = {constructor}(gen(values))\n{}    match reader:\n        {variant}(cursor) => println(cursor.sum())\n        {other} => pass\n{}",
                    if before_use { mutation } else { "" },
                    if before_use { "" } else { mutation },
                );
                let found = refusals(&source)?;
                if found.is_empty() == before_use {
                    failures.push(format!(
                        "{source}\n{found:?}\n{:?}",
                        super::flow_summary(&checked(&source)?)
                    ));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

/// Standard adapters own incoming cursors under their canonical operation contract; method spelling grants nothing.
fn registered_reader_declarations() -> Result<(), Box<dyn std::error::Error>> {
    use incan_lang::lang::{callables, standard_packages, traits};
    let source = r#"
pub trait Iterable[T]:
    def __iter__(self) -> Iterator[T]: ...

    def iter(self) -> Iterator[T]:
        return self.__iter__()

pub trait Iterator[T]:
    def __next__(mut self) -> Option[T]: ...

    def chain(self, other: Iterator[T]) -> Iterator[T]:
        return Chain[T, Self, Iterator[T]](first=self, second=other)

    def zip[U](self, other: Iterator[U]) -> Iterator[tuple[T, U]]:
        return Zip[T, Self, U, Iterator[U]](left=self, right=other)

    def flat_map[U, Expanded with Iterable[U]](self, f: Callable[(T) -> Expanded]) -> Iterator[U]:
        return Flat[T, Self, U, Iterator[U]](source=self, f=(item) => f(item).iter(), current=None)

pub model Flat[T, Source with Iterator[T], U, Inner with Iterator[U]] with Iterator[U]:
    pub source: Source
    pub f: Callable[(T) -> Inner]
    pub current: Option[Inner]

    def __next__(mut self) -> Option[U]:
        return None

pub model Chain[T, First with Iterator[T], Second with Iterator[T]] with Iterator[T]:
    pub first: First
    pub second: Second
    pub marker: Option[T] = None

    def __next__(mut self) -> Option[T]:
        return None

pub model Zip[T, Left with Iterator[T], U, Right with Iterator[U]] with Iterator[tuple[T, U]]:
    pub left: Left
    pub right: Right
    pub marker: Option[T] = None

    def __next__(mut self) -> Option[tuple[T, U]]:
        return None
"#;
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let parsed = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = super::TypeChecker::new();
    let directory = tempfile::tempdir()?;
    checker.set_loaves(crate::typechecker::diagnostic_test_support::callable_prelude(
        directory.path(),
    )?);
    checker.set_own_standard_package(
        standard_packages::standard_package_namespace_policy(callables::PACKAGE).ok_or("standard package policy")?,
    );
    let iterator = traits::as_str(traits::TraitId::Iterator);
    let path = super::TypeChecker::standard_trait_module(iterator).ok_or("iterator module")?;
    checker.set_current_module_path(Some(path[1..].to_vec()));
    checker.set_current_package_identity(Some(callables::PACKAGE.to_owned()));
    let result = checker.check_test_program(&parsed);
    assert!(result.is_ok(), "registered cursor adapters refused: {result:?}");
    let methods = &checker
        .lookup_semantic_trait_info(iterator)
        .ok_or("checked iterator trait")?
        .methods;
    let mut consumer = super::TypeChecker::new();
    consumer.standard_traits.insert(
        iterator.to_owned(),
        checker
            .lookup_semantic_trait_info(iterator)
            .ok_or("checked trait metadata")?
            .clone(),
    );
    for name in ["chain", "zip", "flat_map"] {
        let identity = methods
            .get(name)
            .and_then(|method| method.identity.as_ref())
            .ok_or("method identity")?;
        assert!(
            checker.registered_iterator_source_body(identity),
            "missing source contract: {identity:?}"
        );
        assert!(
            consumer.registered_iterator_source_body(identity),
            "imported source contract lost: {identity:?}"
        );
        let mut other = identity.clone();
        other.declaration_span = super::Span::new(0, 0);
        assert!(
            !checker.registered_iterator_source_body(&other),
            "forged method received a source contract"
        );
    }
    Ok(())
}
