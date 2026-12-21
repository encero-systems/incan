//! Find the executables that initialize module storage.

use std::collections::BTreeMap;

use incan_semantics_core::CanonicalSymbolId;
use incan_semantics_core::body_ir::BodyIrModule;

/// Original executable positions by the checked storage declaration they can initialize.
pub(crate) fn module_original_positions(module: &BodyIrModule) -> BTreeMap<&CanonicalSymbolId, Vec<usize>> {
    let mut positions = BTreeMap::<_, Vec<usize>>::new();
    for (position, binding) in module.decorated_bindings.iter().enumerate() {
        if let Some(owner) = &binding.original_body.canonical {
            positions.entry(owner).or_default().push(position);
        }
    }
    positions
}
