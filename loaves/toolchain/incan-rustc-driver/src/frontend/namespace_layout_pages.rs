//! Consume and publish project layout companions from the selected compiler's checked modules.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use incan_frontend::body_ir::retained_dependency_call_targets;
use incan_frontend::checker_records::NamespacePlanningSource;
use incan_frontend::typechecker::executable_frames::nominal_planning::{decode_nominal_frames, encode_nominal_frames};
use incan_frontend::typechecker::executable_frames::restore_graph_namespace_declarations;
use incan_lowering::{PlanFrameSource, RecordedLayouts, namespace_nominal_frames, namespace_plan_frames};
use incan_semantics_core::body_ir::BodyIrModule;
use incan_semantics_core::semantic_digest::{DigestError, enum_layout_witness, model_layout_witness};
use incan_semantics_core::{CanonicalSymbolId, CompilerNodeId, encode_incan_symbol_identity};
use internal_models::NamespaceReference;
use internal_models_native::namespace_layout_output_directory;
use internal_models_native::namespace_layout_records::{
    LayoutWitness, NamespaceLayoutRecord, NamespacePreparationRecord, PlanFrameWitness, decode_namespace_layouts,
    encode_namespace_layouts,
};
use internal_models_native::namespace_nominal_records::NominalFrameFacts;
use sha2::{Digest, Sha256};

use super::graph_scope_access::GraphScopeAccess;
use super::namespace_admission::FrameAccess;
use super::namespace_pages::EXECUTABLE_NAMESPACE;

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
#[derive(Debug)]
pub(super) struct SelectedPlanning {
    reference: NamespaceReference,
    namespace: String,
    access: FrameAccess,
    scopes: Arc<GraphScopeAccess>,
    decoded: OnceLock<Result<NamespaceLayoutRecord, String>>,
}

impl SelectedPlanning {
    /// Authenticate and decode this selected planning value without opening the namespace's executable frame.
    pub(super) fn read(&self) -> Result<&NamespaceLayoutRecord, String> {
        self.decoded.get_or_init(|| self.open()).as_ref().map_err(Clone::clone)
    }

    /// Open the exact selected address and validate its binding to the same executable namespace.
    fn open(&self) -> Result<NamespaceLayoutRecord, String> {
        let _span = tracing::trace_span!(
            target: "incan::invocation", "incan_rustc_driver::open_namespace_planning",
            module = self.reference.key.identity.as_str(), bytes = self.reference.length,
        )
        .entered();
        let view = self
            .access
            .read(&self.reference)
            .map_err(|error| format!("{error:?}"))?;
        let layout = decode_namespace_layouts(view.0.as_bytes())?;
        if layout.namespace != self.namespace {
            return Err("namespace planning companion disagrees with the selected namespace".into());
        }
        Ok(layout)
    }
}

impl PlanFrameSource for SelectedPlanning {
    /// Share the same authenticated companion with a Plan key that needs checked meaning and positions.
    fn read_plan_frames(&self) -> Result<Arc<[PlanFrameWitness]>, String> {
        Ok(Arc::clone(&self.read()?.frames))
    }

    /// Restore the selected source's layout inputs without decoding a checked executable frame.
    fn read_nominal_frames(&self) -> Result<Arc<[NominalFrameFacts]>, String> {
        let payload = &self.read()?.nominal_frames;
        if payload.is_empty() {
            return Ok(Arc::default());
        }
        Ok(decode_nominal_frames(payload)?.into())
    }
}

impl NamespacePlanningSource for SelectedPlanning {
    /// Lend the positioned targets from the same authenticated companion the Plan can consume.
    fn read_targets(&self) -> Result<Arc<[CanonicalSymbolId]>, String> {
        Ok(Arc::clone(&self.read()?.call_targets))
    }

    /// Recover only preparation data and scope bindings, leaving executable statements unopened.
    fn read_declarations(&self) -> Result<BodyIrModule, String> {
        let _span = tracing::trace_span!(
            target: "incan::invocation", "incan_rustc_driver::decode_namespace_declarations",
            module = self.reference.key.identity.as_str(),
        )
        .entered();
        let source = &self.reference.key.identity;
        let preparation = self.read_preparation()?;
        let reader = EXECUTABLE_NAMESPACE.as_ref().map_err(Clone::clone)?;
        let value = internal_models_native::decode_prepared_checked_projection(reader, &preparation.declarations)?;
        restore_graph_namespace_declarations(value, source, |digest| self.scopes.resolve(source, digest))
    }

    /// Borrow the call and construction facts from the same verified companion.
    fn read_preparation(&self) -> Result<&NamespacePreparationRecord, String> {
        Ok(&self.read()?.preparation)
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
                Arc::new(SelectedPlanning {
                    reference: reference.clone(),
                    namespace: namespace.value_digest.clone(),
                    access: self.access.clone(),
                    scopes: Arc::clone(&self.scopes),
                    decoded: OnceLock::new(),
                })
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
        preparation: NamespacePreparationRecord,
        output: &Path,
        recorded: &mut RecordedLayouts,
    ) -> Result<(), String> {
        let candidate = if needs_layouts(ir) {
            reference_for(&self.previous, source).and_then(|reference| self.select(source, reference).ok().flatten())
        } else {
            None
        };
        let mut previous = candidate
            .as_deref()
            .and_then(|plan| plan.read().ok())
            .map(|record| {
                record
                    .layouts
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
        let nominal_frames = namespace_nominal_frames(ir);
        let nominal_payload = if nominal_frames.is_empty() {
            Vec::new()
        } else {
            encode_nominal_frames(&nominal_frames)?
        };
        let bytes = encode_namespace_layouts(digest, layouts, &frames, call_targets, nominal_payload, preparation)?;
        recorded.record_plan_frames(ir.module_id.path(), frames, nominal_frames)?;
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
        Ok(())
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
    let identity = encode_incan_symbol_identity(canonical);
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
pub(super) fn admit_layouts(ir: &BodyIrModule, record: &NamespaceLayoutRecord, recorded: &mut RecordedLayouts) {
    let mut witnesses: BTreeMap<_, _> = record
        .layouts
        .iter()
        .map(|row| (row.identity.as_str(), &row.witness))
        .collect();
    for model in &ir.nominal_declarations {
        if model.native_type_arguments.is_empty()
            && let Some(witness) = witnesses.remove(encode_incan_symbol_identity(&model.canonical).as_str())
        {
            recorded.record_model(model.canonical.clone(), witness.clone());
        }
    }
    for enumeration in &ir.enum_declarations {
        if enumeration.native_type_arguments.is_empty()
            && let Some(witness) = witnesses.remove(encode_incan_symbol_identity(&enumeration.canonical).as_str())
        {
            recorded.record_enum(enumeration.canonical.clone(), witness.clone());
        }
    }
}
