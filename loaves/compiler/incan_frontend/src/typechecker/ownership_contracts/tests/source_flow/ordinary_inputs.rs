//! Settlement obligations for ordinary input reads.

use super::checked;

/// Only an ordinary input without a copy and with a reachable later use needs a settled frame.
#[test]
fn ordinary_input_obligations_require_uncopyable_reuse() -> Result<(), Box<dyn std::error::Error>> {
    let checker = checked(
        r#"def read[T](_value: T) -> int:
    return 1

def read_twice[T](value: T, count: int) -> int:
    let sample = count
    first = read(value)
    return first + read(value) + sample

def read_once[T](value: T, count: int) -> int:
    let sample = count
    return read(value) + sample

def read_copied(value: str, count: int) -> int:
    let sample = count
    first = read(value)
    return first + read(value) + sample

def read_bounded[T with Clone](value: T, count: int) -> int:
    let sample = count
    first = read(value)
    return first + read(value) + sample
"#,
    )?;
    assert!(checker.errors.is_empty(), "{:#?}", checker.errors);
    let pending = checker.type_info.pending_place_checks().collect::<Vec<_>>();
    assert_eq!(pending.len(), 1, "{:#?}", checker.warnings());
    let inputs = pending[0]
        .targets()
        .map(|target| target.declaration_name.as_str())
        .collect::<Vec<_>>();
    assert_eq!(inputs, ["read"]);
    Ok(())
}
