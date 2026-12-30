//! A returned view passed as an argument is its source place under the view's loan (reference, "Returned views"):
//! each parameter kind gets what the place itself gets, and the source stays borrowed for the call.

use super::checked;

/// A model with an exclusive list view and an exclusive scalar view, and one callee per parameter kind; `{body}` is
/// the rest of `main` after `c` is bound.
const SOURCE: &str = "model Counter:\n    pub count: int\n    pub lines: list[int]\n\n    pub def rows(mut self) -> Reference[list[int]] from self.lines:\n        return self.lines\n\n    pub def counter(mut self) -> Reference[int] from self.count:\n        return self.count\n\ndef total(values: list[int]) -> int:\n    return len(values)\n\ndef grow(mut values: list[int]) -> None:\n    values.append(9)\n\ndef grow_with(mut values: list[int], other: list[int]) -> None:\n    values.append(len(other))\n\ndef peek(values: Borrowed[list[int]]) -> int:\n    return len(values)\n\ndef poke(mut values: BorrowedMut[list[int]]) -> None:\n    values.append(7)\n\ndef take(values: Owned[list[int]]) -> int:\n    return len(values)\n\ndef show(value: int) -> None:\n    println(value)\n\ndef bump(mut value: int) -> None:\n    value += 1\n\ndef main() -> None:\n    mut c = Counter(count=1, lines=[])\n{body}";

/// Check `main` with `body` and return the stable codes of its errors.
fn codes(body: &str) -> Result<Vec<Option<String>>, Box<dyn std::error::Error>> {
    let source = SOURCE.replace("{body}", body);
    let checker = checked(&source)?;
    Ok(checker
        .errors
        .iter()
        .map(|error| error.stable_code().map(str::to_string))
        .collect())
}

/// Assert that `main` with `body` checks without an error.
fn accepted(body: &str) -> Result<(), Box<dyn std::error::Error>> {
    let source = SOURCE.replace("{body}", body);
    let checker = checked(&source)?;
    assert!(checker.errors.is_empty(), "{body}\n{:?}", checker.errors);
    Ok(())
}

/// A plain parameter reads the view's place.
#[test]
fn a_plain_parameter_reads_a_returned_view() -> Result<(), Box<dyn std::error::Error>> {
    accepted("    println(total(c.rows()))\n    println(len(c.lines))\n")
}

/// A `mut` parameter writes the view's place.
#[test]
fn a_mut_parameter_writes_through_a_returned_view() -> Result<(), Box<dyn std::error::Error>> {
    accepted("    grow(c.rows())\n    println(len(c.lines))\n")
}

/// `Borrowed[T]` and `BorrowedMut[T]` parameters borrow the view's place.
#[test]
fn borrowed_parameters_borrow_a_returned_view() -> Result<(), Box<dyn std::error::Error>> {
    accepted("    println(peek(c.rows()))\n    poke(c.rows())\n    println(len(c.lines))\n")
}

/// A scalar view reads its place into a plain parameter and into a `mut` scalar parameter, which changes only its own
/// copy (RFC 129).
#[test]
fn scalar_parameters_copy_a_returned_view() -> Result<(), Box<dyn std::error::Error>> {
    accepted("    show(c.counter())\n    bump(c.counter())\n    println(c.count)\n")
}

/// An `Owned[T]` parameter cannot take the view's place: the view only borrows it, as a bound view does.
#[test]
fn an_owned_parameter_refuses_a_returned_view() -> Result<(), Box<dyn std::error::Error>> {
    for body in [
        "    println(take(c.rows()))\n",
        "    v = c.rows()\n    println(take(v))\n",
    ] {
        let codes = codes(body)?;
        assert!(
            codes.iter().any(|code| code.as_deref() == Some("INCAN-T0126")),
            "{body}\n{codes:?}"
        );
        assert!(
            !codes.iter().any(|code| code.as_deref() == Some("INCAN-T0123")),
            "{body}\n{codes:?}"
        );
    }
    Ok(())
}

/// The view keeps its source exclusively borrowed through the call, so another argument cannot read that place.
#[test]
fn a_returned_view_argument_refuses_an_overlapping_argument() -> Result<(), Box<dyn std::error::Error>> {
    let codes = codes("    grow_with(c.rows(), c.lines)\n")?;
    assert!(
        codes.iter().any(|code| code.as_deref() == Some("INCAN-T0126")),
        "{codes:?}"
    );
    Ok(())
}

/// A stored field passed to a `mut` parameter in a body that also calls an explicit contract writes through.
#[test]
fn a_mut_parameter_takes_a_field_in_a_body_with_an_explicit_call() -> Result<(), Box<dyn std::error::Error>> {
    accepted("    c.rows().append(1)\n    grow(c.lines)\n    println(len(c.lines))\n")
}

/// A `mut` local bound to a returned view is that place, and a `mut` parameter writes through it.
#[test]
fn a_mut_parameter_writes_through_a_bound_view() -> Result<(), Box<dyn std::error::Error>> {
    accepted("    mut v = c.rows()\n    grow(v)\n    println(len(c.lines))\n")
}
