//! Named carrier selections retain read-only payloads through their final observers.

use super::IncanType;
use super::lent_reads::{body, copies, settled};

/// Naming a read-only selected payload keeps the same loan as an immediate observer; conflicting owners stay copied.
pub(super) fn assert_named_carrier_payloads() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"def named(slot: Option[str], other: str) -> int:
    selected = slot.unwrap_or(other)
    if slot.is_some():
        return len(selected) + len(other)
    return len(selected)

def unwrapped(slot: Option[str]) -> int:
    selected = slot.unwrap()
    return len(selected)

def result(value: Result[str, int], other: str) -> int:
    selected = value.unwrap_or(other)
    return len(selected)

def observe(value: str) -> int:
    return len(value)

def forwarded(slot: Option[str], other: str) -> int:
    selected = slot.unwrap_or(other)
    return observe(selected)

def built() -> str:
    return "fresh"

def fresh_default(slot: Option[str]) -> int:
    selected = slot.unwrap_or(built())
    return len(selected)

def reassigned(slot: Option[str], other: str) -> int:
    mut selected = slot.unwrap_or(other)
    selected = "new"
    return len(selected)

def changed(mut slot: Option[str], other: str) -> int:
    selected = slot.unwrap_or(other)
    slot = Some("later")
    return len(selected)

def changed_default(slot: Option[str], mut other: str) -> int:
    selected = slot.unwrap_or(other)
    other = "later"
    return len(selected)

def escaped(slot: Option[str], other: str) -> str:
    selected = slot.unwrap_or(other)
    return selected
"#;
    let module = settled(source)?;
    for name in ["named", "unwrapped", "result", "forwarded"] {
        let frame = body(&module, name)?;
        let selected = frame
            .locals
            .iter()
            .find(|local| local.name.as_deref() == Some("selected"))
            .ok_or("missing named payload")?;
        assert!(
            matches!(selected.ty, IncanType::Ref(_)),
            "{name}: {}",
            frame.render_snapshot()
        );
        assert_eq!(copies(frame), 0, "{name}: {}", frame.render_snapshot());
    }
    for name in ["changed", "changed_default", "escaped", "fresh_default", "reassigned"] {
        let frame = body(&module, name)?;
        let selected = frame
            .locals
            .iter()
            .find(|local| local.name.as_deref() == Some("selected"))
            .ok_or("missing copied payload")?;
        assert!(
            !matches!(selected.ty, IncanType::Ref(_)),
            "{name}: {}",
            frame.render_snapshot()
        );
    }
    let plan = super::borrowed_plans::lowered(source)?;
    for name in ["named", "unwrapped", "result", "forwarded"] {
        assert_eq!(super::consumed_payloads::native_clone_calls(&plan, name)?, 0, "{name}");
    }
    Ok(())
}
