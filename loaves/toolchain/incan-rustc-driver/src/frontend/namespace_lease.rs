//! Transfer the exact graph addresses selected for an authored checked namespace.

use std::collections::{BTreeMap, btree_map::Entry};
use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;

use incan_frontend::body_ir::CallRebindings;
use incan_frontend::typechecker::executable_frames::nominal_planning::decode_nominal_frames;
use incan_lowering::RecordedLayouts;
use incan_semantics_core::CompilerNodeId;
use incan_semantics_core::body_ir::BodyIrModule;
use internal_models_native::namespace_layout_records::NamespaceLayoutRecord;
use internal_models_native::namespace_references::{
    NamespaceReference, decode_namespace_references, encode_namespace_references, namespace_key, namespace_layout_key,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::graph_scope_access::GraphScopeAccess;
use super::namespace_admission::FrameAccess;
use super::namespace_executable::{ExecutableNamespaceRoster, NamespaceExecutableFrames};
use super::namespace_layout_pages::{SelectedPlanning, admit_layout_witnesses, admit_layouts, needs_layouts};
use super::namespace_preparation::SelectedExecutable;

/// A checked request's scope and companion locations, transferred independently of its executable spool.
#[derive(Serialize, Deserialize)]
pub(super) struct NamespaceLeases {
    request: PathBuf,
    bakery: Option<PathBuf>,
    modules: BTreeMap<CompilerNodeId, ModulePlanningLease>,
}

impl NamespaceLeases {
    /// Keep the checked graph anchor while its worker prepares the module roster for native compilation.
    pub(super) fn issued_by(scopes: &GraphScopeAccess) -> Self {
        let (request, bakery) = scopes.selection();
        Self {
            request: request.to_owned(),
            bakery: bakery.map(PathBuf::from),
            modules: BTreeMap::new(),
        }
    }

    /// Record the one planning companion that the checker selected for this module.
    pub(super) fn record(&mut self, lease: ModulePlanningLease) -> Result<(), String> {
        let Entry::Vacant(slot) = self.modules.entry(lease.module().clone()) else {
            return Err("checked namespace lease duplicates a module's planning companion".into());
        };
        slot.insert(lease);
        Ok(())
    }

    /// Associate the exact companions with their reopened checked declarations and share one scope reader.
    pub(super) fn install(mut self, modules: &[BodyIrModule], layouts: &mut RecordedLayouts) -> Result<(), String> {
        let access = self
            .bakery
            .as_ref()
            .and_then(|path| path.to_str())
            .map(|bakery| FrameAccess::new(bakery, None));
        let scopes = Arc::new(GraphScopeAccess::new(&self.request, self.bakery.as_deref()));
        for module in modules {
            let Some(selected) = self.modules.remove(&module.module_id) else {
                continue;
            };
            match selected {
                ModulePlanningLease::Authored(companion) => companion.reopen(module, layouts)?,
                ModulePlanningLease::Published(lease) => {
                    let access = access
                        .as_ref()
                        .ok_or("selected native namespace has no Bakery frame reader")?;
                    lease.reopen(module, access, &scopes, layouts)?;
                }
            }
        }
        if !self.modules.is_empty() {
            return Err("checked namespace lease has no selected module".into());
        }
        Ok(())
    }

    /// Whether the module's existing companion supplies its declaration facts instead of the local declaration archive.
    pub(super) fn contains(&self, module: &CompilerNodeId) -> bool {
        self.modules.contains_key(module)
    }
}

/// A new request-owned companion or a body and companion already selected from the durable Bakery graph.
#[derive(Serialize, Deserialize)]
pub(super) enum ModulePlanningLease {
    Authored(AuthoredNamespaceCompanion),
    Published(NamespaceLease),
}

impl ModulePlanningLease {
    /// Lend the checked module to which this exact record belongs.
    fn module(&self) -> &CompilerNodeId {
        match self {
            Self::Authored(companion) => &companion.module,
            Self::Published(lease) => &lease.module,
        }
    }
}

/// The immutable typed layout companion freshly written by this request's checker.
#[derive(Serialize, Deserialize)]
pub(super) struct AuthoredNamespaceCompanion {
    module: CompilerNodeId,
    path: PathBuf,
    namespace: String,
    revision: String,
}

impl AuthoredNamespaceCompanion {
    /// Keep the issued file address and the same digests the resident declaration producer recorded.
    pub(super) fn new(module: CompilerNodeId, path: PathBuf, namespace: String, revision: String) -> Self {
        Self {
            module,
            path,
            namespace,
            revision,
        }
    }

    /// Restore the produced witnesses without reconstructing the checked statements that supplied them.
    fn reopen(self, module: &BodyIrModule, layouts: &mut RecordedLayouts) -> Result<(), String> {
        const BOUND: u64 = 64 * 1024 * 1024;
        let input = std::fs::File::open(&self.path).map_err(|why| why.to_string())?;
        let mut bytes = Vec::new();
        input
            .take(BOUND + 1)
            .read_to_end(&mut bytes)
            .map_err(|why| why.to_string())?;
        if crate::byte_lengths::recorded_length(bytes.len()) > BOUND
            || hex::encode(Sha256::digest(&bytes)) != self.revision
        {
            return Err("authored namespace companion differs from its native receipt".into());
        }
        let record = NamespaceLayoutRecord::open_owned(bytes, &self.namespace)?;
        if needs_layouts(module) {
            admit_layout_witnesses(module, &record.layouts()?, layouts);
        }
        let nominals = record.nominal_frames()?;
        let facts = if nominals.0.as_bytes().is_empty() {
            Vec::new()
        } else {
            decode_nominal_frames(nominals.0.as_bytes())?
        };
        layouts.record_plan_frames(module.module_id.path(), record.owned_frames()?, facts, self.revision)
    }
}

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
