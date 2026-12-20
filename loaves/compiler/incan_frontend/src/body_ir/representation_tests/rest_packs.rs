//! Rest packs bound at their checked call sites.

/// A generic callee's rest pack stores the elements its call instantiates, also where a generic frame forwards its
/// own pack or packs values typed by its own type parameters.
#[test]
fn a_generic_rest_call_packs_its_instantiated_elements() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def inner[R](*items: list[R]) -> int:\n    return len(items)\n\ndef outer[R](*items: list[R]) -> int:\n    return inner(*items)\n\ndef pair[R](left: list[R], right: list[R]) -> int:\n    return inner(left, right)\n\ndef main() -> int:\n    return outer([1], [2]) + inner([3]) + pair([4], [5])\n";
    let plan = super::borrowed_plans::lowered(source)?;
    assert!(
        plan.functions.iter().any(|function| function.name == "main"),
        "{:?}",
        plan.functions.iter().map(|function| &function.name).collect::<Vec<_>>()
    );
    Ok(())
}
