//! Immutable scope records retain their original mapped or owned byte allocation.

use std::sync::Arc;

/// One bounded range with an independent shared backing, without the thread-bound snapshot lease.
struct MappedScopeBytes {
    view: internal_models::MappedView,
}

impl AsRef<[u8]> for MappedScopeBytes {
    /// Borrow the authenticated range for no longer than its owning view is borrowed.
    fn as_ref(&self) -> &[u8] {
        self.view.0.as_bytes()
    }
}

/// Retain the existing view's backing without copying its payload or importing a standard package into the kernel.
pub(super) fn mapped(view: &internal_models::MappedView) -> Arc<dyn AsRef<[u8]> + Send + Sync> {
    Arc::new(MappedScopeBytes { view: view.clone() })
}

/// Every public mutation route must retire its encoded proof while preserving an unchanged copy's custody.
#[cfg(test)]
pub(super) fn verify_mutations(
    bindings: &incan_semantics_core::body_ir::SharedIdentities,
    source: &str,
) -> Result<(), String> {
    let (name, identity) = bindings.iter().next().ok_or("missing scope mutation control binding")?;
    let added = "__encoded_scope_mutation_control";
    assert!(!bindings.contains_key(added));
    let mut inserted = Arc::clone(bindings);
    Arc::make_mut(&mut inserted).insert(added.into(), identity.clone());
    assert!(inserted.encoded_scope(source).is_none());
    let mut removed = Arc::clone(bindings);
    assert!(Arc::make_mut(&mut removed).remove(name));
    assert!(removed.encoded_scope(source).is_none());
    let mut absent = Arc::clone(bindings);
    assert!(!Arc::make_mut(&mut absent).remove(added));
    assert!(absent.encoded_scope(source).is_some());
    let mut writable = Arc::clone(bindings);
    assert!(Arc::make_mut(&mut writable).get_mut(name).is_some());
    assert!(writable.encoded_scope(source).is_none());
    assert!(bindings.encoded_scope(source).is_some());
    Ok(())
}
