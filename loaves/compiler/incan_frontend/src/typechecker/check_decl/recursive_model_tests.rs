//! A model or class that holds itself without an indirection is refused, and the walk that finds it visits each nominal
//! once however many fields share it.

use std::fmt::Write as _;

use crate::typechecker::diagnostic_test_support::source_errors;

/// `layers` models that each hold the previous one twice; the first holds `base`.
fn layered(layers: usize, base: &str) -> Result<String, std::fmt::Error> {
    let mut source = format!("model Layer0:\n    value: {base}\n");
    for layer in 1..=layers {
        let held = layer - 1;
        write!(
            source,
            "\n\nmodel Layer{layer}:\n    left: Layer{held}\n    right: Layer{held}\n"
        )?;
    }
    Ok(source)
}

/// Sixty layers have 2^60 paths to the first one, so this check ends only when a walked nominal is not walked again.
#[test]
fn shared_layers_are_walked_once() -> Result<(), Box<dyn std::error::Error>> {
    let errors = source_errors(&layered(60, "int")?, false)?;
    assert!(errors.is_empty(), "{errors:?}");
    Ok(())
}

/// A cycle through shared layers is still refused, at every model on it.
#[test]
fn a_cycle_through_shared_layers_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let errors = source_errors(&layered(3, "Layer3")?, false)?;
    for layer in 0..=3 {
        let refused = format!("Model 'Layer{layer}' has a direct recursive field type");
        assert!(
            errors.iter().any(|error| error.message.starts_with(&refused)),
            "{refused}: {errors:?}"
        );
    }
    Ok(())
}
