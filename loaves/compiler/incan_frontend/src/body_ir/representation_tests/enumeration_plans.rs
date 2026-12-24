//! Eager enumeration reads every admitted builtin carrier directly into its indexed result.

/// Keep each checked source's actual item, frozen read and borrow ABI through complete native planning.
pub(super) fn verify_sources() -> Result<(), Box<dyn std::error::Error>> {
    let plan = super::borrowed_plans::lowered(SOURCE)?;
    for path in [
        "enumerate_slice",
        "enumerate_set",
        "enumerate_dict",
        "enumerate_generator_values",
        "enumerate_frozen_list",
        "enumerate_frozen_set",
        "enumerate_frozen_dict",
        "enumerate_frozen_bytes",
        "enumerate_frozen_text",
    ] {
        assert!(
            plan.externals
                .iter()
                .any(|declaration| declaration.path.ends_with(path)),
            "{path}"
        );
    }
    let unresolved = super::borrowed_plans::lowered(
        "def main() -> None:\n    values = []\n    pairs = enumerate(values)\n    values.append(1)\n",
    );
    let error = unresolved.err().ok_or("open enumeration item was not diagnosed")?;
    assert!(error.to_string().contains("Annotate the source collection"), "{error}");
    let lending = super::borrowed_plans::lowered(LENDING_SOURCE);
    let error = lending.err().ok_or("lending enumeration was not diagnosed")?;
    assert!(error.to_string().contains("Implicit iteration cannot prove"), "{error}");
    let loop_source = LENDING_SOURCE.replace(
        "pairs = enumerate(words)\n    assert len(pairs) == 1",
        "for item in words:\n        _ = str(item)",
    );
    let error = super::borrowed_plans::lowered(&loop_source)
        .err()
        .ok_or("lending loop was not diagnosed")?;
    assert!(error.to_string().contains("Implicit iteration cannot prove"), "{error}");
    let next_view = LENDING_SOURCE.replace(
        "def __iter__(mut self) -> Reference[Words] from self:",
        "def __iter__(self) -> Words:",
    );
    let error = super::borrowed_plans::lowered(&next_view)
        .err()
        .ok_or("lending poll was not diagnosed")?;
    assert!(error.to_string().contains("Implicit iteration cannot prove"), "{error}");
    Ok(())
}

const SOURCE: &str = r#"
model Cursor:
    starts: int
    current: int

    def __iter__(mut self) -> Cursor:
        self.starts += 1
        return self

    def __next__(mut self) -> Option[int]:
        if self.current == 0:
            self.current = 1
            return Some(7)
        return None

model Numbers:
    current: int

    def __iter__(self) -> Numbers:
        return self

    def __next__(mut self) -> Option[int]:
        if self.current == 0:
            self.current = 1
            return Some(7)
        return None

const LABELS: FrozenList[str] = ["a", "b"]
const KEYS: FrozenSet[str] = {"a", "b"}
const MAPPING: FrozenDict[str, int] = {"a": 1, "b": 2}
const ROWS: FrozenList[tuple[int, str]] = [(1, "a")]
const TEXT: FrozenStr = "hé"
const DATA: FrozenBytes = b"ab"

def list_values(values: list[str]) -> list[tuple[int, str]]:
    return enumerate(values)

def frozen_values(values: Borrowed[FrozenList[str]]) -> list[tuple[int, str]]:
    return enumerate(values)

def main() -> None:
    mut cursor_state = Cursor(starts=0, current=0)
    assert enumerate(cursor_state) == [(0, 7)]
    assert cursor_state.starts == 1 and cursor_state.current == 0
    assert enumerate(Numbers(current=0)) == [(0, 7)]
    assert len(enumerate([])) == 0
    assert len(enumerate({})) == 0
    empty: list[tuple[int, str]] = enumerate([])
    explicit: list[tuple[int, str]] = std.builtins.enumerate([])
    assert len(explicit) == 0
    assert len(empty) == 0
    empty_keys: list[tuple[int, str]] = enumerate({})
    empty_constructor: list[tuple[int, str]] = enumerate(list())
    assert len(empty_keys) == 0 and len(empty_constructor) == 0
    assert list_values(["a"]) == [(0, "a")]
    assert frozen_values(LABELS) == [(0, "a"), (1, "b")]
    assert enumerate(LABELS) == [(0, "a"), (1, "b")]
    assert enumerate(ROWS) == [(0, (1, "a"))]
    assert len(enumerate(KEYS)) == 2
    assert len(enumerate(MAPPING)) == 2
    assert enumerate(TEXT) == [(0, "h"), (1, "é")]
    assert enumerate(DATA) == [(0, 97), (1, 98)]
    assert len(enumerate({"a", "b"})) == 2
    assert len(enumerate({"a": 1, "b": 2})) == 2
    cursor = (value for value in [4, 5])
    assert enumerate(cursor) == [(0, 4), (1, 5)]
    assert cursor.count() == 0
    assert enumerate((value for value in [(1, "a")])) == [(0, (1, "a"))]
    values: list[u8] = [7, 8]
    pairs: list[tuple[int, u8]] = enumerate(values)
    assert pairs[0][1] == 7
"#;

const LENDING_SOURCE: &str = r#"model Words:
    word: str
    done: bool

    def __iter__(mut self) -> Reference[Words] from self:
        return self

    def __next__(mut self) -> Option[Borrowed[str]] from self.word:
        if self.done:
            return None
        self.done = true
        return Some(self.word)

def main() -> None:
    mut words = Words(word="word", done=false)
    pairs = enumerate(words)
    assert len(pairs) == 1
"#;
