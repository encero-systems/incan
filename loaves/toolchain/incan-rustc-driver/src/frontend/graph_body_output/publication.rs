//! Complete a library namespace and its physical owners after native preparation, without copying body payloads.

use super::{Arc, BTreeMap, CompilerNodeId, GraphBodyOutput};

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

    /// Encode every projected source owner once, attaching only native proofs requested by physical owners. No
    /// statement payload is decoded or reprojected, and the invocation's projections are released as they encode.
    pub(super) fn complete_owner_projections(
        &mut self,
        recorded: Option<&incan_lowering::RecordedLayouts>,
    ) -> Result<(), String> {
        let mut owners: std::collections::BTreeSet<&str> = self
            .values
            .iter()
            .filter_map(|value| value.prepared_body_ir.as_ref()?.native_reader())
            .map(|reader| reader.path())
            .collect();
        if recorded.is_some() {
            owners.extend(
                self.namespaces
                    .iter()
                    .filter(|namespace| namespace.restored_publication)
                    .flat_map(|namespace| namespace.settled_inputs.iter().map(|(owner, _)| owner.path())),
            );
        }
        let native = recorded
            .map(|recorded| recorded.prepared_native_meanings(&owners))
            .transpose()?
            .unwrap_or_default()
            .into_iter()
            .map(|(owner, meaning)| (owner, Arc::new(meaning)))
            .collect::<BTreeMap<_, _>>();
        let completes_namespace = self
            .namespaces
            .iter()
            .any(|namespace| namespace.pending_interface.is_some());
        let mut namespaces = BTreeMap::<
            &str,
            BTreeMap<CompilerNodeId, Arc<incan_semantics_core::executable_representation::PreparedNativeMeaning>>,
        >::new();
        for value in &mut self.values {
            if let Some(prepared) = value.prepared_body_ir.take() {
                let meaning = prepared.native_reader().and_then(|reader| native.get(reader.path()));
                if completes_namespace && let (Some(reader), Some(meaning)) = (prepared.native_reader(), meaning) {
                    namespaces
                        .entry(&value.module)
                        .or_default()
                        .insert(reader.clone(), Arc::clone(meaning));
                }
                let encoded = prepared.encode(meaning.map(Arc::as_ref))?;
                value.body_ir = encoded.row;
                value.item = encoded.item;
            }
        }
        for namespace in &mut self.namespaces {
            let Some(interface) = namespace.pending_interface.take() else {
                continue;
            };
            drop(namespace.interface_owner.take());
            let mut interface =
                Arc::try_unwrap(interface).map_err(|_| "library namespace escaped before native publication")?;
            let mut meanings = namespaces.remove(namespace.module.as_str()).unwrap_or_default();
            if namespace.restored_publication {
                for (owner, _) in &namespace.settled_inputs {
                    if !meanings.contains_key(owner)
                        && let Some(meaning) = native.get(owner.path())
                    {
                        meanings.insert(owner.clone(), Arc::clone(meaning));
                    }
                }
            }
            interface.complete_publication(meanings)?;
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
