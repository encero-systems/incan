//! A method call while a generator over a static is live is judged by the method's own effects.

const ROWS: &str = "static ROWS: list[int] = [1]\n";

/// The cases, each with the text its refusal must hold or `None` when it is admitted: a method that touches no static,
/// a method called on `self`, a method that writes the static, and a trait method called on a type parameter, whose
/// adopter's body the checker cannot see.
fn cases() -> [(&'static str, String, Option<&'static str>); 4] {
    [
        (
            "pure method",
            format!(
                "{ROWS}model Counter:\n    value: int\n    def doubled(self) -> int:\n        return self.value * 2\ndef observed(counter: Counter) -> int:\n    values = (row for row in ROWS)\n    extra = counter.doubled()\n    return values.sum() + extra\n"
            ),
            None,
        ),
        (
            "helper on self",
            format!(
                "{ROWS}class Report:\n    base: int\n    def helper(self) -> int:\n        return self.base\n    def total(self) -> int:\n        values = (row for row in ROWS)\n        extra = self.helper()\n        return values.sum() + extra\n"
            ),
            None,
        ),
        (
            "writing method",
            format!(
                "{ROWS}model Counter:\n    value: int\n    def grow(self) -> int:\n        ROWS.append(self.value)\n        return self.value\ndef observed(counter: Counter) -> int:\n    values = (row for row in ROWS)\n    extra = counter.grow()\n    return values.sum() + extra\n"
            ),
            Some("cannot change `ROWS` while `values` is still reading it"),
        ),
        (
            "trait method",
            format!(
                "{ROWS}trait Grows:\n    def grow(self) -> int: ...\ndef observed[T with Grows](counter: T) -> int:\n    values = (row for row in ROWS)\n    extra = counter.grow()\n    return values.sum() + extra\n"
            ),
            Some("the checker cannot see what `grow` does to static storage"),
        ),
    ]
}

/// A method the checker resolves is judged by its body's effects while a generator over a static is live; only a
/// callee whose body it cannot see is refused, naming the call.
#[test]
fn a_method_call_beside_a_live_static_generator_is_judged_by_its_effects() -> Result<(), Box<dyn std::error::Error>> {
    let mut wrong = Vec::new();
    for (name, source, refusal) in cases() {
        match (super::borrowed_plans::lowered(&source), refusal) {
            (Ok(_), None) => {}
            (Err(error), Some(expected)) if error.to_string().contains(expected) => {}
            (Ok(_), Some(expected)) => wrong.push(format!("{name}: admitted, expected a refusal with `{expected}`")),
            (Err(error), _) => wrong.push(format!("{name}: {error}")),
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    Ok(())
}
