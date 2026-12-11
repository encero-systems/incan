//! Transfer the exact graph addresses selected for an authored checked namespace.

use std::sync::Arc;

use incan_frontend::body_ir::CallRebindings;
use incan_lowering::RecordedLayouts;
use incan_semantics_core::CompilerNodeId;
use incan_semantics_core::body_ir::BodyIrModule;
use internal_models_native::namespace_references::{
    NamespaceReference, decode_namespace_references, encode_namespace_references, namespace_key, namespace_layout_key,
};
use serde::{Deserialize, Serialize};

use super::graph_scope_access::GraphScopeAccess;
use super::namespace_admission::FrameAccess;
use super::namespace_executable::{ExecutableNamespaceRoster, NamespaceExecutableFrames};
use super::namespace_layout_pages::{SelectedPlanning, admit_layouts, needs_layouts};
use super::namespace_preparation::SelectedExecutable;

/// A checked module's selected namespace and planning companion. The underlying body remains in its Bakery segment.
#[derive(Serialize, Deserialize)]
pub(super) struct NamespaceLease {
    module: CompilerNodeId,
    namespace: Vec<u8>,
    companion: Vec<u8>,
    executable: Option<ExecutableNamespaceRoster>,
    rebindings: CallRebindings,
}

impl NamespaceLease {
    /// Record the selections the checker already admitted, using the existing typed frame-address format.
    pub(super) fn issue(
        module: &BodyIrModule,
        namespace: &NamespaceReference,
        companion: &SelectedPlanning,
        executable: Option<&NamespaceExecutableFrames>,
        rebindings: &CallRebindings,
    ) -> Result<Self, String> {
        Ok(Self {
            module: module.module_id.clone(),
            namespace: encode_namespace_references(std::slice::from_ref(namespace))?,
            companion: encode_namespace_references(std::slice::from_ref(companion.address()))?,
            executable: executable.map(NamespaceExecutableFrames::roster),
            rebindings: rebindings.clone(),
        })
    }

    /// Install the selected planning and executable readers against the same checked module in the native process.
    /// This authenticates neither body bytes nor executable scopes until their actual readers request them.
    pub(super) fn reopen(
        self,
        module: &BodyIrModule,
        access: &FrameAccess,
        scopes: &Arc<GraphScopeAccess>,
        layouts: &mut RecordedLayouts,
    ) -> Result<(), String> {
        if self.module != module.module_id {
            return Err("leased namespace disagrees with its checked module".into());
        }
        let namespace = only_address(&self.namespace)?;
        let companion = only_address(&self.companion)?;
        let origin = &namespace.key.origin;
        let source = &namespace.key.identity;
        if namespace.key != namespace_key(origin, source) || companion.key != namespace_layout_key(origin, source) {
            return Err("leased namespace and planning companion have different checked origins".into());
        }
        let planning = Arc::new(SelectedPlanning::select(
            companion,
            &namespace,
            access.clone(),
            Arc::clone(scopes),
        ));
        if needs_layouts(module) {
            admit_layouts(module, &planning, layouts)?;
        }
        let rebindings = Arc::new(self.rebindings);
        layouts.select_plan_frames(module.module_id.path(), planning.clone(), Arc::clone(&rebindings))?;
        if let Some(executable) = self.executable {
            let frames = NamespaceExecutableFrames::new(
                namespace,
                access.clone(),
                Arc::clone(scopes),
                executable.witnesses.into(),
                module,
                executable.scopes,
            )?;
            layouts.select_executable(
                module.module_id.path().to_owned(),
                Arc::new(SelectedExecutable {
                    frames,
                    planning,
                    rebindings,
                }),
            )?;
        }
        Ok(())
    }
}

/// Restore the one pinned graph address granted to this record.
fn only_address(encoded: &[u8]) -> Result<NamespaceReference, String> {
    let rows = decode_namespace_references(encoded)?;
    let [address] =
        <[NamespaceReference; 1]>::try_from(rows).map_err(|_| "namespace lease requires one pinned address")?;
    Ok(address)
}
