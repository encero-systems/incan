//! A deferred default lowers in the frame of each call that omits it, with the supplier's local numbering: its
//! carriers are the supplier's demands, and it reads its own checked local types, never the caller's locals at the same
//! numbers.

/// Callees whose defaults are a partial, a closure that builds a partial and a comprehension, beside functions with
/// defaults of their own.
const CALLEES: &str = "def two(a: int, b: int = 1) -> int:\n    return a + b\n\ndef three(a: int, b: int = 1, c: int = 2) -> int:\n    return a + b + c\n\ndef apply(value: int, step: Callable[(int) -> int] = partial two(b=5)) -> int:\n    return step(value)\n\ndef wrap(value: int, step: Callable[(int) -> int] = (item) => (partial two(b=item))(1)) -> int:\n    return step(value)\n\ndef total(items: list[int] = [x * 2 for x in [1, 2, 3]]) -> int:\n    return sum(items)\n\n";

/// The helper frames and their local types that lowering `caller` produces, with the call site's number left out.
fn default_frames(caller: &str) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let plan = super::borrowed_plans::lowered(&format!("{CALLEES}{caller}"))?;
    let mut frames = Vec::new();
    for function in &plan.functions {
        let Some((name, site)) = function.name.split_once("caller_s") else {
            continue;
        };
        let site = site.trim_start_matches(|character: char| character.is_ascii_digit());
        let types: Vec<_> = function.locals.iter().map(|local| format!("{:?}", local.ty)).collect();
        frames.push(format!("{name}{site}: {}", types.join(", ")));
    }
    frames.sort();
    Ok(frames)
}

/// A partial, a closure and a comprehension in a default lower at a caller that holds no locals: the carriers their
/// statements need are retained with the supplier.
#[test]
fn a_deferred_default_retains_its_own_carriers() -> Result<(), Box<dyn std::error::Error>> {
    for call in ["apply(2)", "wrap(2)", "total()"] {
        super::borrowed_plans::lowered(&format!("{CALLEES}def caller() -> int:\n    return {call}\n"))?;
    }
    Ok(())
}

/// A partial default and the frames lifted from a closure default lower the same way whether the caller's first locals
/// are absent, numbers, or callables with defaults of their own.
#[test]
fn a_deferred_default_reads_its_own_local_types() -> Result<(), Box<dyn std::error::Error>> {
    for call in ["apply(2)", "wrap(2)"] {
        let alone = default_frames(&format!("def caller() -> int:\n    return {call}\n"))?;
        assert!(!alone.is_empty(), "{call} lifts no frame");
        for locals in [
            "g = 1\n    h = 1\n    k = 1\n    return {call} + g + h + k",
            "g = two\n    h = two\n    k = two\n    return {call} + g(1) + h(1) + k(1)",
            "g = three\n    h = three\n    k = three\n    return {call} + g(1) + h(1) + k(1)",
        ] {
            let caller = format!("def caller() -> int:\n    {}\n", locals.replace("{call}", call));
            assert_eq!(default_frames(&caller)?, alone, "{caller}");
        }
    }
    Ok(())
}
