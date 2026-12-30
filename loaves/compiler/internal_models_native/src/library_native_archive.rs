//! The archive roster's native supplement selectors, independent of any payload read.

use crate::library_fact_families::REACHABLE_DECLARATION_ORDINAL;

/// Bind every native auxiliary model to its address domain; whole records retain their own dictionary and digest.
pub(crate) fn select(ordinal: u64, name: &[u8; 32]) -> Result<Option<(&'static [u8], &'static [u8], bool)>, String> {
    if ordinal == (REACHABLE_DECLARATION_ORDINAL as u64) + 1 {
        let (digest, selector) = crate::library_native_item::schema()?;
        return Ok(Some((digest, selector, true)));
    }
    if ordinal != REACHABLE_DECLARATION_ORDINAL as u64 {
        return Ok(None);
    }
    if name == crate::rust_fact_sets::crate_table_name() {
        let (digest, selector) = crate::rust_fact_sets::crate_table_schema()?;
        return Ok(Some((digest, selector, true)));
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

/// Require a whole supplement's actual declared row rather than accepting an asserted digest before arbitrary bytes.
pub(crate) fn admits_whole(selector: &[u8], bytes: &[u8]) -> Result<bool, String> {
    if selector == crate::library_native_item::schema()?.1 {
        return crate::library_native_item::admits_publication(bytes);
    }
    if selector == crate::rust_fact_sets::crate_table_schema()?.1 {
        return crate::rust_fact_sets::admits_publication(bytes);
    }
    Ok(false)
}
