//! Encode checked owner and namespace projections without copying body payloads.

use super::{Arc, GraphBodyOutput};

impl GraphBodyOutput {
    /// Keep only what the modules in `kept`, named by their source keys, contributed: a failed check publishes the
    /// modules that neither failed nor read a failed one.
    pub(in crate::frontend) fn retain_modules(&mut self, kept: &std::collections::BTreeSet<String>) {
        self.values.retain(|value| kept.contains(&value.module));
        self.namespaces.retain(|namespace| kept.contains(&namespace.module));
        self.fallbacks.retain(|fallback| kept.contains(&fallback.module));
        if let Some(closures) = &mut self.import_closures {
            closures.retain(|module, _| kept.contains(module));
        }
    }

    /// Keep declaration and checking pairs without preparing any executable owner or namespace. Restored pairs
    /// remain in the selected store; publishing them again would replace their receipts needlessly.
    pub(in crate::frontend) fn checking_only(mut self, modules: &[super::ParsedModule]) -> Result<Self, String> {
        self.values.retain(|value| !value.restored);
        self.namespaces.clear();
        for value in &mut self.values {
            value.body_ir.clear();
            value.prepared_body_ir = None;
            value.item = None;
        }
        self.attach_project_sources(modules)?;
        Ok(self)
    }

    /// Encode checked owners and complete namespace interfaces once, without native preparation or body copies.
    pub(super) fn complete_owner_projections(&mut self) -> Result<(), String> {
        for value in &mut self.values {
            if let Some(prepared) = value.prepared_body_ir.take() {
                let encoded = prepared.encode()?;
                value.body_ir = encoded.row;
                value.item = encoded.item;
            }
        }
        for namespace in &mut self.namespaces {
            let Some(interface) = namespace.pending_interface.take() else {
                continue;
            };
            drop(namespace.interface_owner.take());
            let interface =
                Arc::try_unwrap(interface).map_err(|_| "library namespace escaped before its publication")?;
            let published = super::super::namespace_crumb::publish(&interface)?;
            let (proof, owner) = super::super::namespace_crumb::remember_published(
                &namespace.module,
                &published.interface,
                interface,
                Vec::new(),
                true,
            )?;
            namespace.interface = published.interface;
            namespace.semantic_interface = published.semantic_interface;
            namespace.identity_proof = proof;
            namespace.interface_owner = Some(owner);
        }
        Ok(())
    }
}
