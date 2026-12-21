//! Mixed local Result carriers keep an untouched payload lent until their last observer.

use super::IncanType;
use super::lent_reads::{body, settled};

/// Result map observers, owned return boundaries and input-retaining controls.
const SOURCE: &str = r#"def mapped(value: Result[int, str]) -> bool:
    changed = value.map((number) => number + 1)
    return changed.is_err() and value.is_err()

def mapped_error(value: Result[str, int]) -> bool:
    changed = value.map_err((number) => number + 1)
    return changed.is_ok() and value.is_ok()

def ignore(error: str) -> None:
    pass

def inspected(value: Result[int, str]) -> bool:
    changed = value.map((number) => number + 1)
    inspected = changed.inspect_err(ignore)
    return inspected.is_err() and value.is_err()

def inspected_ok(value: Result[str, int]) -> bool:
    changed = value.map_err((number) => number + 1)
    inspected = changed.inspect(ignore)
    return inspected.is_ok() and value.is_ok()

def inspected_lent(value: Result[int, str]) -> bool:
    changed = value.map((number) => number + 1)
    inspected = changed.inspect_err(ignore)
    return inspected.is_err() and changed.is_err() and value.is_err()

def observed(value: Result[int, str]) -> bool:
    return value.is_err()

def forwarded(value: Result[int, str]) -> bool:
    changed = value.map((number) => number + 1)
    return observed(changed) and value.is_err()

def payload(value: Result[int, str]) -> int:
    changed = value.map((number) => number + 1)
    match changed:
        Ok(number) => return number
        Err(error) => return len(error)

def chained(value: Result[int, str]) -> bool:
    changed = value.and_then((number) => Ok(number + 1))
    return changed.is_err() and value.is_err()

def recovered(value: Result[str, int]) -> bool:
    changed = value.or_else((number) => Err(number + 1))
    return changed.is_ok() and value.is_ok()

def escaped(value: Result[int, str]) -> Result[int, str]:
    return value.map((number) => number + 1)

def changed_source(mut value: Result[int, str]) -> bool:
    changed = value.map((number) => number + 1)
    value = Ok(9)
    return changed.is_err() and value.is_ok()
"#;

/// Check both untouched sides and the owned boundaries that must keep their original result layout.
pub(super) fn assert_mixed_carriers() -> Result<(), Box<dyn std::error::Error>> {
    let source = SOURCE;
    let module = settled(source)?;
    for (name, component) in [
        ("mapped", 1),
        ("mapped_error", 0),
        ("inspected", 1),
        ("inspected_ok", 0),
        ("inspected_lent", 1),
    ] {
        let frame = body(&module, name)?;
        let local = frame
            .locals
            .iter()
            .find(|local| local.name.as_deref() == Some("changed"))
            .ok_or("missing mixed result")?;
        let Some((_, arguments)) = local.ty.collection() else {
            return Err("missing result components".into());
        };
        assert!(
            matches!(arguments[component], IncanType::Ref(_)),
            "{}",
            frame.render_snapshot()
        );
        assert!(
            !matches!(arguments[1 - component], IncanType::Ref(_)),
            "{}",
            frame.render_snapshot()
        );
    }
    let changed = body(&module, "changed_source")?;
    let local = changed
        .locals
        .iter()
        .find(|local| local.name.as_deref() == Some("changed"))
        .ok_or("missing owned result")?;
    let Some((_, arguments)) = local.ty.collection() else {
        return Err("missing owned components".into());
    };
    assert!(
        !matches!(arguments[1], IncanType::Ref(_)),
        "{}",
        changed.render_snapshot()
    );
    let plan = super::borrowed_plans::lowered(source)?;
    for name in ["mapped", "mapped_error"] {
        assert_eq!(super::consumed_payloads::native_clone_calls(&plan, name)?, 0, "{name}");
    }
    for name in ["inspected", "inspected_ok"] {
        assert_eq!(super::consumed_payloads::native_clone_calls(&plan, name)?, 1, "{name}");
    }
    Ok(())
}
