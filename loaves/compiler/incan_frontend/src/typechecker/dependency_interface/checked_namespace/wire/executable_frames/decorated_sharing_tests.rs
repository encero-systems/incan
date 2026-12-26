//! Decorated bindings share one stored application per distinct decorator application.

use super::decorated_growth_tests::{Records, checked_module};

/// `count` functions, each under `chain` applications of `keep`, called once from one entry body.
fn decorated(count: usize, chain: usize) -> String {
    let mut source = String::from("from decorate import keep\n\n");
    for index in 0..count {
        source.push_str(&"@keep\n".repeat(chain));
        source.push_str(&format!(
            "def g{index}(value: int) -> int:\n    return value + {index}\n\n"
        ));
    }
    source.push_str("pub def entry() -> int:\n    mut total = 0\n");
    for index in 0..count {
        source.push_str(&format!("    total += g{index}({index})\n"));
    }
    source.push_str("    return total\n");
    source
}

/// The bytes the namespace record grows by from `count` to twice as many bindings under `chain` applications.
fn growth(count: usize, chain: usize) -> Result<usize, Box<dyn std::error::Error>> {
    let mut fewer = checked_module(&decorated(count, chain))?;
    let mut more = checked_module(&decorated(2 * count, chain))?;
    let (fewer, more) = (Records::of(&mut fewer)?, Records::of(&mut more)?);
    Ok(more.namespace_size() - fewer.namespace_size())
}

/// A module of 1,000 decorated functions encodes within one record's allowance and reopens equal, each binding with
/// its own identity and spans.
#[test]
fn a_thousand_decorated_functions_encode_and_reopen_whole() -> Result<(), Box<dyn std::error::Error>> {
    let mut module = checked_module(&decorated(1_000, 1))?;
    let records = Records::of(&mut module)?;
    let restored = records.restore()?;
    module.published_callables.clear();
    assert_eq!(restored.decorated_bindings.len(), 1_000);
    assert_eq!(restored, module);
    Ok(())
}

/// Three stacked applications of a decorator cost a binding no more stored bytes than one does: the row only points at
/// its module's one stored application.
#[test]
fn a_bindings_stored_size_does_not_grow_with_its_application() -> Result<(), Box<dyn std::error::Error>> {
    let (single, stacked) = (growth(16, 1)?, growth(16, 3)?);
    // The larger stored application can widen a length prefix of the record; that stays below a byte per binding.
    assert!(
        stacked < single + 16,
        "16 more bindings grow {single} B under one application, {stacked} B under three"
    );
    Ok(())
}

/// Every binding one decorator applies the same way shares one stored application: its original's identity is
/// recognized by the identity's own field list. A second list that drifted from the projection's would store one
/// application per binding.
#[test]
fn bindings_under_one_decorator_store_one_application() -> Result<(), Box<dyn std::error::Error>> {
    let module = checked_module(&decorated(8, 2))?;
    assert_eq!(module.decorated_bindings.len(), 8);
    let layout = super::super::executable::decorated::DecoratedLayout::of(&module)?;
    let super::super::Cell::List(applications) = layout.applications() else {
        return Err("stored applications are not a list".into());
    };
    assert_eq!(applications.len(), 1);
    Ok(())
}
