//! A borrowed Callable is called as the Callable it lends (RFC 164).

use crate::typechecker::diagnostic_test_support::source_errors;

/// A Callable matched out of a `Borrowed[Option[Callable[...]]]` checks as a call with the Callable's result type.
#[test]
fn a_callable_matched_out_of_a_borrowed_option_is_called() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def call_slot(slot: Borrowed[Option[Callable[() -> int]]]) -> int:\n    match slot:\n        \
                  Some(factory) => return factory() + 1\n        None => return 0\n";
    let errors = source_errors(source, true)?;
    assert!(errors.is_empty(), "{errors:?}");
    Ok(())
}

/// A `Borrowed[Callable[...]]` parameter is called as the Callable it lends.
#[test]
fn a_borrowed_callable_parameter_is_called() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def call_lent(make: Borrowed[Callable[() -> int]]) -> int:\n    return make() + 1\n";
    let errors = source_errors(source, true)?;
    assert!(errors.is_empty(), "{errors:?}");
    Ok(())
}

/// A `mut` Callable parameter is called through exclusive access, so it is refused at the argument where a
/// `Borrowed[Callable[...]]` is expected; a Callable parameter without `mut` is lent.
#[test]
fn a_mutable_callable_is_refused_where_a_borrowed_callable_is_expected() -> Result<(), Box<dyn std::error::Error>> {
    let lent = "def call_lent(make: Borrowed[Callable[() -> int]]) -> int:\n    return make()\n\n";
    let refused = format!("{lent}def outer(mut make: Callable[() -> int]) -> int:\n    return call_lent(make)\n");
    let errors = source_errors(&refused, true)?;
    assert!(
        errors.iter().any(|error| error.stable_code() == Some("INCAN-T0117")
            && error.message
                == "'make' may change its state when called, so it cannot be lent shared to parameter 'make' of \
                    'call_lent', which takes a 'Borrowed[Callable[...]]'"
            && error.hints().iter().any(|hint| hint
                == "Take the Callable plainly or as 'mut' in 'call_lent', or pass a Callable that does not change its \
                    state")),
        "{errors:?}"
    );
    let lent_plainly = format!("{lent}def outer(make: Callable[() -> int]) -> int:\n    return call_lent(make)\n");
    let errors = source_errors(&lent_plainly, true)?;
    assert!(errors.is_empty(), "{errors:?}");
    Ok(())
}
