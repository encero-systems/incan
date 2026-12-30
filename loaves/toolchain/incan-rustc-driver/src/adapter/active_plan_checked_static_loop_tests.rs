//! Execute admitted whole-loop loans and the cleanup edges that release their static guards.

/// A read-only body observes each builtin form; later writes prove that its loop guard was released.
const LOOPS: &str = r#"
static ROWS: list[str] = ["a", "bb", "ccc"]
static OTHER: list[str] = ["x", "yy"]
static TABLE: dict[str, int] = {"a": 1, "bb": 2}
static KEYS: set[str] = {"a", "bb"}
static TEXT: str = "aé"

def again() -> int:
    return len(ROWS)

def read() -> int:
    mut total = 0
    for row in ROWS:
        total += len(row) + again()
    return total

def forms() -> int:
    mut total = 0
    for row in ROWS[1:]:
        total += len(row)
    for row in ROWS[::-1]:
        total += len(row)
    for i, row in enumerate(ROWS):
        total += i + len(row)
    for left, right in zip(ROWS, OTHER):
        total += len(left) + len(right)
    for left in OTHER:
        for right in OTHER:
            total += len(left) + len(right)
    for key in TABLE:
        total += len(key)
    for key in TABLE.keys():
        total += len(key)
    for value in TABLE.values():
        total += value
    for key in KEYS:
        total += len(key)
    for scalar in TEXT:
        total += len(scalar)
    lengths = [len(row) for row in ROWS]
    total += len(lengths)
    for pair in enumerate(ROWS):
        total += pair[0] + len(pair[1])
    for pair in zip(ROWS, OTHER):
        total += len(pair[0]) + len(pair[1])
    for row in sorted(ROWS):
        total += len(row)
    for row in ROWS.iter():
        total += len(row)
    for part in TEXT.split("é"):
        total += len(part)
    keyed = {len(row): len(row) for row in ROWS}
    total += len(keyed)
    return total

def retained() -> str:
    mut kept = ""
    for row in ROWS:
        kept = row
    return kept

def broken() -> int:
    mut total = 0
    for row in ROWS:
        if len(row) == 1:
            continue
        total += len(row)
        break
    return total

def returned() -> int:
    for row in ROWS:
        return len(row)
    return 0

def failed() -> Result[int, str]:
    return Err("expected")

def propagated() -> Result[int, str]:
    for row in ROWS:
        size = len(row)
        result = failed()?
        return Ok(size + result)
    return Ok(0)

def snapshot() -> int:
    mut total = 0
    for row in ROWS:
        ROWS.append("later")
        total += len(row)
    return total

def main() -> int:
    assert read() == 15
    assert forms() == 86
    assert broken() == 2
    kept = retained()
    ROWS.append("d")
    assert kept == "ccc"
    assert returned() == 1
    ROWS.append("e")
    assert propagated().is_err()
    ROWS.append("f")
    assert snapshot() == 9
    assert len(ROWS) == 12
    println("static loops: 15 86 2 1 error 9 12")
    return 0
"#;

/// The loop, its nested callee, break, continue, return and Result propagation all use real guarded native storage.
#[test]
fn checked_static_loops_release_their_guards() -> Result<(), Box<dyn std::error::Error>> {
    super::super::super::program_tests::verify_checked_program(LOOPS, "static-loop-guards")?;
    super::super::super::program_tests::verify_checked_program(TASKS, "static-loop-tasks")
}

/// Generator readers lend the str items of a static list, dictionary and slice through the runtime's unsafe
/// borrowed-item helpers. Each helper is a re-export of a definition in a private module, so the signature check
/// must admit it by its definition rather than by the visible re-export path.
const GENERATORS: &str = r#"
static ROWS: list[str] = ["a", "bb", "ccc"]
static TABLE: dict[str, int] = {"a": 1}

def main() -> int:
    mut total = 0
    listed = (len(row) for row in ROWS)
    for value in listed:
        total += value
    keyed = (len(key) for key in TABLE)
    for value in keyed:
        total += value
    tail = (len(row) for row in ROWS[1:])
    for value in tail:
        total += value
    assert total == 12
    ROWS.append("d")
    assert len(ROWS) == 4
    println("static generators: 12 4")
    return 0
"#;

/// Borrowed-item generator readers over a static list, dictionary and slice pass the native signature check and run.
#[test]
fn static_generator_readers_lend_borrowed_items() -> Result<(), Box<dyn std::error::Error>> {
    super::super::super::program_tests::verify_checked_program(GENERATORS, "static-generator-items")
}

/// Noncapturing task callbacks acquire independent shared guards and may recursively observe the same static.
const TASKS: &str = r#"
from rust::std::thread import spawn

static ROWS: list[str] = ["a", "bb", "ccc"]

def again() -> int:
    return len(ROWS)

def measure() -> int:
    mut total = 0
    for row in ROWS:
        total += len(row) + again()
    return total

def main() -> int:
    first = spawn(() => measure())
    second = spawn(() => measure())
    match first.join():
        Ok(value) => assert value == 15
        Err(_) => assert false
    match second.join():
        Ok(value) => assert value == 15
        Err(_) => assert false
    ROWS.append("done")
    assert len(ROWS) == 4
    println("concurrent loops: 15 15 4")
    return 0
"#;
