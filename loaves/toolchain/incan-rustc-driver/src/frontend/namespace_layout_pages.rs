//! Consume and publish project layout companions from the selected compiler's checked modules.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use incan_frontend::body_ir::retained_dependency_call_targets;
use incan_frontend::checker_records::{
    NamespaceDeclarationUse, NamespacePlanningError, NamespacePlanningSource, NamespaceReceiverDemand,
    NamespaceReceiverRow,
};
use incan_frontend::typechecker::executable_frames::nominal_planning::{decode_nominal_frames, encode_nominal_frames};
use incan_frontend::typechecker::executable_frames::{
    NamespaceDefaultRows, NamespacePlanRoster, PositionedDeclarations,
};
use incan_lowering::{PlanFrameSource, RecordedLayouts, namespace_plan_frames};
use incan_semantics_core::body_ir::{Body, BodyIrModule, DefaultComputation};
use incan_semantics_core::semantic_digest::{DigestError, enum_layout_witness, model_layout_witness};
use incan_semantics_core::{CanonicalSymbolId, CompilerNodeId, encode_checked_declaration_identity};
use internal_models::NamespaceReference;
use internal_models_native::namespace_layout_output_directory;
use internal_models_native::namespace_layout_records::{
    LayoutWitness, NamespaceLayoutRecord, NamespacePlanningProjection, NamespacePreparationRecord, PlanFrameWitness,
    encode_namespace_layouts,
};
use internal_models_native::namespace_nominal_records::NominalFrameFacts;
use sha2::{Digest, Sha256};

use super::graph_scope_access::GraphScopeAccess;
use super::namespace_admission::FrameAccess;
use super::namespace_lease::AuthoredNamespaceCompanion;

#[derive(Debug)]
pub(super) struct LayoutPages {
    pub(super) layouts: Vec<NamespaceReference>,
    pub(super) previous: Vec<NamespaceReference>,
    pub(super) access: FrameAccess,
    pub(super) scopes: Arc<GraphScopeAccess>,
    /// One authoritative decoded planning value per source and selected namespace revision.
    pub(super) selections: Mutex<HashMap<(String, String), Arc<SelectedPlanning>>>,
}

/// One selected planning companion bound to the exact namespace value in the leased graph.
pub(super) struct SelectedPlanning {
    reference: NamespaceReference,
    namespace: String,
    access: FrameAccess,
    scopes: Arc<GraphScopeAccess>,
    opened: OnceLock<Result<NamespaceLayoutRecord, NamespacePlanningError>>,
    layouts: OnceLock<Result<Vec<LayoutWitness>, String>>,
    preparation: OnceLock<Result<NamespacePreparationRecord, NamespacePlanningError>>,
    roster: OnceLock<Result<NamespacePlanRoster, NamespacePlanningError>>,
    defaults: OnceLock<Result<NamespaceDefaultRows, String>>,
    receiver_rows: Mutex<Option<ReceiverRows>>,
}

/// Declaration rows decoded by this request, or its single admitted projection from a legacy companion.
enum ReceiverRows {
    Positioned(Box<PositionedDeclarations>),
    Legacy(Arc<NamespaceReceiverRow>),
}

impl std::fmt::Debug for SelectedPlanning {
    /// Identify the selected companion without traversing its mapped bytes or decoded tables.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SelectedPlanning")
            .field("source", &self.reference.key.identity)
            .field("namespace", &self.namespace)
            .finish_non_exhaustive()
    }
}

impl SelectedPlanning {
    /// Bind one companion to its exact executable namespace without opening either record.
    pub(super) fn select(
        reference: NamespaceReference,
        namespace: &NamespaceReference,
        access: FrameAccess,
        scopes: Arc<GraphScopeAccess>,
    ) -> Self {
        Self {
            reference,
            namespace: namespace.value_digest.clone(),
            access,
            scopes,
            opened: OnceLock::new(),
            layouts: OnceLock::new(),
            preparation: OnceLock::new(),
            roster: OnceLock::new(),
            defaults: OnceLock::new(),
            receiver_rows: Mutex::new(None),
        }
    }

    /// Lend the pinned address for another compiler process that will own the request's native reads.
    pub(super) fn address(&self) -> &NamespaceReference {
        &self.reference
    }

    /// Select only the scope ranges used by the already admitted companion.
    pub(super) fn scope_extents(&self) -> Result<Vec<NamespaceReference>, String> {
        let source = &self.reference.key.identity;
        self.roster()?
            .scope_digests()?
            .map(|digest| self.scopes.locate(source, digest).map_err(String::from))
            .collect()
    }

    /// Share the admitted roster extent between the declaration, scope and default consumers.
    fn roster(&self) -> Result<&NamespacePlanRoster, NamespacePlanningError> {
        self.roster
            .get_or_init(|| {
                NamespacePlanRoster::open(
                    self.read()?
                        .declarations()
                        .map_err(NamespacePlanningError::Projection)?,
                    &self.reference.key.identity,
                )
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    /// Decode the compact roster, with graph binding reads attributed to each exact consumer.
    fn plan_roster(
        &self,
        demand: NamespaceDeclarationUse<'_>,
        retained: Option<ReceiverRows>,
    ) -> Result<BodyIrModule, NamespacePlanningError> {
        let roster = self.roster()?;
        let source = &self.reference.key.identity;
        let reason = match demand {
            NamespaceDeclarationUse::ReceiverInheritance => "receiver inheritance",
            NamespaceDeclarationUse::NativePreparation(_) => "native Plan roster",
        };
        let _span = tracing::trace_span!(
            target: "incan::invocation", "incan_rustc_driver::decode_namespace_plan_roster",
            module = source.as_str(), revision = self.reference.value_digest.as_str(), reason, bytes = roster.bytes().len(),
        )
        .entered();
        let resolve = |digest: &str, reason: &str, owner: &str| {
            tracing::trace_span!(
                target: "incan::invocation", "incan_rustc_driver::demand_declaration_bindings",
                module = source.as_str(), reason, owner,
            )
            .in_scope(|| self.scopes.resolve(source, digest, reason))
        };
        match retained {
            Some(ReceiverRows::Positioned(rows)) => roster.finish_positioned(*rows, demand, resolve),
            Some(ReceiverRows::Legacy(row)) => {
                match Arc::try_unwrap(row)
                    .map_err(|_| NamespacePlanningError::Projection("receiver roster is still borrowed".into()))?
                {
                    NamespaceReceiverRow::Legacy(module) => Ok(module),
                    _ => Err(NamespacePlanningError::Projection(
                        "expected the legacy receiver roster".into(),
                    )),
                }
            }
            None => roster.declarations(demand, resolve),
        }
    }

    /// Borrow the companion's admitted backing for a consumer that needs one of its fields.
    fn read(&self) -> Result<&NamespaceLayoutRecord, NamespacePlanningError> {
        self.opened.get_or_init(|| self.open()).as_ref().map_err(Clone::clone)
    }

    /// Borrow layout witnesses after the first model or enum consumer has decoded the field.
    fn read_layouts(&self) -> Result<&[LayoutWitness], String> {
        self.layouts
            .get_or_init(|| self.read()?.layouts())
            .as_ref()
            .map(Vec::as_slice)
            .map_err(Clone::clone)
    }

    /// Read the indexed default from the same authorized companion as the frame roster.
    pub(super) fn read_default(
        &self,
        frame: &Body,
        slot: usize,
        rebindings: &incan_frontend::body_ir::CallRebindings,
    ) -> Result<&DefaultComputation, String> {
        let roster = self.roster()?;
        let rows = self
            .defaults
            .get_or_init(|| roster.defaults().map_err(String::from))
            .as_ref()
            .map_err(Clone::clone)?;
        rows.read(roster.bytes(), frame, slot, &self.reference.key.identity, rebindings)
    }

    /// Open the exact selected address and validate its binding to the same executable namespace.
    fn open(&self) -> Result<NamespaceLayoutRecord, NamespacePlanningError> {
        let _span = tracing::trace_span!(
            target: "incan::invocation", "incan_rustc_driver::open_namespace_planning",
            module = self.reference.key.identity.as_str(), bytes = self.reference.length,
        )
        .entered();
        let view = self
            .access
            .read_planning(&self.reference)
            .map_err(NamespacePlanningError::Admission)?;
        tracing::trace!(
            target: "incan::invocation", module = self.reference.key.identity.as_str(),
            value_bytes = view.0.len(), "namespace planning value",
        );
        NamespaceLayoutRecord::open(&view, &self.namespace).map_err(NamespacePlanningError::from)
    }
}

impl PlanFrameSource for SelectedPlanning {
    /// The graph lease selects the entire positioned companion by its exact value digest.
    fn positioned_revision(&self) -> Option<&str> {
        Some(&self.reference.value_digest)
    }

    /// Share the same authenticated companion with a Plan key that needs checked meaning and positions.
    fn read_plan_frames(&self) -> Result<Arc<[PlanFrameWitness]>, String> {
        let _span = tracing::trace_span!(
            target: "incan::invocation", "incan_rustc_driver::decode_namespace_plan_positions",
            module = self.reference.key.identity.as_str(),
        )
        .entered();
        self.read()?.frames()
    }

    /// Restore the selected source's layout inputs without decoding a checked executable frame.
    fn read_nominal_frames(&self) -> Result<Arc<[NominalFrameFacts]>, String> {
        let _span = tracing::trace_span!(
            target: "incan::invocation", "incan_rustc_driver::decode_namespace_nominal_facts",
            module = self.reference.key.identity.as_str(),
        )
        .entered();
        let payload = self.read()?.nominal_frames()?;
        if payload.0.as_bytes().is_empty() {
            return Ok(Arc::default());
        }
        Ok(decode_nominal_frames(payload.0.as_bytes())?.into())
    }
}

impl NamespacePlanningSource for SelectedPlanning {
    /// Lend the positioned targets from the same authenticated companion the Plan can consume.
    fn read_targets(&self) -> Result<Arc<[CanonicalSymbolId]>, NamespacePlanningError> {
        let _span = tracing::trace_span!(
            target: "incan::invocation", "incan_rustc_driver::decode_namespace_call_targets",
            module = self.reference.key.identity.as_str(),
        )
        .entered();
        self.read()?.call_targets().map_err(NamespacePlanningError::Projection)
    }

    /// Inventory positioned native frames and join the full scopes selected by the checked consumer.
    fn read_declarations(&self, demand: NamespaceDeclarationUse<'_>) -> Result<BodyIrModule, NamespacePlanningError> {
        let retained = self
            .receiver_rows
            .lock()
            .map_err(|_| NamespacePlanningError::Admission("receiver declaration selection lock is poisoned".into()))?
            .take();
        self.plan_roster(demand, retained)
    }

    /// Resolve receiver demands against the request's one admitted declaration selection.
    fn read_receiver_declaration(
        &self,
        demand: NamespaceReceiverDemand<'_>,
    ) -> Result<Option<Arc<NamespaceReceiverRow>>, NamespacePlanningError> {
        let mut rows = self
            .receiver_rows
            .lock()
            .map_err(|_| NamespacePlanningError::Admission("receiver declaration selection lock is poisoned".into()))?;
        if rows.is_none() {
            *rows = Some(
                match self
                    .read()?
                    .declaration_index()
                    .map_err(NamespacePlanningError::Projection)?
                {
                    Some(index) => ReceiverRows::Positioned(Box::new(self.roster()?.positioned(index)?)),
                    None => ReceiverRows::Legacy(Arc::new(NamespaceReceiverRow::Legacy(
                        self.plan_roster(NamespaceDeclarationUse::ReceiverInheritance, None)?,
                    ))),
                },
            );
        }
        match rows
            .as_mut()
            .ok_or_else(|| NamespacePlanningError::Admission("receiver declaration selection is absent".into()))?
        {
            ReceiverRows::Positioned(rows) => rows.read(demand).map_err(NamespacePlanningError::Projection),
            ReceiverRows::Legacy(module) => Ok(Some(Arc::clone(module))),
        }
    }

    /// Borrow the call and construction facts from the same verified companion.
    fn read_preparation(&self) -> Result<&NamespacePreparationRecord, NamespacePlanningError> {
        self.preparation
            .get_or_init(|| {
                let _span = tracing::trace_span!(
                    target: "incan::invocation", "incan_rustc_driver::decode_namespace_preparation",
                    module = self.reference.key.identity.as_str(),
                )
                .entered();
                self.read()?.preparation().map_err(NamespacePlanningError::Projection)
            })
            .as_ref()
            .map_err(Clone::clone)
    }
}

impl LayoutPages {
    /// Select a companion's address without reading the layout or Plan frame witnesses from it yet.
    pub(super) fn select(
        &self,
        source: &str,
        namespace: &NamespaceReference,
    ) -> Result<Option<Arc<SelectedPlanning>>, String> {
        let Some(reference) = reference_for(&self.layouts, source) else {
            return Ok(None);
        };
        if reference.key.origin != namespace.key.origin {
            return Err("namespace planning companion belongs to another project".into());
        }
        let mut selections = self
            .selections
            .lock()
            .map_err(|_| "namespace planning selection lock is poisoned")?;
        let selected = selections
            .entry((source.to_owned(), namespace.value_digest.clone()))
            .or_insert_with(|| {
                Arc::new(SelectedPlanning::select(
                    reference.clone(),
                    namespace,
                    self.access.clone(),
                    Arc::clone(&self.scopes),
                ))
            });
        Ok(Some(Arc::clone(selected)))
    }

    /// Build a rechecked module's companion. Previous inputs are candidates until the complete declaration encoding
    /// agrees. A moved declaration or differently bound nominal therefore takes the ordinary producer path.
    pub(super) fn publish(
        &self,
        source: &str,
        (ir, text): (&mut BodyIrModule, &str),
        admitted: &BTreeSet<&CompilerNodeId>,
        digest: String,
        mut preparation: NamespacePlanningProjection,
        output: &Path,
        recorded: &mut RecordedLayouts,
    ) -> Result<AuthoredNamespaceCompanion, String> {
        let candidate = if needs_layouts(ir) {
            reference_for(&self.previous, source).and_then(|reference| self.select(source, reference).ok().flatten())
        } else {
            None
        };
        let mut previous = candidate
            .as_deref()
            .and_then(|plan| plan.read_layouts().ok())
            .map(|layouts| {
                layouts
                    .iter()
                    .map(|layout| (layout.identity.as_str(), layout))
                    .collect()
            })
            .unwrap_or_default();
        let mut layouts = Vec::new();
        for declaration in &ir.nominal_declarations {
            if !declaration.type_parameters.is_empty() || !declaration.native_type_arguments.is_empty() {
                continue;
            }
            if let Some(layout) = checked_layout(source, &declaration.canonical, declaration, &mut previous, || {
                model_layout_witness(declaration)
            }) {
                recorded.record_model(declaration.canonical.clone(), layout.witness.clone());
                layouts.push(layout);
            }
        }
        for declaration in &ir.enum_declarations {
            if !declaration.type_parameters.is_empty() || !declaration.native_type_arguments.is_empty() {
                continue;
            }
            if let Some(layout) = checked_layout(source, &declaration.canonical, declaration, &mut previous, || {
                enum_layout_witness(declaration)
            }) {
                recorded.record_enum(declaration.canonical.clone(), layout.witness.clone());
                layouts.push(layout);
            }
        }
        let frames = namespace_plan_frames(ir, text, admitted);
        layouts.sort_unstable_by(|left, right| left.identity.cmp(&right.identity));
        let call_targets = retained_dependency_call_targets(ir);
        let nominal_frames = std::mem::take(&mut preparation.nominal_frames);
        let nominal_payload = if nominal_frames.is_empty() {
            Vec::new()
        } else {
            encode_nominal_frames(&nominal_frames)
                .map_err(|why| format!("publish nominal frames for {}: {why}", ir.module_id.path()))?
        };
        let bytes = encode_namespace_layouts(
            digest.clone(),
            layouts,
            &frames,
            call_targets,
            nominal_payload,
            preparation,
        )
        .map_err(|why| format!("publish namespace layouts for {}: {why}", ir.module_id.path()))?;
        let revision = hex::encode(Sha256::digest(&bytes));
        recorded.record_plan_frames(ir.module_id.path(), frames, nominal_frames, revision.clone())?;
        let directory = output.join(namespace_layout_output_directory());
        std::fs::create_dir_all(&directory).map_err(|error| {
            format!(
                "cannot create namespace layout directory {}: {error}",
                directory.display()
            )
        })?;
        let key = hex::encode(Sha256::digest(source.as_bytes()));
        let page = directory.join(key);
        std::fs::write(&page, bytes)
            .map_err(|error| format!("cannot write namespace layout page {}: {error}", page.display()))?;
        Ok(AuthoredNamespaceCompanion::new(
            ir.module_id.clone(),
            page,
            digest,
            revision,
        ))
    }
}

/// Whether planning can consume any recorded native layout from this namespace.
pub(super) fn needs_layouts(ir: &BodyIrModule) -> bool {
    ir.nominal_declarations
        .iter()
        .any(|decl| decl.type_parameters.is_empty() && decl.native_type_arguments.is_empty())
        || ir
            .enum_declarations
            .iter()
            .any(|decl| decl.type_parameters.is_empty() && decl.native_type_arguments.is_empty())
}

/// Resolve an exact, uniquely sorted namespace transport address.
pub(super) fn reference_for<'a>(references: &'a [NamespaceReference], source: &str) -> Option<&'a NamespaceReference> {
    references
        .binary_search_by(|entry| entry.key.identity.as_str().cmp(source))
        .ok()
        .map(|index| &references[index])
}

/// Author or restore a source layout. The compact declaration encoding keeps all checked inputs, including default
/// frames and their type bindings. Plain value equality would equate positive and negative floating-point zero.
fn checked_layout(
    source: &str,
    canonical: &CanonicalSymbolId,
    declaration: &impl serde::Serialize,
    previous: &mut BTreeMap<&str, &LayoutWitness>,
    compute: impl FnOnce() -> Result<(String, String), DigestError>,
) -> Option<LayoutWitness> {
    let identity = encode_checked_declaration_identity(canonical);
    let input_bytes = postcard::to_allocvec(declaration).ok()?;
    let input = format!("sha256:{}", hex::encode(Sha256::digest(input_bytes)));
    if let Some(old) = previous.remove(identity.as_str())
        && old.input == input
    {
        return Some(LayoutWitness {
            identity,
            input,
            witness: old.witness.clone(),
        });
    }
    incan_lowering::emit_engine_trace("namespace_layout_witness", "", source);
    let witness = compute().ok()?;
    Some(LayoutWitness {
        identity,
        input,
        witness,
    })
}

/// Admit a record for the exact selected namespace and attach witnesses only to the project's checked declarations.
pub(super) fn admit_layouts(
    ir: &BodyIrModule,
    record: &SelectedPlanning,
    recorded: &mut RecordedLayouts,
) -> Result<(), String> {
    let _span = tracing::trace_span!(
        target: "incan::invocation", "incan_rustc_driver::admit_namespace_layout_witnesses",
        module = record.reference.key.identity.as_str(),
    )
    .entered();
    admit_layout_witnesses(ir, record.read_layouts()?, recorded);
    Ok(())
}

/// Bind trusted layout witnesses only to the same module's checked native declarations.
pub(super) fn admit_layout_witnesses(ir: &BodyIrModule, layouts: &[LayoutWitness], recorded: &mut RecordedLayouts) {
    let mut witnesses: BTreeMap<_, _> = layouts
        .iter()
        .map(|row| (row.identity.as_str(), &row.witness))
        .collect();
    for model in &ir.nominal_declarations {
        if model.native_type_arguments.is_empty()
            && let Some(witness) = witnesses.remove(encode_checked_declaration_identity(&model.canonical).as_str())
        {
            recorded.record_model(model.canonical.clone(), witness.clone());
        }
    }
    for enumeration in &ir.enum_declarations {
        if enumeration.native_type_arguments.is_empty()
            && let Some(witness) =
                witnesses.remove(encode_checked_declaration_identity(&enumeration.canonical).as_str())
        {
            recorded.record_enum(enumeration.canonical.clone(), witness.clone());
        }
    }
}
