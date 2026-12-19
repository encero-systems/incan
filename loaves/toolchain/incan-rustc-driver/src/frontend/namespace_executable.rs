//! Leased executable frames paired with their independently authenticated declaration roster.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use incan_frontend::typechecker::executable_frames::{GraphExecutableBodyRows, static_initializer_scope_range};
use incan_lowering::{BodyExecution, NamespaceBodyDemand};
use incan_semantics_core::body_ir::{Body, BodyIrModule, StaticInitializer};
use incan_semantics_core::executable_representation::CheckedBodyRole;
use incan_semantics_core::{CanonicalSymbolId, CompilerNodeId};
use internal_models::NamespaceReference;

use super::graph_scope_access::GraphScopeAccess;
use super::namespace_admission::FrameAccess;
use super::namespace_pages::EXECUTABLE_NAMESPACE;

/// One body address in its original namespace list. Instances share a decoded template for the request.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct BodySlot {
    position: usize,
    static_scope: Option<usize>,
    canonical: Option<CanonicalSymbolId>,
    witness: Option<usize>,
    #[serde(skip)]
    template: OnceLock<Result<BodyExecution, String>>,
}

/// The request keeps the exact frame reference and only opens the indexed executable on the first body demand.
pub(super) struct NamespaceExecutableFrames {
    reference: NamespaceReference,
    access: FrameAccess,
    scopes: Arc<GraphScopeAccess>,
    directory: Arc<ExecutableNamespaceRoster>,
    rows: OnceLock<Result<GraphExecutableBodyRows, String>>,
}

/// The authenticated positions of every ordinary or specialized role in the selected namespace.
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct ExecutableNamespaceRoster {
    module: CompilerNodeId,
    body_count: usize,
    scope_count: usize,
    owners: BTreeMap<CompilerNodeId, Vec<BodySlot>>,
    specialized: BTreeMap<CheckedBodyRole, BTreeMap<CompilerNodeId, Vec<BodySlot>>>,
    witnesses: Vec<(CompilerNodeId, String)>,
}

impl std::fmt::Debug for NamespaceExecutableFrames {
    /// Name the lease without traversing its executable payload.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("NamespaceExecutableFrames")
            .field("module", &self.directory.module)
            .field("body_count", &self.directory.body_count)
            .finish_non_exhaustive()
    }
}

impl NamespaceExecutableFrames {
    /// Bind body positions to the same checked head and namespace whose planning companion supplied the roster.
    pub(super) fn new(
        reference: NamespaceReference,
        access: FrameAccess,
        scopes: Arc<GraphScopeAccess>,
        witnesses: Arc<[(CompilerNodeId, String)]>,
        roster: &BodyIrModule,
        scope_count: usize,
    ) -> Result<Self, String> {
        let mut owners = BTreeMap::<_, Vec<BodySlot>>::new();
        for (position, body) in roster.bodies.iter().enumerate() {
            add_slot(&mut owners, body, position, None);
        }
        let mut specialized: BTreeMap<CheckedBodyRole, BTreeMap<CompilerNodeId, Vec<BodySlot>>> = BTreeMap::new();
        let mut static_scopes = static_initializer_scope_range(roster, scope_count)?;
        for (position, storage) in roster.static_declarations.iter().enumerate() {
            if let StaticInitializer::Computed(initializer) = &storage.initial {
                let owners = specialized.entry(CheckedBodyRole::StaticInitializer).or_default();
                if owners.contains_key(&initializer.direct_call_id) {
                    return Err("graph namespace repeats a selected static initializer".into());
                }
                let scope = static_scopes.next().ok_or("missing selected initializer scope")?;
                add_slot(owners, initializer, position, Some(scope));
            }
        }
        for (position, binding) in roster.decorated_bindings.iter().enumerate() {
            add_slot(
                specialized.entry(CheckedBodyRole::OriginalCallable).or_default(),
                &binding.original_body,
                position,
                None,
            );
            if let Some(initializer) = &binding.initializer {
                add_slot(
                    specialized.entry(CheckedBodyRole::DecoratorInitializer).or_default(),
                    initializer,
                    position,
                    None,
                );
            }
        }
        admit_witnesses(&mut owners, &mut specialized, &witnesses)?;
        Ok(Self {
            reference,
            access,
            scopes,
            directory: Arc::new(ExecutableNamespaceRoster {
                module: roster.module_id.clone(),
                body_count: roster.bodies.len(),
                scope_count,
                owners,
                specialized,
                witnesses: witnesses.to_vec(),
            }),
            rows: OnceLock::new(),
        })
    }

    /// Share the already selected role directory with the native receipt writer.
    pub(super) fn roster(&self) -> Arc<ExecutableNamespaceRoster> {
        Arc::clone(&self.directory)
    }

    /// Keep a detached role directory under its exact rebound namespace and scope ranges.
    pub(super) fn from_roster(
        reference: NamespaceReference,
        access: FrameAccess,
        scopes: Arc<GraphScopeAccess>,
        directory: Arc<ExecutableNamespaceRoster>,
    ) -> Self {
        Self {
            reference,
            access,
            scopes,
            directory,
            rows: OnceLock::new(),
        }
    }

    /// Resolve the selected frame with both its direct-call and canonical declaration identities.
    fn select(&self, frame: &Body, role: CheckedBodyRole) -> Result<Option<&BodySlot>, String> {
        let owners = if role == CheckedBodyRole::Callable {
            Some(&self.directory.owners)
        } else {
            self.directory.specialized.get(&role)
        };
        let mut slots = owners
            .and_then(|owners| owners.get(&frame.direct_call_id))
            .into_iter()
            .flatten()
            .filter(|slot| slot.canonical == frame.canonical);
        let slot = slots.next();
        if slots.next().is_some() {
            return Err(format!(
                "namespace executable repeats its selected frame {}",
                frame.direct_call_id
            ));
        }
        Ok(slot)
    }

    /// Require the declared address when a body or its witness is requested.
    fn slot(&self, frame: &Body, role: CheckedBodyRole) -> Result<&BodySlot, String> {
        self.select(frame, role)?.ok_or_else(|| {
            format!(
                "namespace executable omits its selected frame {}",
                role.record_owner(&frame.direct_call_id)
            )
        })
    }

    /// Determine whether this exact role has an authorized row without opening the checked-body record.
    pub(super) fn includes(&self, frame: &Body, role: CheckedBodyRole) -> Result<bool, String> {
        Ok(self.select(frame, role)?.is_some())
    }

    /// Lend the header's authenticated witness without opening the checked-body row.
    pub(super) fn witness(&self, frame: &Body, role: CheckedBodyRole) -> Result<Option<&str>, String> {
        Ok(self
            .slot(frame, role)?
            .witness
            .map(|index| self.directory.witnesses[index].1.as_str()))
    }

    /// Read one exact source frame, keeping only templates that can have multiple independent instance consumers.
    pub(super) fn demand(&self, frame: &Body, demand: NamespaceBodyDemand) -> Result<Cow<'_, BodyExecution>, String> {
        let slot = self.slot(frame, demand.role())?;
        let read = || self.read_body(slot, frame, demand);
        if demand.shares_template(frame) {
            slot.template
                .get_or_init(read)
                .as_ref()
                .map(Cow::Borrowed)
                .map_err(Clone::clone)
        } else {
            read().map(Cow::Owned)
        }
    }

    /// Admit the namespace directory once and resolve only the demanded row and its selected declaration scope.
    fn read_body(&self, slot: &BodySlot, frame: &Body, demand: NamespaceBodyDemand) -> Result<BodyExecution, String> {
        let reason = demand.reason();
        let source = &self.reference.key.identity;
        let _demand = tracing::trace_span!(
            target: "incan::invocation", "incan_driver::demand_namespace_body",
            module = source.as_str(), reason, owner = frame.direct_call_id.path(),
        )
        .entered();
        let rows = self.rows.get_or_init(|| self.open()).as_ref().map_err(Clone::clone)?;
        let _decode = tracing::trace_span!(
            target: "incan::invocation", "incan_rustc_driver::decode_namespace_body_row",
            module = source.as_str(), owner = frame.direct_call_id.path(),
        )
        .entered();
        let position = slot.position;
        let resolve = |digest: &str| self.scopes.resolve(source, digest, reason).map_err(String::from);
        match demand {
            NamespaceBodyDemand::StaticInitializer => rows.static_initializer(
                position,
                frame,
                slot.static_scope.ok_or("missing selected initializer scope")?,
                resolve,
            ),
            NamespaceBodyDemand::DecoratorOriginal => rows.decorator_original(position, frame),
            NamespaceBodyDemand::DecoratorInitializer => rows.decorator_initializer(position, frame),
            _ => rows.body(position, frame, resolve),
        }
        .map(BodyExecution::from)
    }

    /// Authenticate the executable and index its existing body list without restoring the other Body IR nodes.
    fn open(&self) -> Result<GraphExecutableBodyRows, String> {
        let source = &self.reference.key.identity;
        let view = self
            .access
            .frame(source, &self.reference)
            .map_err(|why| format!("graph namespace `{source}` refused: {why:?}"))?;
        let row = internal_models::decode_graph_namespace_view(&view)
            .map_err(|why| format!("graph namespace `{source}` refused: {why:?}"))?;
        if row.module != *source || !row.call_reads_known {
            return Err("selected namespace body disagrees with its admission header".into());
        }
        let reader = EXECUTABLE_NAMESPACE.as_ref().map_err(Clone::clone)?;
        GraphExecutableBodyRows::open(
            reader,
            &row.body_ir,
            source,
            &self.directory.module,
            self.directory.body_count,
            self.directory.scope_count,
        )
    }
}

/// Bind witness rows to exact checked addresses without opening or looking up any executable value.
fn admit_witnesses(
    owners: &mut BTreeMap<CompilerNodeId, Vec<BodySlot>>,
    specialized: &mut BTreeMap<CheckedBodyRole, BTreeMap<CompilerNodeId, Vec<BodySlot>>>,
    inputs: &[(CompilerNodeId, String)],
) -> Result<(), String> {
    for (index, (owner, _)) in inputs.iter().enumerate() {
        let slots = owners.get_mut(owner).or_else(|| {
            specialized
                .iter_mut()
                .find_map(|(&role, frames)| frames.get_mut(&role.direct_owner(owner)?))
        });
        let Some([slot]) = slots.map(Vec::as_mut_slice) else {
            return Err("graph namespace lowering witness does not select exactly one Body IR owner".into());
        };
        if slot.witness.replace(index).is_some() {
            return Err("graph namespace repeats a selected lowering witness".into());
        }
    }
    Ok(())
}

/// Retain a selected owner and its checked address without opening the executable row.
fn add_slot(
    owners: &mut BTreeMap<CompilerNodeId, Vec<BodySlot>>,
    body: &Body,
    position: usize,
    static_scope: Option<usize>,
) {
    owners.entry(body.direct_call_id.clone()).or_default().push(BodySlot {
        position,
        static_scope,
        canonical: body.canonical.clone(),
        witness: None,
        template: OnceLock::new(),
    });
}

#[cfg(test)]
mod tests {
    use super::{BodySlot, admit_witnesses};
    use incan_semantics_core::CompilerNodeId;
    use incan_semantics_core::executable_representation::CheckedBodyRole;
    use std::collections::BTreeMap;

    /// An original and its initializer can share a direct-call owner while selecting different authenticated inputs.
    #[test]
    fn graph_lowering_witnesses_select_exact_executable_roles() -> Result<(), String> {
        let owner = CompilerNodeId::declaration("lease", "echo");
        let slots = || {
            BTreeMap::from([(
                owner.clone(),
                vec![BodySlot {
                    position: 0,
                    static_scope: None,
                    canonical: None,
                    witness: None,
                    template: Default::default(),
                }],
            )])
        };
        let mut callables = slots();
        let original = CheckedBodyRole::OriginalCallable;
        let initializer = CheckedBodyRole::DecoratorInitializer;
        let mut roles = BTreeMap::from([(original, slots()), (initializer, slots())]);
        let inputs = [
            (initializer.record_node(&owner).into_owned(), "init".into()),
            (owner.clone(), "wrapper".into()),
            (original.record_node(&owner).into_owned(), "original".into()),
        ];
        admit_witnesses(&mut callables, &mut roles, &inputs)?;
        assert_eq!(roles[&initializer][&owner][0].witness, Some(0));
        assert_eq!(callables[&owner][0].witness, Some(1));
        assert_eq!(roles[&original][&owner][0].witness, Some(2));
        let missing = CheckedBodyRole::StaticInitializer.record_node(&owner).into_owned();
        assert!(admit_witnesses(&mut callables, &mut roles, &[(missing, "wrong role".into())]).is_err());
        Ok(())
    }
}
