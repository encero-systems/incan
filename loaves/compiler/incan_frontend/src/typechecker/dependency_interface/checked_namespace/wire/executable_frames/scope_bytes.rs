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

/// Exercise real mapped admission and keep its record alive after both the caller's view and decoded scope retire.
#[cfg(test)]
pub(super) fn verify_mapped_record(source: &str, digest: &str, bytes: &[u8]) -> Result<(), String> {
    let envelope = internal_models_native::encode_graph_namespace_value(&internal_models_native::GraphNamespaceValue {
        entry_exit_status_known: true,
        invalid_exit_status: None,
        package_paths: Vec::new(),
        module: source.to_owned(),
        interface: b"fixture interface".to_vec(),
        body_ir: bytes.to_vec(),
        lowering_inputs: Vec::new(),
        package_roots: Vec::new(),
        call_reads: Vec::new(),
        call_reads_known: true,
        identity_proof: Vec::new(),
        stored_callable_evidence: Vec::new(),
    })
    .map_err(|error| format!("{error:?}"))?;
    let view = internal_models_native::decode_owned_namespace_view(&envelope)
        .map_err(|error| format!("{error:?}"))?
        .body_ir;
    let address = view.0.as_bytes().as_ptr();
    let selected = internal_models::ExecutableScopeSelection {
        revision: Vec::new(),
        value_digest: digest.to_owned(),
        value: Some(view.clone()),
    };
    let reader = internal_models::prepare_executable_scope_reader()?;
    let scope = super::open_mapped_graph_executable_scope(&reader, &selected, source, digest)?;
    let record = Arc::clone(scope.encoded_scope(source).ok_or("mapped scope lost its record")?);
    assert_eq!(
        record.as_slice().as_ptr(),
        address,
        "mapped scope admission must copy zero payload bytes"
    );
    drop(selected);
    drop(view);
    drop(scope);
    assert_eq!(
        record.as_slice(),
        bytes,
        "the record must retain its independent immutable backing"
    );
    Ok(())
}
