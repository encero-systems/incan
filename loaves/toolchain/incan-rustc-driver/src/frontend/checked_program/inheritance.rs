//! Preserve already admitted parent frames while the same checked request settles other roots.

use incan_semantics_core::body_ir::BodyIrModule;

/// The selected Loaf index pins the same generation through these passes. Move the admitted receiver bodies into
/// the refreshed module context, so selecting another declaration neither drops nor rereads a parent's frames.
pub(super) fn retain_provider_receivers(previous: &mut [BodyIrModule], selected: &mut [BodyIrModule]) {
    for module in previous
        .iter_mut()
        .filter(|module| !module.inherited_receiver_bodies.is_empty())
    {
        if let Some(reloaded) = selected
            .iter_mut()
            .find(|candidate| candidate.module_id == module.module_id)
        {
            reloaded.inherited_receiver_bodies = std::mem::take(&mut module.inherited_receiver_bodies);
        }
    }
}
