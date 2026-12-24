//! Other immediate static observers retain the same checked read boundary as formatting and length.

/// A conversion owns its answer once; immediate observations and a proven read-only loop lend their static inputs.
#[test]
fn static_observers_avoid_intermediate_snapshots() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"static TEXT: str = "old"
static ROWS: list[str] = ["a", "bb"]

def converted() -> str:
    return str(TEXT)

def counted() -> int:
    return len(TEXT)

def formatted() -> str:
    return f"{TEXT}:{TEXT}"

def compared(other: str) -> bool:
    return TEXT == other

def change() -> str:
    TEXT = "new"
    return "new"

def compare_changed() -> bool:
    return TEXT == change()

def iterated() -> int:
    mut total = 0
    for row in ROWS:
        total += len(row)
    return total
"#;
    let plan = super::borrowed_plans::lowered(source)?;
    let names = [
        "converted",
        "counted",
        "formatted",
        "compared",
        "compare_changed",
        "iterated",
    ];
    let counts = names
        .iter()
        .map(|name| super::static_reads::copies(&plan, name))
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(counts, [1, 0, 0, 0, 1, 0], "{names:?}");
    Ok(())
}
