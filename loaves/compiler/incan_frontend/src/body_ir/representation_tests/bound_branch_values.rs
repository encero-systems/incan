//! The branches of a match or value `loop` bound to a local take their type from each other, not from the enclosing
//! function's return type.

/// Check `source`, refusing it on any checker error.
fn checked(source: &str) -> Result<(), Box<dyn std::error::Error>> {
    super::borrowed_plans::body_ir_module(source).map(|_| ())
}

/// An `Err(...)` or `Ok(...)` arm of a match bound to a local, in either order, takes the side the other arm gives
/// inside a function that returns a different `Result`.
#[test]
fn a_bound_match_result_arm_takes_its_side_from_the_other_arm() -> Result<(), Box<dyn std::error::Error>> {
    check_mapped_tuple_carrier()?;
    checked(concat!(
        "def produce(flag: bool) -> Result[List[str], str]:\n",
        "    if flag:\n        return Ok([\"a\"])\n    return Err(\"no\")\n\n",
        "def ok_first(flag: bool) -> Result[None, str]:\n",
        "    projected = produce(flag)\n",
        "    chosen = match projected:\n",
        "        Ok(_) => produce(True)\n",
        "        Err(error) => Err(error)\n",
        "    items = chosen?\n",
        "    println(len(items))\n",
        "    return Ok(None)\n\n",
        "def err_first(flag: bool) -> Result[None, str]:\n",
        "    chosen = match flag:\n",
        "        False => Err(\"no\")\n",
        "        True => produce(True)\n",
        "    items = chosen?\n",
        "    println(len(items))\n",
        "    return Ok(None)\n\n",
        "def ok_constructor(flag: bool) -> Result[None, str]:\n",
        "    chosen = match flag:\n",
        "        True => Ok([1, 2])\n",
        "        False => Err(\"no\")\n",
        "    values = chosen?\n",
        "    println(len(values))\n",
        "    return Ok(None)\n",
    ))
}

/// A `None` arm and a `break` value of a value `loop` bound to a local take their type from the other branch.
#[test]
fn a_bound_option_arm_and_loop_value_take_the_other_branch() -> Result<(), Box<dyn std::error::Error>> {
    checked(concat!(
        "def pick(flag: bool) -> Result[None, str]:\n",
        "    chosen = match flag:\n",
        "        True => Some(\"a\")\n",
        "        False => None\n",
        "    println(chosen is None)\n",
        "    found = loop:\n",
        "        if flag:\n            break Err(\"no\")\n",
        "        break Ok([1])\n",
        "    values = found?\n",
        "    println(len(values))\n",
        "    return Ok(None)\n",
    ))
}

/// A match in return position still takes the function's return type for an arm that leaves a side open.
#[test]
fn a_returned_match_arm_takes_the_return_type() -> Result<(), Box<dyn std::error::Error>> {
    checked(concat!(
        "def returned(flag: bool) -> Result[List[int], str]:\n",
        "    return match flag:\n",
        "        True => Ok([])\n",
        "        False => Err(\"no\")\n",
    ))
}

/// A match's typed peer closes the absent tuple member in the inline Result callback before native planning.
fn check_mapped_tuple_carrier() -> Result<(), Box<dyn std::error::Error>> {
    super::borrowed_plans::lowered(
        "def direct() -> int:\n    value = Ok(1).unwrap_or(0)\n    return value\n\ndef failed() -> int:\n    value = Err(\"x\").unwrap_or(0)\n    return value\n",
    )?;
    for (first, second) in [
        ("measured()", "outputs().map((value) => (value[0], value[1], None))"),
        ("outputs().map((value) => (value[0], value[1], None))", "measured()"),
    ] {
        let source = format!(
            "model Memory:\n    peak: int\n\ndef measured() -> Result[tuple[int, list[str], Option[Memory]], str]:\n    return Ok((1, [\"program\"], Some(Memory(peak=2))))\n\ndef outputs() -> Result[tuple[int, list[str]], str]:\n    return Ok((1, [\"program\"]))\n\ndef choose(flag: bool) -> Result[tuple[int, list[str], Option[Memory]], str]:\n    result = match flag:\n        true => {first}\n        false => {second}\n    return result\n"
        );
        super::borrowed_plans::lowered(&source)?;
    }
    Ok(())
}
