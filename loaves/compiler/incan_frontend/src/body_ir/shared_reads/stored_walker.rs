//! Lend stored values through the checked standard Walker slots.

use std::collections::{HashMap, HashSet};

use incan_lang::lang::stdlib::{self, stored_value as slots};
use incan_semantics_core::{CanonicalSymbolId, IncanInputAccess, SemanticSourceTargetKind, SymbolOrigin};

use crate::body_ir::ContextModules;
use crate::body_ir::bir;

use super::Candidate;

/// Retain the shared positions of the primitive Walker's authored defaults and concrete implementations.
///
/// The generic argument still names its declared value type. The ABI lends that value to the walker and materializes
/// an owned value only where the codec's body asks to retain one. Preserve explicit modes and already published
/// frames so an unsupported owned protocol cannot silently copy a field.
pub(super) fn borrowed_parameters(
    modules: &[bir::BodyIrModule],
    context: ContextModules<'_>,
    selected: &HashSet<CanonicalSymbolId>,
    restored: &[bool],
) -> HashSet<Candidate> {
    let Some(protocol) = modules
        .iter()
        .chain(context.iter())
        .flat_map(|module| &module.trait_declarations)
        .find(|identity| {
            identity.kind == SemanticSourceTargetKind::Trait
                && identity.declaration_name == slots::WALKER
                && matches!(&identity.origin, SymbolOrigin::Package { library, module_path }
                    if library == stdlib::STDLIB_PRIMITIVES_LOAF
                        && module_path.as_slice() == stdlib::PRIMITIVE_REFLECTION_MODULE)
        })
    else {
        return HashSet::new();
    };
    let adopted = modules
        .iter()
        .chain(context.iter())
        .flat_map(|module| &module.trait_implementations)
        .filter_map(|implementation| {
            let positions = parameter_positions(protocol, &implementation.method);
            (!positions.is_empty()).then_some((&implementation.implementation, positions))
        })
        .collect::<HashMap<_, _>>();
    let mut borrowed = HashSet::new();
    for (module_index, module) in modules.iter().enumerate() {
        if restored.get(module_index) == Some(&true) {
            continue;
        }
        for (body_index, body) in module.bodies.iter().enumerate() {
            let Some(identity) = &body.canonical else { continue };
            if selected.contains(identity) {
                continue;
            }
            let positions = adopted
                .get(identity)
                .copied()
                .unwrap_or_else(|| parameter_positions(protocol, identity));
            for position in positions {
                if body
                    .params
                    .get(*position)
                    .is_some_and(|parameter| parameter.input_access == IncanInputAccess::Inferred && !parameter.mutable)
                {
                    borrowed.insert((module_index, body_index, *position));
                }
            }
        }
    }
    borrowed
}

/// Only payload and text inputs use this contract. The receiver is slot zero and field metadata is independent.
fn parameter_positions(protocol: &CanonicalSymbolId, method: &CanonicalSymbolId) -> &'static [usize] {
    if method.kind != SemanticSourceTargetKind::Method
        || method.origin != protocol.origin
        || method.declaration_span.start < protocol.declaration_span.start
        || method.declaration_span.end > protocol.declaration_span.end
    {
        return &[];
    }
    match method.declaration_name.as_str() {
        slots::STR | slots::SOME | slots::ELEMENT => &[1],
        slots::FIELD => &[2],
        slots::ENTRY => &[1, 2],
        _ => &[],
    }
}
