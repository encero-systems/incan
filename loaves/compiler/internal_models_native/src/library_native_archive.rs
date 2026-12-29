//! The archive roster's native supplement selectors, independent of any payload read.

use crate::library_fact_families::REACHABLE_DECLARATION_ORDINAL;

/// Bind all native auxiliary models to their address domain; the closed item carries a multi-model dictionary.
pub(crate) fn select(ordinal: u64, name: &[u8; 32]) -> Result<Option<(&'static [u8], &'static [u8], bool)>, String> {
    if ordinal == (REACHABLE_DECLARATION_ORDINAL as u64) + 1 {
        let (digest, selector) = crate::library_native_item::schema()?;
        return Ok(Some((digest, selector, true)));
    }
    if ordinal != REACHABLE_DECLARATION_ORDINAL as u64 {
        return Ok(None);
    }
    let schema = if name == crate::library_native_names::name() {
        Some(crate::library_native_names::schema()?)
    } else if name == crate::library_native_paths::name() {
        Some(crate::library_native_paths::schema()?)
    } else {
        None
    };
    Ok(schema.map(|(digest, selector)| (digest, selector, false)))
}
