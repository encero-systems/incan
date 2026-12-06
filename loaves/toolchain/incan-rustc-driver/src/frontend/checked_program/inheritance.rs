//! Preserve already admitted parent frames while the same checked request settles other roots.

use incan_semantics_core::body_ir::BodyIrModule;

/// The selected Loaf index pins the same generation through these passes. Keep the receiver sections and their
/// declaration dependencies while a subsequent ordinary resolution adds more roots to the same request.
pub(super) fn retain_provider_receivers(previous: &mut Vec<BodyIrModule>, selected: &mut Vec<BodyIrModule>) {
    if !previous
        .iter()
        .any(|module| !module.inherited_receiver_bodies.is_empty())
    {
        return;
    }
    for module in previous.drain(..) {
        match selected
            .iter_mut()
            .find(|candidate| candidate.module_id == module.module_id)
        {
            Some(reloaded) => merge_admissions(reloaded, module),
            None => selected.push(module),
        }
    }
}

/// Receiver fragments and the private declarations they reach may appear only in the first authenticated pass.
fn merge_admissions(reloaded: &mut BodyIrModule, previous: BodyIrModule) {
    reloaded.inherited_receiver_bodies = previous.inherited_receiver_bodies;
    keep_previous(&mut reloaded.loaf_callables, previous.loaf_callables);
    keep_previous(&mut reloaded.bodies, previous.bodies);
    keep_previous(&mut reloaded.nominal_declarations, previous.nominal_declarations);
    keep_previous(&mut reloaded.static_declarations, previous.static_declarations);
    keep_previous(&mut reloaded.constant_declarations, previous.constant_declarations);
    keep_previous(&mut reloaded.enum_declarations, previous.enum_declarations);
    keep_previous(&mut reloaded.value_enum_declarations, previous.value_enum_declarations);
    keep_previous(
        &mut reloaded.fieldless_enum_declarations,
        previous.fieldless_enum_declarations,
    );
    keep_previous(&mut reloaded.type_alias_declarations, previous.type_alias_declarations);
    keep_previous(&mut reloaded.trait_declarations, previous.trait_declarations);
    keep_previous(&mut reloaded.trait_implementations, previous.trait_implementations);
    keep_previous(&mut reloaded.decorated_bindings, previous.decorated_bindings);
}

/// Merge immutable values within one pinned generation without duplicating already present declarations.
fn keep_previous<T: PartialEq>(reloaded: &mut Vec<T>, previous: Vec<T>) {
    for value in previous {
        if !reloaded.contains(&value) {
            reloaded.push(value);
        }
    }
}
