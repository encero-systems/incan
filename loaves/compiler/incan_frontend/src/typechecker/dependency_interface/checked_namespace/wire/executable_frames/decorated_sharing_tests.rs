//! Decorated bindings share one stored application per distinct decorator application.

use super::decorated_growth_tests::{Records, checked_module};
use super::restore_graph_executable_namespace;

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
    Ok(more.namespace.len() - fewer.namespace.len())
}

/// A module of 1,000 decorated functions encodes within one record's allowance and reopens equal, each binding with
/// its own identity and spans.
#[test]
fn a_thousand_decorated_functions_encode_and_reopen_whole() -> Result<(), Box<dyn std::error::Error>> {
    let mut module = checked_module(&decorated(1_000, 1))?;
    let records = Records::of(&mut module)?;
    let namespace = internal_models::decode_executable_namespace_frame(&records.namespace)?;
    let restored = restore_graph_executable_namespace(namespace, "src/decorated.incn", |digest| records.scope(digest))?;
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
