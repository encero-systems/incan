//! RFC 122: a construction evaluates its supplied arguments in the order written, then the defaults of its omitted
//! fields in declaration order. Body IR records the omitted slots; lowering evaluates them after the supplied operands.

use super::checked_seed;

/// A default with an effect declared before a field the caller supplies from a computation (#3839).
const NOTED: &str = "def note(label: str) -> str:\n    println(label)\n    return label\n\n\
model Noted:\n    stamp: str = note(\"default\")\n    label: str\n\n\
def make() -> Noted:\n    return Noted(label=note(\"supplied\"))\n";

/// Body IR keeps the construction: the supplied slot is bound and the omitted one is recorded as defaulted.
#[test]
fn omitted_default_before_a_supplied_computation_is_recorded() -> Result<(), Box<dyn std::error::Error>> {
    let (_, _, seed) = checked_seed(NOTED)?;
    let make = seed
        .bodies
        .iter()
        .find(|body| body.name == "make")
        .ok_or("missing make body")?;
    let rendered = format!("{make:?}");
    assert!(!rendered.contains("Unsupported"), "{rendered}");
    assert!(rendered.contains("defaulted_slots: [0]"), "{rendered}");
    Ok(())
}

/// The lowered plan evaluates the supplied computation before the omitted field's default.
#[test]
fn supplied_computation_lowers_before_the_omitted_default() -> Result<(), Box<dyn std::error::Error>> {
    let plan = super::borrowed_plans::lowered(NOTED)?;
    let make = plan
        .functions
        .iter()
        .find(|function| function.name == "make")
        .ok_or("missing make plan")?;
    let rendered = format!("{:?}", make.blocks);
    let supplied = rendered
        .find("\"supplied\"")
        .ok_or_else(|| format!("no supplied operand: {rendered}"))?;
    let default = rendered
        .find("\"default\"")
        .ok_or_else(|| format!("no default operand: {rendered}"))?;
    assert!(supplied < default, "{rendered}");
    Ok(())
}
