//! Leased executable frames paired with their independently authenticated declaration roster.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};

use incan_frontend::checker_records::GraphNamespaceHeader;
use incan_frontend::typechecker::executable_frames::GraphExecutableBodyRows;
use incan_lowering::NamespaceBodyDemand;
use incan_semantics_core::body_ir::{
    Block, Body, BodyIrModule, CallableParamDefault, PanicFact, ScopeInfo, SharedIdentities,
};
use incan_semantics_core::{CanonicalSymbolId, CompilerNodeId};
use internal_models::NamespaceReference;

use super::graph_scope_access::GraphScopeAccess;
use super::namespace_admission::FrameAccess;
use super::namespace_pages::EXECUTABLE_NAMESPACE;

/// One body address in its original namespace list. Instances share a decoded template for the request.
#[derive(Debug)]
struct BodySlot {
    position: usize,
    canonical: Option<CanonicalSymbolId>,
    template: OnceLock<Result<BodyExecution, String>>,
}

/// The executable fields rejoined with the caller's current declaration and specialization.
#[derive(Clone, Debug)]
pub(super) struct BodyExecution {
    pub(super) block: Block,
    pub(super) panic_facts: Vec<PanicFact>,
    pub(super) scopes: Vec<ScopeInfo>,
    pub(super) defaults: Vec<CallableParamDefault>,
    pub(super) named_type_identities: SharedIdentities,
}

impl From<Body> for BodyExecution {
    /// Move only the executable fields the selected declaration needs from its original checked frame.
    fn from(body: Body) -> Self {
        Self {
            block: body.block,
            panic_facts: body.panic_facts,
            scopes: body.scopes,
            defaults: body.params.into_iter().map(|parameter| parameter.default).collect(),
            named_type_identities: body.named_type_identities,
        }
    }
}

/// The request keeps the exact frame reference and only opens the indexed executable on the first body demand.
pub(super) struct NamespaceExecutableFrames {
    reference: NamespaceReference,
    access: FrameAccess,
    scopes: Arc<GraphScopeAccess>,
    module: CompilerNodeId,
    body_count: usize,
    scope_count: usize,
    owners: BTreeMap<CompilerNodeId, Vec<BodySlot>>,
    rows: OnceLock<Result<GraphExecutableBodyRows, String>>,
}

impl std::fmt::Debug for NamespaceExecutableFrames {
    /// Name the lease without traversing its executable payload.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("NamespaceExecutableFrames")
            .field("module", &self.module)
            .field("body_count", &self.body_count)
            .finish_non_exhaustive()
    }
}

impl NamespaceExecutableFrames {
    /// Bind body positions to the same checked head and namespace whose planning companion supplied the roster.
    pub(super) fn new(
        reference: NamespaceReference,
        access: FrameAccess,
        scopes: Arc<GraphScopeAccess>,
        header: &GraphNamespaceHeader,
        roster: &BodyIrModule,
        scope_count: usize,
    ) -> Result<Self, String> {
        let mut owners = BTreeMap::<_, Vec<BodySlot>>::new();
        let mut duplicates = BTreeSet::new();
        for (position, body) in roster.bodies.iter().enumerate() {
            let slots = owners.entry(body.direct_call_id.clone()).or_default();
            if !slots.is_empty() {
                duplicates.insert(&body.direct_call_id);
            }
            slots.push(BodySlot {
                position,
                canonical: body.canonical.clone(),
                template: OnceLock::new(),
            });
        }
        if header
            .lowering_inputs
            .iter()
            .any(|(owner, _)| !owners.contains_key(owner) || duplicates.contains(owner))
        {
            return Err("graph namespace lowering witness does not select exactly one Body IR owner".into());
        }
        Ok(Self {
            reference,
            access,
            scopes,
            module: roster.module_id.clone(),
            body_count: roster.bodies.len(),
            scope_count,
            owners,
            rows: OnceLock::new(),
        })
    }

    /// Read one exact source frame, keeping only templates that can have multiple independent instance consumers.
    pub(super) fn demand(&self, frame: &Body, demand: NamespaceBodyDemand) -> Result<Cow<'_, BodyExecution>, String> {
        let mut slots = self
            .owners
            .get(&frame.direct_call_id)
            .into_iter()
            .flatten()
            .filter(|slot| slot.canonical == frame.canonical);
        let slot = slots
            .next()
            .ok_or_else(|| format!("namespace executable omits its selected frame {}", frame.direct_call_id))?;
        if slots.next().is_some() {
            return Err(format!(
                "namespace executable repeats its selected frame {}",
                frame.direct_call_id
            ));
        }
        let read = || self.read_body(slot.position, frame, demand.reason());
        match demand {
            NamespaceBodyDemand::OrdinaryFrame { .. } => read().map(Cow::Owned),
            NamespaceBodyDemand::GenericInstance => slot
                .template
                .get_or_init(read)
                .as_ref()
                .map(Cow::Borrowed)
                .map_err(Clone::clone),
        }
    }

    /// Admit the namespace directory once and resolve only the demanded row and its selected declaration scope.
    fn read_body(&self, position: usize, frame: &Body, reason: &str) -> Result<BodyExecution, String> {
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
        rows.body(position, frame, |digest| self.scopes.resolve(source, digest, reason))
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
            &self.module,
            self.body_count,
            self.scope_count,
        )
    }
}
