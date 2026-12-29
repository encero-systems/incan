//! Select provider-owned callable contracts without exporting private computed properties.

use super::{CanonicalSymbolId, Program, SemanticSourceTargetKind, identity_owned_by};

/// Select public getter identities from checked bindings; private getters remain inside their owner's body.
/// Trait requirements inherit the public trait's visibility. Only visibility is read from syntax; the selected
/// declaration identity and every ownership fact remain checker-owned.
pub(super) fn published_property_identities<'a>(
    program: &Program,
    declarations: &'a crate::typechecker::type_info::DeclarationArtifacts,
) -> std::collections::BTreeSet<&'a CanonicalSymbolId> {
    use crate::ast::{Declaration, Visibility};
    program
        .declarations
        .iter()
        .flat_map(|declaration| {
            let (properties, abstract_requirements) = match &declaration.node {
                Declaration::Model(owner) if owner.visibility == Visibility::Public => {
                    (owner.properties.as_slice(), false)
                }
                Declaration::Class(owner) if owner.visibility == Visibility::Public => {
                    (owner.properties.as_slice(), false)
                }
                Declaration::Trait(owner) if owner.visibility == Visibility::Public => {
                    (owner.properties.as_slice(), true)
                }
                _ => (&[][..], false),
            };
            properties.iter().filter_map(move |property| {
                if !abstract_requirements && property.node.visibility != Visibility::Public {
                    return None;
                }
                declarations
                    .body_ir_property_bindings
                    .get(&property.span)?
                    .callable
                    .identity
                    .as_ref()
            })
        })
        .collect()
}

/// Whether an ownership contract belongs to a callable the exact provider path declares.
pub(super) fn provider_input_contract(identity: &CanonicalSymbolId, module_path: &[String]) -> bool {
    matches!(
        identity.kind,
        SemanticSourceTargetKind::Function | SemanticSourceTargetKind::Method | SemanticSourceTargetKind::Property
    ) && identity_owned_by(identity, module_path)
}
