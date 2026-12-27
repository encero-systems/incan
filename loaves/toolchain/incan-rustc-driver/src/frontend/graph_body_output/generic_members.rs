//! Select the existing checked member authority for eligible generic lowering requests.

use super::{BodyIrModule, CanonicalSymbolId, CompilerNodeId, GraphBodyOutput, ParsedModule};
use crate::frontend::CompilationAnalysis;
use incan_frontend::loaf_index::LoafIndex;
use incan_semantics_core::SemanticSourceTargetKind;
use std::collections::BTreeMap;
use std::sync::Arc;

/// The checker-qualified member names lowering selected, and the restored modules whose stored namespace refused the
/// restore that names them, by source, with the restore's reason.
#[derive(Debug, Default)]
pub(in crate::frontend) struct GenericMembers {
    pub(in crate::frontend) selected: BTreeMap<CanonicalSymbolId, String>,
    pub(in crate::frontend) refused: BTreeMap<String, String>,
}

impl GraphBodyOutput {
    /// Carry checker-qualified member names only for modules defining generic methods.
    ///
    /// Board 3.1 uses this private adapter until lowering can consume the checked interface directly.
    /// A restored module uses the interface from the same admission that supplied its Body IR, restored against the
    /// session's `loaves`, which resolve the package declarations a stored namespace names by path. A stored namespace
    /// that refuses that restore is a miss, not a failure: its module is returned among the refused, to be checked
    /// again.
    pub(in crate::frontend) fn selected_generic_members(
        &self,
        modules: &[ParsedModule],
        bodies: &[BodyIrModule],
        analysis: &CompilationAnalysis,
        witnessed: &[(CompilerNodeId, String)],
        loaves: &Arc<LoafIndex>,
    ) -> Result<GenericMembers, String> {
        let mut members = GenericMembers::default();
        if !self.enabled() {
            return Ok(members);
        }
        let fresh: BTreeMap<_, _> = self
            .namespaces
            .iter()
            .map(|namespace| (namespace.module.as_str(), &namespace.member_owners))
            .collect();
        for (module, lowered) in modules.iter().zip(bodies) {
            let mut candidates = lowered
                .bodies
                .iter()
                .filter_map(|body| {
                    let id = body.canonical.as_ref()?;
                    (id.kind == SemanticSourceTargetKind::Method
                        && !body.type_parameters.is_empty()
                        && witnessed
                            .binary_search_by(|(id, _)| id.cmp(&body.direct_call_id))
                            .is_ok())
                    .then_some(id)
                })
                .peekable();
            if candidates.peek().is_none() {
                continue;
            }
            let Some(source) = crate::frontend::source_keys::source_key(&self.project_root, &module.file_path) else {
                continue;
            };
            let source = source.as_str();
            let restored;
            let names = if let Some(names) = fresh.get(source) {
                *names
            } else if let Some(interface) = analysis.lowering_namespace_interface(source) {
                match interface.lowering_member_owners(loaves) {
                    Ok(owners) => restored = owners,
                    Err(reason) => {
                        members.refused.insert(source.to_owned(), reason);
                        continue;
                    }
                }
                &restored
            } else {
                continue;
            };
            for id in candidates {
                if let Some(stable) = names.get(id) {
                    members.selected.insert(id.clone(), stable.clone());
                }
            }
        }
        Ok(members)
    }
}

#[cfg(test)]
#[path = "generic_members_tests.rs"]
mod tests;
