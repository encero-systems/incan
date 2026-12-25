//! Internal canonical-checker test sink. The Incan contract owns schemas, validation, framing and semantic digests;
//! these bootstrap adapters expose existing checked values and current native position bindings as field primitives.

use crate::body_ir::{SettledCallError, SettledCallRead};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use incan_semantics_core::stable_identity::{StableDeclarationContext, StableDeclarationId, StableDeclarationLocation};
use incan_semantics_core::{SemanticSourceTargetKind, SymbolOrigin};

mod namespace_interface;
mod namespace_planning;
mod namespace_planning_error;
mod owner_records;

pub use crate::typechecker::canonical_nodes::NodeBindingError as RecordAdapterFault;
pub use namespace_interface::GraphNamespaceInterface;
pub use namespace_planning::{
    NamespaceDeclarationUse, NamespacePlanningSource, NamespaceReceiverDemand, NamespaceReceiverRow,
};
pub use namespace_planning_error::NamespacePlanningError;
pub use owner_records::CheckedRecordError;
use owner_records::checked_callable_record_outputs;

/// Exact canonical checker profile carried by graph body values and any cache capable of supplying their owners.
pub const GRAPH_BODY_RECORD_PROFILE: &str = internal_models_native::CHECKER_PROFILE;

/// One graph-admitted body pair keyed by the compiler-owned stable declaration identity encoded in both records.
#[derive(Debug, Clone)]
pub struct GraphBodyRecord {
    /// Stable declaration identity authenticated by the Incan checker-record codec.
    pub identity: String,
    /// Pending local-family fields retained for publication through the graph authority.
    pub local: Arc<internal_models_native::CheckerFields>,
    /// Settled final-family fields restored through the ordinary checked-body assembly.
    pub final_value: Arc<internal_models_native::CheckerFields>,
    /// Kernel-decoded source owner frame, when the graph selected a complete Body IR value with the checker
    /// pair. The checker validates its stable owner identity and declaration name before exposing it to Body IR.
    pub body_ir: Option<incan_semantics_core::executable_representation::EncodedOwnerRepresentation>,
}

/// A checked owner completed before a settled-call retry, with its fresh method membership publication rows.
#[derive(Debug, Clone)]
pub struct CompletedGraphBody {
    /// The local and final checker products and the completed Body IR frame.
    pub record: GraphBodyRecord,
    /// The method lookups this activation actually evaluated, in sidecar order within each row.
    pub method_reads: Vec<Vec<String>>,
}

pub use internal_models_native::namespace_layout_records::{NamespacePreparationRecord, NamespaceReceiverCall};

/// Immutable metadata shared by checking and a resident compiler's verified namespace body.
#[derive(Debug, Clone)]
pub struct GraphNamespaceHeader {
    /// Project-relative logical source path used by the source-projection record.
    pub source: String,
    /// Settled argument accesses imported by this namespace at publication.
    pub call_reads: Arc<[SettledCallRead]>,
    /// Positioned receiver inputs this unchanged namespace contributes to the declaring compilation.
    pub stored_callable_evidence: Arc<crate::typechecker::StoredCallableEvidence>,
    /// Ordered checker warnings of the exact positioned source this namespace represents.
    pub warnings: Arc<[crate::diagnostics::CompileError]>,
    /// Authenticated declaration surface. A downstream source check materializes its lookup tables on demand.
    pub interface: Arc<dyn GraphNamespaceInterface>,
    /// Exact external declarations the ordinary checker selected for executable dependency resolution, as stored: each
    /// names a row of [`Self::package_paths`] in place of its span when the table is not empty. Read them through
    /// [`Self::current_package_roots`].
    pub package_roots: Arc<[incan_semantics_core::CanonicalSymbolId]>,
    /// The namespace's package path table; empty when its stored identities carry their spans.
    pub package_paths: Arc<[incan_semantics_core::stable_identity::package_path::PackageDeclarationPath]>,
    /// The namespace's table resolved against the libraries as they are now, and its roots read through it.
    pub resolved_rows: std::sync::OnceLock<ResolvedNamespaceRows>,
    /// Checked executable addresses paired with the lowering witnesses authenticated by this namespace.
    pub lowering_inputs: Arc<[(incan_semantics_core::CompilerNodeId, String)]>,
    /// Independently authenticated input for replaying the source namespace's imported calls.
    pub planning: Option<Arc<dyn NamespacePlanningSource>>,
}

/// A namespace's package path table resolved once against the libraries as they are now, with its roots read through
/// it. Every page of the namespace is restored inside the same rows.
#[derive(Debug, Clone)]
pub struct ResolvedNamespaceRows {
    pub rows: crate::package_paths::ResolvedRows,
    pub package_roots: Arc<[incan_semantics_core::CanonicalSymbolId]>,
}

impl GraphNamespaceHeader {
    /// Resolve the namespace's package path table against `loaves` once and read its roots through it. A path that
    /// names no declaration now, or more than one, refuses the namespace: its module is checked again.
    pub fn resolve_package_roots(
        &self,
        loaves: &Arc<crate::loaf_index::LoafIndex>,
    ) -> Result<&ResolvedNamespaceRows, crate::package_paths::PackagePathRefusal> {
        if let Some(resolved) = self.resolved_rows.get() {
            return Ok(resolved);
        }
        let resolved = resolve_namespace_rows(&self.package_paths, &self.package_roots, loaves)?;
        Ok(self.resolved_rows.get_or_init(|| resolved))
    }

    /// The package roots as the libraries declare them now: through the resolved table, or as stored when the
    /// namespace has no table. A table that was not resolved yields the stored roots, which name rows.
    pub fn current_package_roots(&self) -> &[incan_semantics_core::CanonicalSymbolId] {
        match self.resolved_rows.get() {
            Some(resolved) => &resolved.package_roots,
            None => &self.package_roots,
        }
    }
}

/// Resolve `paths` against `loaves` and read each stored root through the resolved rows.
pub(crate) fn resolve_namespace_rows(
    paths: &[incan_semantics_core::stable_identity::package_path::PackageDeclarationPath],
    stored: &[incan_semantics_core::CanonicalSymbolId],
    loaves: &Arc<crate::loaf_index::LoafIndex>,
) -> Result<ResolvedNamespaceRows, crate::package_paths::PackagePathRefusal> {
    use crate::package_paths::{PackagePathRefusal, ResolvedRows, current_identity};
    if paths.is_empty() {
        return Ok(ResolvedNamespaceRows {
            rows: ResolvedRows::default(),
            package_roots: stored.into(),
        });
    }
    let mut checker = crate::typechecker::TypeChecker::new();
    checker.set_loaves(Arc::clone(loaves));
    let rows = ResolvedRows::resolve(paths, |path| checker.resolve_package_path(path))?;
    let package_roots = rows
        .restore(|| {
            stored
                .iter()
                .cloned()
                .map(current_identity)
                .collect::<Result<Vec<_>, _>>()
        })
        .map_err(|error| PackagePathRefusal::Unreadable(error.to_string()))?;
    Ok(ResolvedNamespaceRows {
        rows,
        package_roots: package_roots.into(),
    })
}

/// What a request names about the Loaf interfaces one offered namespace was checked against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NamespaceLoafInterfaces {
    /// The namespace was selected by a source graph, whose receipts witness what it read; or nothing was offered.
    NotOffered,
    /// The namespace was selected by a key alone; each Loaf it read and that Loaf's interface digest.
    Named(Vec<internal_models_native::LoafInterfaceRead>),
    /// The row is of another model or damaged: the namespace cannot be admitted.
    Unreadable,
}

/// An unchanged namespace admitted by its header. Its interface is materialized when a consumer needs it.
pub type GraphNamespaceAdmission = Arc<GraphNamespaceHeader>;

/// A scope whose immutable bindings were produced by the compiler or admitted from its exact typed record.
#[derive(Debug)]
pub struct ExecutableScopeWitness {
    /// Complete encoded value digest, to be authenticated in the next selected snapshot.
    pub digest: String,
    /// Frame digest previously authenticated at the scope's complete graph key.
    pub revision: Option<Vec<u8>>,
    /// The checked bindings already represented by that value.
    pub bindings: incan_semantics_core::body_ir::SharedIdentities,
}

/// A verified header with one movable, decoded Body IR contribution.
#[derive(Debug)]
pub struct GraphNamespaceRecord {
    pub header: Arc<GraphNamespaceHeader>,
    pub body_ir: incan_semantics_core::body_ir::BodyIrModule,
}

/// Keyed source of independently bounded graph body pages.
pub trait GraphBodyRecordSource: std::fmt::Debug + Send + Sync {
    /// Recognize a staged owner without admitting its contents. An unreadable page still needs ordinary validation.
    fn has_owner(&self, identity: &str) -> bool {
        !matches!(self.read(identity), Ok(None))
    }

    /// Read and authenticate the page for one exact stable owner identity, returning absence without scanning peers.
    fn read(&self, identity: &str) -> Result<Option<GraphBodyRecord>, RecordAdapterFault>;

    /// Ask the graph owner for the checked peers of an admitted namespace reopened by a settled call change. The
    /// failure is the graph owner's own error.
    fn reopen_namespace_peers(
        &self,
        _source: &str,
        _changed: &BTreeSet<String>,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        Ok(())
    }

    /// Read and authenticate one complete editable namespace page by its project-relative source projection.
    fn read_namespace(&self, source: &str) -> Result<Option<GraphNamespaceRecord>, RecordAdapterFault>;

    /// Admit one unchanged namespace by its header alone: the settled call reads it consumed and its declaration
    /// surface, whose frame is opened only when a checker installs it. `None` when the request offers no header for
    /// `source`; the caller then reads the complete namespace.
    fn read_namespace_header(&self, _source: &str) -> Result<Option<GraphNamespaceAdmission>, RecordAdapterFault> {
        Ok(None)
    }

    /// The encoded row naming the Loaf interfaces a namespace selected by a key alone was checked against, when the
    /// request offers one for `source`. The caller decodes it, so an unreadable row reaches the checker as a miss.
    fn read_namespace_loaf_interfaces(&self, _source: &str) -> Result<Option<Vec<u8>>, RecordAdapterFault> {
        Ok(None)
    }

    /// Whether this request can publish executable preparation beside the selected namespace rows.
    fn publishes_namespace_planning(&self) -> bool {
        false
    }

    /// Register a freshly published namespace and the immutable scope values its body depends on.
    fn publish_namespace(
        &self,
        _header: Arc<GraphNamespaceHeader>,
        _value: String,
        _body_ir: internal_models_native::MappedView,
        _executable_scopes: Vec<ExecutableScopeWitness>,
        _preparation: Option<internal_models_native::namespace_layout_records::NamespacePlanningProjection>,
    ) {
    }

    /// Whether this activation already owns the exact header needed to keep a decoded body.
    fn retains_namespace(&self, _source: &str) -> bool {
        false
    }

    /// Keep an unchanged body at the end of this activation if this source owns its verified header.
    fn retain_namespace(&self, _source: &str, _body: &mut incan_semantics_core::body_ir::BodyIrModule) {}

    /// Retain exact authored bytes for namespaces whose decoded state was consumed by native preparation.
    fn settle_namespace_retention(&self) {}
}

/// Immutable eager fixtures or a keyed page source shared by module checkers in one compilation session.
#[derive(Debug, Clone, Default)]
pub struct GraphBodyRecords {
    signature_documentation: Arc<internal_models_native::library_fact_archive::SignatureDocumentation>,
    eager: Arc<BTreeMap<String, GraphBodyRecord>>,
    current: Arc<BTreeMap<String, CompletedGraphBody>>,
    source: Option<Arc<dyn GraphBodyRecordSource>>,
    ranked_owner: Option<Arc<RankedOwner>>,
    call_reads: Arc<Mutex<BTreeMap<String, Arc<[SettledCallRead]>>>>,
    changed_callers: BTreeMap<String, BTreeSet<String>>,
    selected_calls: Arc<Mutex<BTreeMap<String, BTreeMap<String, Vec<SettledCallRead>>>>>,
}

/// One compiler activation shares its exact body-entry count across all of the unit's module checkers.
#[derive(Debug)]
struct RankedOwner {
    identity: String,
    contextual: Option<ContextualRank>,
    summaries: BTreeSet<String>,
    attempts: AtomicUsize,
    missing_peer: AtomicBool,
    damaged_input: AtomicBool,
}

/// A body-only edit scheduled from the graph's certified import order.
#[derive(Debug)]
struct ContextualRank {
    module: String,
    rank: i64,
    certificate: String,
    statement_entries: AtomicUsize,
}

/// Canonical field primitives emitted for one checked top-level free function.
///
/// This bootstrap publication view exposes no checker state and retains only values already emitted by their
/// declaration, local and final producer boundaries.
#[derive(Debug, Clone)]
pub struct CheckedOwnerRecordFields {
    /// Source spelling used to match the independently projected owner source record.
    pub name: String,
    /// Current physical owner span used only to pair this fresh record output with its native Body IR frame.
    pub span: crate::ast::Span,
    /// Stable declaration identity shared by the checker-record values and their eligibility decision.
    pub identity: String,
    /// Declaration-family fields.
    pub declaration: internal_models_native::CheckerFields,
    /// Pending local-family fields.
    pub local: internal_models_native::CheckerFields,
    /// Settled final-family fields.
    pub final_value: internal_models_native::CheckerFields,
    /// The invocation's witnessed native reads. These travel beside the owner rows, which retain only selectors.
    pub rust_witnesses: BTreeMap<String, Arc<crate::loaf_index::RustLookupWitness>>,
    /// Exact overload families the checked owner enumerated before selecting its dispatch.
    pub method_lookups: Option<Vec<CheckedMethodLookup>>,
    /// Exact project and package declaration records read by this owner, derived from checked semantic facts.
    pub dependency_reads: Vec<CheckedOwnerDependencyRead>,
}

/// One same-project instance-method lookup and its signature-addressed candidate members.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct CheckedMethodLookup {
    pub module: Vec<String>,
    pub receiver: String,
    pub method: String,
    pub candidates: Vec<String>,
}

/// Project or package declaration source read by one checked owner.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct CheckedOwnerDependencyRead {
    /// Canonical package identity, or `None` for another module in the current project.
    pub package: Option<String>,
    /// Canonical logical module segments within the package source root.
    pub module_path: Vec<String>,
    /// Declaration spelling at the provider site.
    pub declaration_name: String,
    /// Stable checked identity of the declaration whose declaration record authenticates this read.
    pub declaration_identity: String,
    /// Compiler-owned semantic subject that introduced this exact dependency edge.
    pub reference_subject: String,
}

/// One checked owner that cannot publish the complete record triple required for body reuse.
#[derive(Debug, Clone)]
pub struct CheckedOwnerRecordFallback {
    /// Source spelling used to match the independently projected owner source record.
    pub name: String,
    /// Stable declaration identity used by the explicit full-source eligibility value, when the identity producer
    /// itself succeeded. Its absence is an explicit fallback condition rather than a fabricated stable identity.
    pub identity: Option<String>,
    /// Exact producer-stage refusal or missing-output invariant that excluded this owner.
    pub reason: String,
    /// Every unsupported checked artifact grouped by its canonical family and native field.
    pub artifact_refusals: Vec<String>,
    /// The declarations the owner's checked body names, when they were resolved before it fell back: its module's
    /// namespace record carries that body, so the namespace reads them.
    pub dependency_reads: Vec<CheckedOwnerDependencyRead>,
}

/// Complete publication decision for one checked top-level free function.
#[derive(Debug, Clone)]
pub enum CheckedOwnerRecordOutput {
    /// All three checker-record producer values are present.
    Value(CheckedOwnerRecordFields),
    /// The owner remains on full-source checking for the stated reason.
    Fallback(CheckedOwnerRecordFallback),
}

/// Name the checked artifact field one record row carries, as the checker reuse report groups refused fields.
///
/// A generated artifact row leads with its family's row tag and names its native field third. Any other row carries
/// no artifact field.
pub fn record_row_artifact_field(row: &[String]) -> Option<String> {
    let family = match row.first()?.as_str() {
        "artifact-call" => "CallArtifacts",
        "artifact-protocol" => "ProtocolArtifacts",
        "artifact-rust" => "RustInteropArtifacts",
        _ => return None,
    };
    Some(format!("{family}.{}", row.get(2)?))
}

impl GraphBodyRecords {
    /// Bind the documentation read sets of namespaces the graph offered to this compilation.
    pub fn with_signature_documentation(
        mut self,
        reads: internal_models_native::library_fact_archive::SignatureDocumentation,
    ) -> Self {
        self.signature_documentation = Arc::new(reads);
        self
    }

    /// Retain the read set only for a namespace this activation restored without checking its source.
    pub fn restored_signature_documentation(
        &self,
        source: &str,
    ) -> Option<&BTreeSet<internal_models_native::library_fact_archive::SignatureDocumentationRead>> {
        self.signature_documentation.get(source)
    }

    /// Whether the active graph transport accepts independently addressed namespace preparation.
    pub fn publishes_namespace_planning(&self) -> bool {
        self.source
            .as_ref()
            .is_some_and(|reader| reader.publishes_namespace_planning())
    }

    /// Build one identity-keyed inventory, refusing duplicate identities rather than selecting by input order.
    pub fn new(records: Vec<GraphBodyRecord>) -> Result<Self, RecordAdapterFault> {
        let mut selected = BTreeMap::new();
        for record in records {
            let identity = record.identity.clone();
            if selected.insert(identity, record).is_some() {
                return Err(RecordAdapterFault::InvalidField("duplicate graph body identity".into()));
            }
        }
        Ok(Self {
            eager: Arc::new(selected),
            source: None,
            ..Self::default()
        })
    }

    /// Bind a lazy source whose implementation reads only the exact stable owner requested by the checker.
    pub fn from_source(source: Arc<dyn GraphBodyRecordSource>) -> Self {
        Self {
            eager: Arc::new(BTreeMap::new()),
            source: Some(source),
            ..Self::default()
        }
    }

    /// Evaluate one stable owner, admitting only the settled body summaries named by its read envelope.
    pub fn for_ranked_owner(mut self, identity: &str, summaries: BTreeSet<String>) -> Self {
        self.ranked_owner = Some(Arc::new(RankedOwner {
            identity: identity.to_owned(),
            contextual: None,
            summaries,
            attempts: AtomicUsize::new(0),
            missing_peer: AtomicBool::new(false),
            damaged_input: AtomicBool::new(false),
        }));
        self
    }

    /// Schedule a graph-selected source edit inside the ordinary native compilation and its imported interfaces.
    pub fn for_contextual_ranked_owner(
        mut self,
        identity: String,
        module: String,
        rank: i64,
        certificate: String,
    ) -> Self {
        self.ranked_owner = Some(Arc::new(RankedOwner {
            identity,
            contextual: Some(ContextualRank {
                module,
                rank,
                certificate,
                statement_entries: AtomicUsize::new(0),
            }),
            summaries: BTreeSet::new(),
            attempts: AtomicUsize::new(0),
            missing_peer: AtomicBool::new(false),
            damaged_input: AtomicBool::new(false),
        }));
        self
    }

    /// The only body allowed to run during a standalone ranked reader activation.
    pub(crate) fn ranked_owner(&self) -> Option<&str> {
        self.ranked_owner
            .as_ref()
            .filter(|owner| owner.contextual.is_none())
            .map(|owner| owner.identity.as_str())
    }

    /// The exact body requested by either ranked entry point.
    pub(crate) fn demanded_owner(&self) -> Option<&str> {
        self.ranked_owner.as_ref().map(|owner| owner.identity.as_str())
    }

    /// Whether this native compilation carries a graph-authorized contextual edit.
    pub fn has_contextual_rank(&self) -> bool {
        self.ranked_owner
            .as_ref()
            .is_some_and(|owner| owner.contextual.is_some())
    }

    /// Add this checked module's actual statement entries, including methods and properties.
    pub fn count_contextual_statements(&self, count: usize) {
        if let Some(context) = self.ranked_owner.as_ref().and_then(|owner| owner.contextual.as_ref()) {
            context.statement_entries.fetch_add(count, Ordering::Relaxed);
        }
    }

    /// Account for the physical body entries of this certified edit after the native checker has settled.
    /// A peer miss keeps ordinary correctness and is visible as a declined ranked activation.
    pub fn report_contextual_ranked_owner(&self) {
        let Some(owner) = &self.ranked_owner else { return };
        let Some(context) = &owner.contextual else { return };
        let Some((entries, missing_peer, damaged_input)) = self.ranked_admission() else {
            return;
        };
        let statement_entries = context.statement_entries.load(Ordering::Relaxed);
        tracing::debug!(target: "incan::invocation", owner = %owner.identity, module = %context.module,
            rank = context.rank, certificate = %context.certificate, entries, statement_entries, missing_peer, damaged_input,
            admitted = entries == 1 && statement_entries == 1 && !missing_peer && !damaged_input,
            "settled contextual ranked body demand");
    }

    /// Permit one standalone statement entry. Contextual checks also measure ordinary compilation's peer misses.
    pub(crate) fn enter_ranked_owner(&self, identity: Option<&str>) -> bool {
        let Some(owner) = &self.ranked_owner else { return true };
        if identity != Some(owner.identity.as_str()) {
            if owner.contextual.is_some() {
                owner.missing_peer.store(true, Ordering::Relaxed);
                return true;
            }
            return false;
        }
        let prior = owner.attempts.fetch_add(1, Ordering::Relaxed);
        prior == 0 || owner.contextual.is_some()
    }

    /// The observed statement entries, contextual peer misses, and invalid selected records.
    pub fn ranked_admission(&self) -> Option<(usize, bool, bool)> {
        self.ranked_owner.as_ref().map(|owner| {
            (
                owner.attempts.load(Ordering::Relaxed),
                owner.missing_peer.load(Ordering::Relaxed),
                owner.damaged_input.load(Ordering::Relaxed),
            )
        })
    }

    /// An invalid graph record must not be reported as a peer for which there was simply no prior value.
    pub(crate) fn refuse_ranked_input(&self) {
        if let Some(owner) = &self.ranked_owner {
            owner.damaged_input.store(true, Ordering::Relaxed);
        }
    }

    /// Give the active graph the first opportunity to check its demanded owner or authenticate a staged peer.
    pub(crate) fn selects_owner(&self, owner: &StableDeclarationId) -> bool {
        if self.ranked_owner.is_none() && self.current.is_empty() && self.is_empty() {
            return false;
        }
        let identity = owner.render_compact();
        if let Some(ranked) = self.ranked_owner.as_ref().filter(|ranked| ranked.contextual.is_none()) {
            return ranked.identity == identity || ranked.summaries.contains(&identity);
        }
        self.demanded_owner() == Some(identity.as_str())
            || self.current.contains_key(&identity)
            || self.eager.contains_key(&identity)
            || self.source.as_ref().is_some_and(|source| source.has_owner(&identity))
    }

    /// Read one exact declaration's already codec-validated pair without scanning unrelated owner pages.
    pub(crate) fn get(&self, identity: &str) -> Result<Option<GraphBodyRecord>, RecordAdapterFault> {
        if self.demanded_owner() == Some(identity) {
            return Ok(None);
        }
        if !self.allows_ranked_summary(identity) {
            return Ok(None);
        }
        let current = self.current.get(identity).map(|body| &body.record);
        let mut record = match current.or_else(|| self.eager.get(identity)) {
            Some(record) => Some(record.clone()),
            None => match &self.source {
                Some(source) => source.read(identity)?,
                None => None,
            },
        };
        if let Some(selected) = &mut record
            && let Some(frame) = &mut selected.body_ir
        {
            let source = &frame.source;
            let reader = frame.body.direct_call_id.path();
            if self
                .changed_callers
                .get(source)
                .is_some_and(|owners| owners.contains(reader))
            {
                selected.body_ir = None;
                return Ok(record);
            }
            let reads = if let Some(witness) = &frame.call_witness {
                let reads =
                    internal_models::decode_owner_call_reads(&frame.identity, &reader.to_owned(), source, witness)
                        .map_err(RecordAdapterFault::InvalidField)?;
                Some(
                    reads
                        .into_iter()
                        .map(|read| SettledCallRead {
                            reader: read.reader,
                            target: read.target,
                            digest: read.digest,
                        })
                        .collect(),
                )
            } else {
                self.call_reads
                    .lock()
                    .map_err(|_| RecordAdapterFault::InvalidField("settled call witness lock poisoned".into()))?
                    .get(source)
                    .map(|reads| reads.iter().filter(|r| r.reader == reader).cloned().collect())
            };
            if let Some(reads) = reads {
                self.selected_calls
                    .lock()
                    .map_err(|_| RecordAdapterFault::InvalidField("settled call reader lock poisoned".into()))?
                    .entry(source.clone())
                    .or_default()
                    .insert(reader.to_owned(), reads);
            } else if crate::body_ir::needs_call_witness(&mut frame.body) {
                selected.body_ir = None;
            }
        }
        Ok(record)
    }

    /// Limit standalone restoration to this reader's requested summaries.
    pub(crate) fn allows_ranked_summary(&self, identity: &str) -> bool {
        self.ranked_owner
            .as_ref()
            .is_none_or(|ranked| ranked.contextual.is_some() || ranked.summaries.contains(identity))
    }

    /// Check whether staging supplied the pair for a required summary, without opening the record.
    pub fn offers_summary(&self, identity: &str) -> bool {
        self.current.contains_key(identity)
            || self.eager.contains_key(identity)
            || self.source.as_ref().is_some_and(|source| source.has_owner(identity))
    }

    /// Read one complete namespace and remember only the settled ownership contracts it consumed.
    pub fn namespace(&self, source: &str) -> Result<Option<GraphNamespaceRecord>, RecordAdapterFault> {
        if self.changed_callers.contains_key(source) {
            return Ok(None);
        }
        let Some(records) = &self.source else {
            return Ok(None);
        };
        let record = records.read_namespace(source)?;
        if let Some(row) = &record {
            self.call_reads
                .lock()
                .map_err(|_| RecordAdapterFault::InvalidField("settled call witness lock poisoned".into()))?
                .insert(source.to_owned(), Arc::clone(&row.header.call_reads));
        }
        Ok(record)
    }

    /// Admit one namespace by its header, remembering the settled call contracts it consumed, as [`Self::namespace`]
    /// does; `None` when no header is offered for it, or when a changed call contract reopened its callers.
    pub fn namespace_admission(&self, source: &str) -> Result<Option<GraphNamespaceAdmission>, RecordAdapterFault> {
        if self.changed_callers.contains_key(source) {
            return Ok(None);
        }
        let Some(records) = &self.source else {
            return Ok(None);
        };
        let admission = records.read_namespace_header(source)?;
        if let Some(admitted) = &admission {
            self.call_reads
                .lock()
                .map_err(|_| RecordAdapterFault::InvalidField("settled call witness lock poisoned".into()))?
                .insert(source.to_owned(), Arc::clone(&admitted.call_reads));
        }
        Ok(admission)
    }

    /// The Loaf interfaces the request names for a namespace it selected by a key alone (see
    /// [`NamespaceLoafInterfaces`]).
    pub fn namespace_loaf_interfaces(&self, source: &str) -> Result<NamespaceLoafInterfaces, RecordAdapterFault> {
        let Some(records) = &self.source else {
            return Ok(NamespaceLoafInterfaces::NotOffered);
        };
        Ok(match records.read_namespace_loaf_interfaces(source)? {
            None => NamespaceLoafInterfaces::NotOffered,
            Some(encoded) => match internal_models_native::decode_namespace_loaf_interfaces(&encoded, source) {
                Ok(named) => NamespaceLoafInterfaces::Named(named),
                Err(_) => NamespaceLoafInterfaces::Unreadable,
            },
        })
    }

    /// Return only the call contracts of a namespace actually restored by this attempt.
    pub fn settled_call_reads(&self, source: &str) -> Result<Vec<SettledCallRead>, SettledCallError> {
        self.call_reads
            .lock()
            .map_err(|_| SettledCallError::WitnessLockPoisoned)?
            .get(source)
            .map(|reads| reads.to_vec())
            .ok_or_else(|| SettledCallError::MissingWitness {
                namespace: source.to_owned(),
            })
    }

    /// Register complete output so the next activation can authenticate the selected value and its scope suppliers.
    pub fn publish_namespace(
        &self,
        header: Arc<GraphNamespaceHeader>,
        value: String,
        body_ir: internal_models_native::MappedView,
        executable_scopes: Vec<ExecutableScopeWitness>,
        preparation: Option<internal_models_native::namespace_layout_records::NamespacePlanningProjection>,
    ) {
        if let Some(reader) = &self.source {
            reader.publish_namespace(header, value, body_ir, executable_scopes, preparation);
        }
    }

    /// Settle the exact encoded products left over once native preparation returns each available decoded body.
    pub fn settle_namespace_retention(&self) {
        if let Some(reader) = &self.source {
            reader.settle_namespace_retention();
        }
    }

    /// Whether this request can put the checked body back beside a selected namespace.
    pub fn retains_namespace(&self, source: &str) -> bool {
        self.source
            .as_ref()
            .is_some_and(|reader| reader.retains_namespace(source))
    }

    /// Return one unchanged namespace body after the native consumer finishes using it.
    pub fn retain_namespace(&self, source: &str, body: &mut incan_semantics_core::body_ir::BodyIrModule) {
        if let Some(reader) = &self.source {
            reader.retain_namespace(source, body);
        }
    }

    /// Per-owner admissions inside a module that was rebuilt. The complete checked namespace did not supply these
    /// bodies.
    pub fn selected_call_reads(&self, source: &str) -> Result<Vec<SettledCallRead>, SettledCallError> {
        let selected = self
            .selected_calls
            .lock()
            .map_err(|_| SettledCallError::ReaderLockPoisoned)?;
        let Some(owners) = selected.get(source) else {
            return Ok(Vec::new());
        };
        Ok(owners
            .iter()
            .filter(|(reader, _)| {
                !self
                    .changed_callers
                    .get(source)
                    .is_some_and(|dirty| dirty.contains(*reader))
            })
            .flat_map(|(_, reads)| reads.iter().cloned())
            .collect())
    }

    /// Reuse completed source work and its publication evidence across a call-contract retry in this activation.
    pub fn retain_current(&mut self, values: Vec<CompletedGraphBody>) {
        let current = Arc::make_mut(&mut self.current);
        for value in values {
            current.insert(value.record.identity.clone(), value);
        }
    }

    /// Read the method memberships produced earlier in this activation for a completed owner.
    pub fn current_method_reads(&self, identity: &str) -> Option<&[Vec<String>]> {
        Some(&self.current.get(identity)?.method_reads)
    }

    /// Reopen exactly these readers' executable bodies. Their checked local and final products remain admissible.
    pub fn reopen_callers(&mut self, changes: BTreeMap<String, BTreeSet<String>>) -> Result<(), SettledCallError> {
        let mut added = false;
        for (source, owners) in changes {
            let current = self.changed_callers.entry(source.clone()).or_default();
            let before = current.len();
            current.extend(owners);
            if current.len() != before {
                added = true;
                let admitted = self
                    .call_reads
                    .lock()
                    .map_err(|_| SettledCallError::WitnessLockPoisoned)?
                    .contains_key(&source);
                if let Some(records) = &self.source
                    && admitted
                {
                    records
                        .reopen_namespace_peers(&source, current)
                        .map_err(SettledCallError::Reopen)?;
                }
            }
        }
        if !added {
            return Err(SettledCallError::NoProgress);
        }
        self.selected_calls
            .lock()
            .map_err(|_| SettledCallError::ReaderLockPoisoned)?
            .clear();
        Ok(())
    }

    /// Reopen a retained namespace whose external declaration positions changed. Its individual owners are
    /// available for normal checked reuse under the current provider instance.
    pub fn reopen_namespace_headers(&mut self, sources: BTreeSet<String>) -> Result<(), SettledCallError> {
        let mut added = false;
        for source in sources {
            let std::collections::btree_map::Entry::Vacant(slot) = self.changed_callers.entry(source.clone()) else {
                continue;
            };
            let peers = BTreeSet::new();
            if let Some(records) = &self.source {
                records
                    .reopen_namespace_peers(&source, &peers)
                    .map_err(SettledCallError::Reopen)?;
            }
            slot.insert(peers);
            added = true;
        }
        if !added {
            return Err(SettledCallError::NoProgress);
        }
        self.selected_calls
            .lock()
            .map_err(|_| SettledCallError::ReaderLockPoisoned)?
            .clear();
        Ok(())
    }

    /// Report whether this transport carries any graph-selected bodies.
    pub fn is_empty(&self) -> bool {
        self.eager.is_empty() && self.source.is_none()
    }
}

/// Return one fixture owner's field primitives and destroy its native checker before returning. `declaration`
/// selects the independent declaration/default writer; false selects the settled statement owner.
pub fn fixture_record(
    source: &str,
    name: &str,
    declaration: bool,
) -> Result<internal_models_native::CheckerFields, RecordAdapterFault> {
    crate::typechecker::body_check::records::fixture_record(source, name, declaration)
}

/// Rebind canonical primitives through a new fixture revision and compare every native field with a separate cold
/// baseline. Returns rendered current diagnostics. This test sink is neither a production source nor a reuse counter.
pub fn verify_fixture(
    source: &str,
    name: &str,
    fields: internal_models_native::CheckerFields,
) -> Result<Vec<String>, RecordAdapterFault> {
    crate::typechecker::body_check::records::verify_fixture(source, name, fields)
}

/// Test-only cold comparison for a fixture whose nominal facts come from one admitted Loaf dependency.
#[cfg(test)]
fn verify_fixture_with_loaves(
    source: &str,
    name: &str,
    fields: internal_models_native::CheckerFields,
    loaves: Arc<crate::loaf_index::LoafIndex>,
    module_path: Vec<String>,
) -> Result<Vec<String>, RecordAdapterFault> {
    crate::typechecker::body_check::records::verify_fixture_with_loaves(source, name, fields, loaves, module_path)
}

/// Enter one local producer from decoded declaration and environment values, then discard its private checker.
///
/// The adapter accepts no ambient [`crate::typechecker::TypeChecker`]. It collects only the supplied revision's
/// declaration headers, installs the decoded records, enters the selected declaration's existing
/// `BodyCheckScope`, and returns that one producer output before settlement.
pub fn produce_local_record(
    source: &str,
    name: &str,
    declaration: internal_models_native::CheckerFields,
    environment: Vec<(String, String, internal_models_native::CheckerFields)>,
) -> Result<internal_models_native::CheckerFields, RecordAdapterFault> {
    crate::typechecker::body_check::records::produce_local_record(source, name, declaration, environment)
}

/// Project the lookup names of a straight-line scalar owner from its checked bindings.
/// An unsupported expression or declaration keeps the broader namespace witness.
pub fn closed_scalar_scopes(
    program: &crate::ast::Program,
    checker: &crate::typechecker::TypeChecker,
) -> BTreeMap<crate::ast::Span, Vec<String>> {
    use crate::ast::{Declaration, ParamKind, Statement, Type};
    use crate::symbols::ResolvedType;
    use incan_lang::lang::types::{BuiltinTypeName, builtin_type_name};
    let mut scopes = BTreeMap::new();
    for item in &program.declarations {
        let Declaration::Function(function) = &item.node else {
            continue;
        };
        let documentation = crate::documentation::leading_documentation(&function.body);
        let [statement] = &function.body[documentation..] else {
            continue;
        };
        let expression = match &statement.node {
            Statement::Return(Some(value)) | Statement::Expr(value) => value,
            _ => continue,
        };
        if !function.decorators.is_empty()
            || !function.type_params.is_empty()
            || !function.surface_modifiers.is_empty()
            || function.result_source.is_some()
            || function
                .params
                .iter()
                .any(|p| p.node.kind != ParamKind::Normal || p.node.default.is_some() || p.node.is_mut)
        {
            continue;
        }
        let Some(binding) = checker.declaration_view().function(item.span) else {
            continue;
        };
        let Some(identity) = &binding.identity else { continue };
        if binding.is_async || binding.params.len() != function.params.len() || !function.name.is_ascii() {
            continue;
        }
        let actual = binding
            .params
            .iter()
            .map(|p| &p.ty)
            .chain(std::iter::once(&binding.return_type));
        let mut names = BTreeSet::from([function.name.clone()]);
        let types = function
            .params
            .iter()
            .map(|p| &p.node.ty.node)
            .chain(std::iter::once(&function.return_type.node));
        let scalar = types.zip(actual).all(|(ty, resolved)| {
            if matches!(ty, Type::Unit) {
                return *resolved == ResolvedType::Unit;
            }
            let Type::Simple(name) = ty else { return false };
            if ResolvedType::builtin_simple(name).as_ref() != Some(resolved) {
                return false;
            }
            if *resolved == ResolvedType::Unit {
                names.insert(name.clone());
                return true;
            }
            let Some(kind @ (BuiltinTypeName::Numeric(_) | BuiltinTypeName::StringLike(_))) = builtin_type_name(name)
            else {
                return false;
            };
            names.insert(name.clone());
            names.insert(kind.canonical().to_owned());
            true
        });
        if scalar
            && collect_scalar_lookup_names(expression, function, &identity.origin, checker.type_info(), &mut names)
        {
            scopes.insert(item.span, names.into_iter().collect());
        }
    }
    scopes
}

/// Record plain scalar calls through checked declarations, including operands of formatting that selected no
/// source display method.
fn collect_scalar_lookup_names(
    value: &crate::ast::Spanned<crate::ast::Expr>,
    function: &crate::ast::FunctionDecl,
    origin: &incan_semantics_core::SymbolOrigin,
    facts: &crate::typechecker::TypeCheckInfo,
    names: &mut BTreeSet<String>,
) -> bool {
    use crate::ast::{CallArg, Expr, FStringFormat, FStringPart};
    use crate::symbols::ResolvedType;
    use incan_lang::lang::builtins::BuiltinFnId;
    use incan_semantics_core::SemanticSourceTargetKind;
    if !matches!(
        facts.expr_type(value.span),
        Some(
            ResolvedType::Int
                | ResolvedType::Float
                | ResolvedType::Bool
                | ResolvedType::Numeric(_)
                | ResolvedType::Str
                | ResolvedType::FrozenStr
                | ResolvedType::Unit
        )
    ) {
        return false;
    }
    match &value.node {
        Expr::Literal(_) => true,
        Expr::Ident(name) => function.params.iter().any(|p| p.node.name == *name),
        Expr::FString(parts) => parts.iter().all(|part| match part {
            FStringPart::Literal(_) => true,
            FStringPart::Expr {
                expr,
                format: FStringFormat::Display | FStringFormat::Debug,
            } => {
                !facts.calls.source_display_methods.contains_key(&expr.span)
                    && collect_scalar_lookup_names(expr, function, origin, facts, names)
            }
            FStringPart::Expr { .. } => false,
        }),
        Expr::Call(callee, type_args, args) if type_args.is_empty() => {
            let Expr::Ident(name) = &callee.node else { return false };
            let print = facts.resolved_builtin_call(value.span) == Some(BuiltinFnId::Print);
            let local = facts.resolved_identity(callee.span).is_some_and(|target| {
                target.kind == SemanticSourceTargetKind::Function
                    && &target.origin == origin
                    && target.declaration_name == *name
                    && facts.declarations.source_identities.contains_key(target)
            });
            if !print && !local {
                return false;
            }
            names.insert(name.clone());
            args.iter().all(|arg| {
                matches!(arg, CallArg::Positional(value) if collect_scalar_lookup_names(value, function, origin, facts, names))
            })
        }
        _ => false,
    }
}

/// Obtain a new declaration for a closed scalar owner using only its current source and previous stable identity.
/// `None` requests ordinary compiler discovery for syntax or bindings outside this independently checked family.
pub fn produce_closed_declaration(
    source: &str,
    name: &str,
    previous: internal_models_native::CheckerFields,
) -> Result<Option<internal_models_native::CheckerFields>, RecordAdapterFault> {
    crate::typechecker::body_check::records::produce_closed_declaration(source, name, previous)
}

/// Enter one final producer from decoded local fields, settle that owner, and discard its private checker.
///
/// This adapter accepts no ambient [`crate::typechecker::TypeChecker`] and performs no body checking. It collects
/// only current source coordinates and headers, restores one authenticated local value, enters the existing
/// settlement operation and returns that owner's final fields.
pub fn produce_final_record(
    source: &str,
    name: &str,
    local: internal_models_native::CheckerFields,
    environment: Vec<(String, String, internal_models_native::CheckerFields)>,
) -> Result<internal_models_native::CheckerFields, RecordAdapterFault> {
    crate::typechecker::body_check::records::produce_final_record(source, name, local, environment)
}

/// Collect one explicit publication decision per top-level free function after a successful program check.
///
/// Complete triples expose only values that crossed their owning producer boundaries. Any missing producer output
/// becomes a fallback with its exact refusal; a checked owner is never silently omitted.
pub fn checked_owner_record_outputs(
    program: &crate::ast::Program,
    checker: &crate::typechecker::TypeChecker,
    module_path: &[String],
) -> Result<Vec<CheckedOwnerRecordOutput>, CheckedRecordError> {
    checked_record_outputs(program, checker, module_path, None)
}

/// Read the completed checker products of the single function named by an ordinary ranked demand.
pub fn checked_record_outputs(
    program: &crate::ast::Program,
    checker: &crate::typechecker::TypeChecker,
    module_path: &[String],
    name: Option<&str>,
) -> Result<Vec<CheckedOwnerRecordOutput>, CheckedRecordError> {
    let owners = program.declarations.iter().filter_map(|declaration| {
        let crate::ast::Declaration::Function(function) = &declaration.node else {
            return None;
        };
        name.is_none_or(|selected| selected == function.name).then_some((
            function.name.as_str(),
            declaration.span,
            false,
        ))
    });
    checked_callable_record_outputs(program, checker, module_path, owners)
}

/// Publish graph products for ordinary functions and concrete nominal methods under their checked source identity.
pub fn checked_graph_record_outputs(
    program: &crate::ast::Program,
    checker: &crate::typechecker::TypeChecker,
    module_path: &[String],
) -> Result<Vec<CheckedOwnerRecordOutput>, CheckedRecordError> {
    checked_graph_callable_outputs(program, checker, module_path, false, None)
}

/// Publish the ordinary checker product for one requested stable callable, including a concrete nominal method.
pub fn checked_ranked_record_output(
    program: &crate::ast::Program,
    checker: &crate::typechecker::TypeChecker,
    module_path: &[String],
    identity: &str,
) -> Result<Vec<CheckedOwnerRecordOutput>, CheckedRecordError> {
    checked_graph_callable_outputs(program, checker, module_path, false, Some(identity))
}

/// Account for every concrete library method, including methods that cannot emit a checked record.
pub fn checked_library_graph_record_outputs(
    program: &crate::ast::Program,
    checker: &crate::typechecker::TypeChecker,
    module_path: &[String],
) -> Result<Vec<CheckedOwnerRecordOutput>, CheckedRecordError> {
    checked_graph_callable_outputs(program, checker, module_path, true, None)
}

/// Collect concrete callable owners, retaining unavailable methods when the caller needs a full library census.
fn checked_graph_callable_outputs(
    program: &crate::ast::Program,
    checker: &crate::typechecker::TypeChecker,
    module_path: &[String],
    require_complete_census: bool,
    demanded: Option<&str>,
) -> Result<Vec<CheckedOwnerRecordOutput>, CheckedRecordError> {
    let mut owners = Vec::new();
    for declaration in &program.declarations {
        if let crate::ast::Declaration::Function(function) = &declaration.node {
            owners.push((function.name.as_str(), declaration.span, false));
        }
        for method in crate::typechecker::canonical_nodes::nominal_methods(&declaration.node) {
            if method.node.body.is_some()
                && (require_complete_census || checker.available_declaration_record(method.span).is_some())
            {
                owners.push((method.node.name.as_str(), method.span, true));
            }
        }
    }
    checked_callable_record_outputs(
        program,
        checker,
        module_path,
        owners.into_iter().filter(|(_, span, _)| {
            demanded.is_none_or(|identity| {
                crate::typechecker::canonical_nodes::SemanticNodeBindings::identity(checker, program, *span)
                    .is_ok_and(|owner| owner.render_compact() == identity)
            })
        }),
    )
}

impl crate::typechecker::TypeChecker {
    /// Attribute enumerations to the selected body view, after speculative method choices have been discarded.
    fn checked_method_lookups(&self, owner: crate::ast::Span) -> Option<Vec<CheckedMethodLookup>> {
        let body = self.checked_body(owner)?;
        let mut result = BTreeSet::new();
        for (span, call) in &body.calls().resolved_method_calls {
            let lookup = call.lookup.as_ref()?;
            let incan_semantics_core::SymbolOrigin::Module(module) = &lookup.receiver.origin else {
                return None;
            };
            let mut members = Vec::with_capacity(lookup.candidates.len());
            for candidate in &lookup.candidates {
                if candidate.origin == lookup.receiver.origin
                    && lookup.receiver.declaration_span.start <= candidate.declaration_span.start
                    && candidate.declaration_span.end <= lookup.receiver.declaration_span.end
                {
                    // A checked namespace already supplies the exact keys for its own overloads.
                    let key = self
                        .type_info()
                        .declarations
                        .source_identities
                        .get(candidate)
                        .filter(|identity| identity.signature.is_some())
                        .map(StableDeclarationId::render_compact)
                        .or_else(|| self.dependency_member_keys.get(candidate).cloned())?;
                    members.push(key);
                } else if lookup.candidates.len() == 1
                    && matches!(candidate.origin, incan_semantics_core::SymbolOrigin::Package { .. })
                    && body.references().resolved_identities.get(span) == Some(candidate)
                {
                    // An admitted package owns the sole adopted method and supplies its separate dependency
                    // witness. The receiver source guards the adoption and any newly authored override.
                    let context = body.references().stable_declaration_contexts.get(span)?;
                    members.push(
                        self.stable_dependency_identity_with_context(candidate, Some(context))?
                            .render_compact(),
                    );
                } else {
                    return None;
                }
            }
            members.sort();
            members.dedup();
            if members.len() != lookup.candidates.len() {
                return None;
            }
            result.insert(CheckedMethodLookup {
                module: module.clone(),
                receiver: lookup.receiver.declaration_name.clone(),
                method: call.method.clone(),
                candidates: members,
            });
        }
        Some(result.into_iter().collect())
    }

    /// Resolve the checked stable identity used by one editable dependency read.
    fn stable_dependency_identity(
        &self,
        dependency: &incan_semantics_core::CanonicalSymbolId,
    ) -> Option<StableDeclarationId> {
        self.stable_dependency_identity_with_context(dependency, None)
    }

    /// Resolve one dependency with the exact enclosing declaration retained at its checked reference site.
    fn stable_dependency_identity_with_context(
        &self,
        dependency: &incan_semantics_core::CanonicalSymbolId,
        context: Option<&incan_semantics_core::CanonicalStableDeclarationContext>,
    ) -> Option<StableDeclarationId> {
        let indexed = self.type_info().declarations.source_identities.get(dependency);
        let project_field =
            dependency.kind == SemanticSourceTargetKind::Field && matches!(dependency.origin, SymbolOrigin::Module(_));
        if let Some(identity) = indexed
            .filter(|identity| !project_field || matches!(identity.location, StableDeclarationLocation::Nested { .. }))
        {
            return Some(identity.clone());
        }
        if let Some(context) = context {
            return stable_member_identity(dependency, &context.owner, context.binding_ordinal);
        }
        if let Some(owner) = self
            .type_info()
            .calls
            .compiler_generated_member_identities
            .get(dependency)
        {
            return stable_member_identity(dependency, owner, 0);
        }
        if project_field && let Some(owner) = self.project_field_owner(dependency) {
            let mut identity = stable_member_identity(dependency, owner, 0)?;
            identity.signature = indexed.and_then(|previous| previous.signature.clone());
            return Some(identity);
        }
        if let Some(owner) = self.nominal_member_owner(dependency) {
            return stable_member_identity(dependency, owner, 0);
        }
        if let Some(identity) = indexed {
            return Some(identity.clone());
        }
        let signature = self.imported_function_source_signature(dependency).ok()?;
        StableDeclarationId::from_canonical(dependency, signature, None)
    }

    /// Find a project field's unique enclosing declaration in the checked source module, including when its nominal
    /// type has no lexical binding in the consumer.
    fn project_field_owner(
        &self,
        field: &incan_semantics_core::CanonicalSymbolId,
    ) -> Option<&incan_semantics_core::CanonicalSymbolId> {
        let SymbolOrigin::Module(module) = &field.origin else {
            return None;
        };
        let declarations = self.dependency_direct_member_identities.get(&module.join("_"))?;
        let mut owners = declarations.values().filter(|owner| {
            matches!(
                owner.kind,
                SemanticSourceTargetKind::Model | SemanticSourceTargetKind::Class
            ) && owner.origin == field.origin
                && owner.declaration_span.expansion == field.declaration_span.expansion
                && owner.declaration_span.start <= field.declaration_span.start
                && field.declaration_span.end <= owner.declaration_span.end
        });
        let owner = owners.next()?;
        owners.all(|candidate| candidate == owner).then_some(owner)
    }
}

/// Bind a checked member to the canonical declaration retained for its enclosing nominal.
fn stable_member_identity(
    member: &incan_semantics_core::CanonicalSymbolId,
    owner: &incan_semantics_core::CanonicalSymbolId,
    binding_ordinal: u32,
) -> Option<StableDeclarationId> {
    let owner = StableDeclarationId::from_canonical(owner, None, None)?;
    let context = StableDeclarationContext { owner, binding_ordinal };
    StableDeclarationId::from_canonical(member, None, Some(context))
}

/// Join each canonical reference target to its unique checked stable context; disagreement stays absent.
fn stable_dependency_contexts(
    facts: &incan_semantics_core::SemanticFactStore,
) -> BTreeMap<incan_semantics_core::CanonicalSymbolId, incan_semantics_core::CanonicalStableDeclarationContext> {
    let mut grouped = BTreeMap::<_, BTreeSet<_>>::new();
    for subject in facts.subjects() {
        let identities = facts.symbol_identities_for(subject).collect::<BTreeSet<_>>();
        if identities.len() != 1 {
            continue;
        }
        let Some(identity) = identities.into_iter().next() else {
            continue;
        };
        grouped
            .entry(identity.clone())
            .or_default()
            .extend(facts.stable_declaration_contexts_for(subject).cloned());
    }
    grouped
        .into_iter()
        .filter_map(|(identity, contexts)| {
            (contexts.len() == 1)
                .then(|| contexts.into_iter().next().map(|context| (identity, context)))
                .flatten()
        })
        .collect()
}

/// Name the first missing producer stage using its retained refusal when one was emitted.
fn missing_record_reason(checker: &crate::typechecker::TypeChecker, owner: crate::ast::Span) -> Option<String> {
    if checker.available_declaration_record(owner).is_none() {
        return Some(match checker.declaration_record_refusal(owner) {
            Some(error) => format!("declaration record output refused: {error:?}"),
            None => "declaration record output missing".into(),
        });
    }
    if checker.available_local_record(owner).is_none() {
        return Some(match checker.local_record_refusal(owner) {
            Some(error) => format!("local record output refused: {error:?}"),
            None => "local record output missing".into(),
        });
    }
    if checker.available_final_record(owner).is_none() {
        return Some(match checker.final_record_refusal(owner) {
            Some(error) => format!("final record output refused: {error:?}"),
            None => "final record output missing".into(),
        });
    }
    None
}

#[cfg(test)]
mod tests;
