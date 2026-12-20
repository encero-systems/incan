//! Bind keyed native products to source declarations and closed specializations through their checked versions.

use incan_mir_plan_native::record_types::CheckedType;
use incan_mir_plan_native::{
    EnumDeclaration, ExternalFunction, Function, NominalKind, NominalReference, ProductNominal, UnitNominals,
    describe_nominals, encode_checked_layout, product_nominals, unit_nominals,
};
use incan_semantics_core::body_ir::{
    BodyIrModule, EnumDeclaration as SourceEnum, LinkedLayoutWitness, LoafCallable, NominalDeclaration,
    StaticDeclaration, StaticInitializer,
};
use incan_semantics_core::executable_representation::CheckedBodyRole;
use incan_semantics_core::semantic_digest::{enum_layout_witness, model_layout_witness, semantic_digest};
use incan_semantics_core::stable_identity::StableDeclarationId;
use incan_semantics_core::{CanonicalSymbolId, CompilerNodeId, SymbolOrigin};
use internal_models_native::library_declaration_rows::LibraryDeclarationKey;
use internal_models_native::namespace_layout_records::PlanFrameWitness;
use internal_models_native::namespace_nominal_records::NominalFrameFacts;
use std::collections::{BTreeMap, HashMap, hash_map::Entry};
use std::sync::{Arc, OnceLock};

use sha2::{Digest, Sha256};

use crate::classes::body_module_identity;
use crate::program_context::ProgramContext;
use crate::symbols::model_symbol;

/// The described rows of a program's model, enum, static and carrier tables, each at its declaration's position.
///
/// Source tables grow within one planning. Intrinsic carriers also grow, but a suspended attempt can withdraw its
/// speculative suffix. Reusing those rows checks the current carrier meaning before keeping a description.
#[derive(Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DescribedNominals {
    models: Vec<(ProductNominal, String)>,
    enums: Vec<(ProductNominal, String)>,
    statics: Vec<ProductNominal>,
    #[serde(with = "crate::receipt_fields")]
    carriers: Arc<Vec<DescribedCarrier>>,
}

/// The exact checked inputs to one carrier description. Its current native name belongs to the unit's slot.
#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct DescribedCarrier {
    key: Option<CheckedType>,
    variants: Vec<(String, usize)>,
    derives: Vec<String>,
    nominal: ProductNominal,
}

impl DescribedCarrier {
    /// Describe a newly admitted carrier and keep the checked facts its description consumed.
    fn new(declaration: &EnumDeclaration) -> Self {
        Self {
            key: declaration.semantic_key.clone(),
            variants: carrier_variant_shapes(declaration)
                .map(|(name, fields)| (name.to_owned(), fields))
                .collect(),
            derives: declaration.derives.clone(),
            nominal: carrier_nominal(declaration),
        }
    }

    /// Recognize the exact checked meaning, independent of native name or source position.
    fn matches(&self, declaration: &EnumDeclaration) -> bool {
        self.key == declaration.semantic_key
            && self.derives == declaration.derives
            && self
                .variants
                .iter()
                .map(|(name, fields)| (name.as_str(), *fields))
                .eq(carrier_variant_shapes(declaration))
    }
}

/// Checked planning facts admitted from a program's exact namespace revisions, by declaration or frame identity.
/// A source frame or declaration can use the producer's recorded facts. A specialization lowering closes supplies
/// the checked meaning and positions of its own frame.
#[derive(Clone, Debug, Default)]
pub struct RecordedLayouts {
    models: HashMap<CanonicalSymbolId, (String, String)>,
    enums: HashMap<CanonicalSymbolId, (String, String)>,
    frames: HashMap<String, Arc<RecordedPlanFrames>>,
    authored_products: Arc<AuthoredProductInputs>,
    dependency_frames: HashMap<String, Arc<RecordedPlanFrames>>,
    pub(crate) executables: HashMap<String, crate::namespace_executable::NamespaceExecutableSources>,
    pub(crate) spool_installed: bool,
    dependencies: Option<Arc<dyn PlanDependencySource>>,
}

/// Product key inputs captured while the native unit still owns its authored checked executable fields.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct AuthoredProductInputs {
    positions: BTreeMap<String, Vec<PlanFrameWitness>>,
    scalars: BTreeMap<CompilerNodeId, crate::plan_product_inputs::AuthoredScalarInput>,
}

/// Authenticated provider generations selected by the current compilation's dependency bindings.
pub trait PlanDependencySource: std::fmt::Debug + Send + Sync {
    /// Resolve a checked lookup spelling to the defining library and declaration key. A re-export selects its target.
    fn definition(&self, path: &str) -> Option<(String, LibraryDeclarationKey)>;

    /// Resolve a checked package owner to its exact admitted manifest generation.
    fn package_generation(&self, library: &str) -> Option<Arc<str>>;
}

/// Read the positioned Plan inputs from one independently authenticated namespace companion.
pub trait PlanFrameSource: std::fmt::Debug + Send + Sync {
    /// Identify the positioned companion selected by the request's graph lease, when available.
    fn positioned_revision(&self) -> Option<&str> {
        None
    }

    /// Decode the companion after its exact selected namespace address and value digest agree.
    fn read_plan_frames(&self) -> Result<Arc<[PlanFrameWitness]>, String>;

    /// Decode checked storage and member selections independently of executable statements.
    fn read_nominal_frames(&self) -> Result<Arc<[NominalFrameFacts]>, String>;
}

/// One namespace's exact frame input roster, read at most once in the request that consumes it.
#[derive(Debug)]
enum RecordedPlanFrames {
    Produced {
        frames: Vec<PlanFrameWitness>,
        nominals: Vec<NominalFrameFacts>,
        revision: Option<String>,
    },
    Selected {
        source: Arc<dyn PlanFrameSource>,
        opened: OnceLock<Result<Arc<[PlanFrameWitness]>, String>>,
        nominals: OnceLock<Result<Arc<[NominalFrameFacts]>, String>>,
        rebound_calls: Arc<BTreeMap<CanonicalSymbolId, CanonicalSymbolId>>,
    },
}

/// One selected nominal frame and the invocation's exact locator updates for its namespace.
pub(crate) struct RecordedNominalFrame<'a> {
    /// Checked storage, selections and generic demands from the original namespace producer.
    pub(crate) facts: &'a NominalFrameFacts,
    /// Current locators chosen in the same dependency context that would rebind the executable body.
    pub(crate) rebound_calls: Option<&'a BTreeMap<CanonicalSymbolId, CanonicalSymbolId>>,
}

impl RecordedPlanFrames {
    /// Borrow the complete positioned roster, opening a selected record only on demand.
    fn frames(&self) -> Result<&[PlanFrameWitness], String> {
        Ok(match self {
            Self::Produced { frames, .. } => frames,
            Self::Selected { source, opened, .. } => opened
                .get_or_init(|| source.read_plan_frames())
                .as_ref()
                .map_err(Clone::clone)?,
        })
    }

    /// Locate an exact authored frame's layout and member facts without loading its checked statements.
    fn nominal(
        &self,
        body: &incan_semantics_core::body_ir::Body,
        owner: &str,
    ) -> Result<Option<RecordedNominalFrame<'_>>, String> {
        let (rows, rebound_calls): (&[NominalFrameFacts], _) = match self {
            Self::Produced { nominals, .. } => (nominals, None),
            Self::Selected {
                source,
                nominals,
                rebound_calls,
                ..
            } => (
                nominals
                    .get_or_init(|| source.read_nominal_frames())
                    .as_ref()
                    .map_err(Clone::clone)?,
                (!rebound_calls.is_empty()).then_some(rebound_calls.as_ref()),
            ),
        };
        let index = rows.binary_search_by(|row| row.owner.as_str().cmp(owner));
        let available = index
            .ok()
            .map(|position| &rows[position])
            .filter(|row| body.canonical.as_ref() == Some(&row.canonical));
        if available.is_some_and(|row| row.local_count != body.locals.len()) {
            return Err(format!("namespace frame storage differs for {}", body.direct_call_id));
        }
        Ok(available.map(|facts| RecordedNominalFrame { facts, rebound_calls }))
    }
}

impl RecordedLayouts {
    /// Encode already admitted layout witnesses and authored product inputs for a deferred native session.
    pub fn native_layout_witnesses(&self) -> Result<Vec<u8>, String> {
        postcard::to_allocvec(&(&self.models, &self.enums, self.authored_products.as_ref()))
            .map_err(|why| why.to_string())
    }

    /// Restore the admitted layout facts without repeating layout validation against source declarations.
    pub fn from_native_layout_witnesses(bytes: &[u8]) -> Result<Self, String> {
        let (models, enums, inputs) = postcard::from_bytes(bytes).map_err(|why| why.to_string())?;
        Ok(Self {
            models,
            enums,
            authored_products: Arc::new(inputs),
            ..Self::default()
        })
    }

    /// Lend the local nominal tapes that have no independently selected graph companion.
    pub fn native_authored_nominals(&self) -> impl Iterator<Item = (&str, &[NominalFrameFacts])> {
        self.frames.iter().filter_map(|(owner, frame)| match frame.as_ref() {
            RecordedPlanFrames::Produced {
                nominals,
                revision: None,
                ..
            } => Some((owner.as_str(), nominals.as_slice())),
            _ => None,
        })
    }

    /// Lend the positioned rosters this process already read from selected companions, by module, so a native worker
    /// can adopt them in place of opening the same companions again.
    pub fn opened_plan_frames(&self) -> impl Iterator<Item = (&str, &[PlanFrameWitness])> {
        self.frames.iter().filter_map(|(module, frames)| match frames.as_ref() {
            RecordedPlanFrames::Selected { opened, .. } => match opened.get() {
                Some(Ok(frames)) => Some((module.as_str(), frames.as_ref())),
                _ => None,
            },
            RecordedPlanFrames::Produced { .. } => None,
        })
    }

    /// Adopt the roster the preparing process already read from this module's selected companion. The companion
    /// stays selected for the facts a later consumer may still request.
    pub fn adopt_opened_plan_frames(&self, module: &str, frames: Vec<PlanFrameWitness>) -> Result<(), String> {
        let Some(RecordedPlanFrames::Selected { opened, .. }) = self.frames.get(module).map(AsRef::as_ref) else {
            return Err(format!("adopted Plan frames of {module} have no selected companion"));
        };
        opened
            .set(Ok(frames.into()))
            .map_err(|_| format!("Plan frames of {module} were read before adoption"))
    }

    /// Lend the already admitted nominal tape for a dependency executable.
    pub fn native_dependency_nominals(&self, owner: &str) -> Option<&[NominalFrameFacts]> {
        match self.dependency_frames.get(owner)?.as_ref() {
            RecordedPlanFrames::Produced { nominals, .. } => Some(nominals),
            RecordedPlanFrames::Selected { .. } => None,
        }
    }

    /// Bind Plan products to the same admitted declarations and provider generations the checker used.
    pub fn select_dependencies(&mut self, source: Arc<dyn PlanDependencySource>) {
        self.dependencies = Some(source);
    }

    /// Identify the selected provider generation for a governed body that has no authored namespace roster.
    pub(crate) fn dependency_generation(&self, library: &str) -> Option<Arc<str>> {
        self.dependencies.as_ref()?.package_generation(library)
    }

    /// Identify editable source namespaces that have an exact produced or selected placement roster.
    pub(crate) fn has_source_roster(&self, module: &str) -> bool {
        self.frames.contains_key(module)
    }

    /// Admit the declaration facts for a fresh authored module that has no graph companion.
    /// When a graph reader already admitted the module, its declaration authority stays selected. `callables` is the
    /// checked callable inventory that declares the module's Rust callees.
    pub fn admit_authored_frames(&mut self, module: &BodyIrModule, callables: &[LoafCallable]) {
        let owner = module.module_id.path();
        if !self.has_source_roster(owner) {
            self.frames.insert(
                owner.to_owned(),
                Arc::new(RecordedPlanFrames::Produced {
                    frames: Vec::new(),
                    nominals: crate::namespace_nominal_frames(module, callables),
                    revision: None,
                }),
            );
        }
    }

    /// Keep a spooled body's existing product lookup inputs while its authored statements are still present.
    /// Graph witnesses keep precedence. Only bodies with a checked lowering witness need an independent input.
    pub fn admit_authored_products(
        &mut self,
        module: &BodyIrModule,
        source: &str,
        admitted: &std::collections::BTreeSet<&CompilerNodeId>,
        positioned: bool,
    ) -> Result<(), String> {
        if positioned {
            let owner = module.module_id.path();
            let graph_frames = self.selected_plan_frames(owner)?;
            let needed = module
                .bodies
                .iter()
                .map(|body| &body.direct_call_id)
                .filter(|id| admitted.contains(id) && plan_frame_witness(graph_frames, id).is_none())
                .collect();
            let frames = crate::namespace_plan_frames(module, source, &needed);
            if !frames.is_empty() {
                Arc::make_mut(&mut self.authored_products)
                    .positions
                    .insert(owner.to_owned(), frames);
            }
        } else {
            let mut lines = None;
            for body in &module.bodies {
                if admitted.contains(&body.direct_call_id) {
                    let starts = lines.get_or_insert_with(|| crate::checked_values::line_starts(source));
                    if let Some(input) = crate::plan_product_inputs::AuthoredScalarInput::capture(body, starts) {
                        Arc::make_mut(&mut self.authored_products)
                            .scalars
                            .insert(body.direct_call_id.clone(), input);
                    }
                }
            }
        }
        Ok(())
    }

    /// Lend the original scalar digest's preimage coordinates and exact checked-body hash.
    pub(crate) fn authored_scalar(
        &self,
        id: &CompilerNodeId,
    ) -> Option<&crate::plan_product_inputs::AuthoredScalarInput> {
        self.authored_products.scalars.get(id)
    }

    /// Move the invocation's captured product inputs into the checked handoff before the compiler worker retires.
    pub fn take_authored_products(&mut self) -> Result<AuthoredProductInputs, String> {
        Arc::try_unwrap(std::mem::take(&mut self.authored_products))
            .map_err(|_| "checked handoff product inputs still have another reader".into())
    }

    /// Attach the same product inputs in the rustc process without reopening the checked executable.
    pub fn install_authored_products(&mut self, inputs: AuthoredProductInputs) {
        self.authored_products = Arc::new(inputs);
    }

    /// Lend the exact declaration facts already produced for a module that has no selected graph companion.
    pub fn authored_nominals(&self, module: &str) -> Option<&[NominalFrameFacts]> {
        match self.frames.get(module)?.as_ref() {
            RecordedPlanFrames::Produced {
                nominals,
                revision: None,
                ..
            } => Some(nominals),
            _ => None,
        }
    }

    /// Restore a source declaration's nominal facts after its executable moved to an independent archive.
    pub fn install_authored_nominals(&mut self, module: &str, nominals: Vec<NominalFrameFacts>) -> Result<(), String> {
        self.add_plan_frames(
            module,
            RecordedPlanFrames::Produced {
                frames: Vec::new(),
                nominals,
                revision: None,
            },
        )
    }

    /// Install transferred Loaf declaration facts without assigning authored graph or instance-product identity.
    pub fn install_dependency_frames(
        &mut self,
        module: &str,
        nominals: Vec<NominalFrameFacts>,
        executable: Arc<dyn crate::namespace_executable::NamespaceExecutableSource>,
    ) -> Result<(), String> {
        if self.frames.contains_key(module)
            || self.dependency_frames.contains_key(module)
            || self.executables.contains_key(module)
        {
            return Err("multiple executable authorities for one selected Loaf module".into());
        }
        self.dependency_frames.insert(
            module.to_owned(),
            Arc::new(RecordedPlanFrames::Produced {
                frames: Vec::new(),
                nominals,
                revision: None,
            }),
        );
        self.executables.entry(module.to_owned()).or_default().published = Some(executable);
        Ok(())
    }

    /// Record the layout witness, its specialization and version digests, of the model declared at `canonical`.
    pub fn record_model(&mut self, canonical: CanonicalSymbolId, witness: (String, String)) {
        self.models.insert(canonical, witness);
    }

    /// Record the layout witness, its specialization and version digests, of the enum declared at `canonical`.
    pub fn record_enum(&mut self, canonical: CanonicalSymbolId, witness: (String, String)) {
        self.enums.insert(canonical, witness);
    }

    /// Keep a position-bearing key witness for one exact source frame in the selected namespace.
    pub fn record_plan_frames(
        &mut self,
        module: &str,
        frames: Vec<PlanFrameWitness>,
        nominals: Vec<NominalFrameFacts>,
        revision: String,
    ) -> Result<(), String> {
        if frames.windows(2).any(|pair| pair[0].owner >= pair[1].owner) {
            return Err("invalid or duplicate namespace Plan witness order".into());
        }
        self.add_plan_frames(
            module,
            RecordedPlanFrames::Produced {
                frames,
                nominals,
                revision: Some(revision),
            },
        )
    }

    /// Select a namespace planner's input record without reading it until a keyed frame requests its facts.
    pub fn select_plan_frames(
        &mut self,
        module: &str,
        source: Arc<dyn PlanFrameSource>,
        rebound_calls: Arc<BTreeMap<CanonicalSymbolId, CanonicalSymbolId>>,
    ) -> Result<(), String> {
        self.add_plan_frames(
            module,
            RecordedPlanFrames::Selected {
                source,
                opened: OnceLock::new(),
                nominals: OnceLock::new(),
                rebound_calls,
            },
        )
    }

    /// Associate an authored declaration roster with its exact executable supplier for this request.
    pub fn select_executable(
        &mut self,
        module: String,
        source: Arc<dyn crate::NamespaceExecutableSource>,
    ) -> Result<(), String> {
        if !self.frames.contains_key(&module) {
            return Err("namespace executable has no unique selected planning roster".into());
        }
        let sources = self.executables.entry(module).or_default();
        if sources.published.is_some() {
            return Err("namespace executable has no unique selected planning roster".into());
        }
        sources.published = Some(source);
        Ok(())
    }

    /// Admit a module's single producer roster, including an empty roster, before replacing any existing authority.
    fn add_plan_frames(&mut self, module: &str, frames: RecordedPlanFrames) -> Result<(), String> {
        match self.frames.entry(module.to_owned()) {
            Entry::Vacant(slot) => {
                slot.insert(Arc::new(frames));
                Ok(())
            }
            Entry::Occupied(_) => Err("multiple namespace Plan witness rosters for one selected module".into()),
        }
    }

    /// Borrow the already authenticated input of one declaration in the selected source graph.
    pub(crate) fn plan_frame(&self, module: &str, id: &CompilerNodeId) -> Result<Option<&PlanFrameWitness>, String> {
        Ok(plan_frame_witness(self.selected_plan_frames(module)?, id))
    }

    /// Lend the positioned inputs used by ordinary lookups and page replay for every body in the module.
    pub(crate) fn positioned_plan_frames(&self, module: &str) -> Result<PositionedPlanFrames<'_>, String> {
        Ok(PositionedPlanFrames {
            selected: self.selected_plan_frames(module)?,
            authored: self
                .authored_products
                .positions
                .get(module)
                .map(Vec::as_slice)
                .unwrap_or_default(),
        })
    }

    /// Lend the graph's positioned roster. Its rows establish authority for named generic templates.
    fn selected_plan_frames(&self, module: &str) -> Result<&[PlanFrameWitness], String> {
        match self.frames.get(module) {
            Some(frames) => frames.frames(),
            None => Ok(&[]),
        }
    }

    /// Identify the exact selected placement and the call locators rebound by this invocation.
    pub(crate) fn positioned_revision(
        &self,
        module: &str,
    ) -> Option<(&str, Option<&BTreeMap<CanonicalSymbolId, CanonicalSymbolId>>)> {
        match self.frames.get(module)?.as_ref() {
            RecordedPlanFrames::Produced { revision, .. } => Some((revision.as_deref()?, None)),
            RecordedPlanFrames::Selected {
                source, rebound_calls, ..
            } => Some((
                source.positioned_revision()?,
                (!rebound_calls.is_empty()).then_some(rebound_calls.as_ref()),
            )),
        }
    }

    /// Find a source frame's statement-derived facts even after closing its receiver or generic bindings.
    pub(crate) fn namespace_frame(
        &self,
        body: &incan_semantics_core::body_ir::Body,
    ) -> Result<Option<RecordedNominalFrame<'_>>, String> {
        let frame = self.namespace_role(body, CheckedBodyRole::Callable)?;
        if frame.is_none() && self.is_deferred(body)? {
            return Err(format!(
                "namespace planning omits selected frame {}",
                body.direct_call_id
            ));
        }
        Ok(frame)
    }

    /// Read the exact layout facts for a selected role. Earlier records keep static facts with their live bodies.
    pub(crate) fn namespace_role(
        &self,
        body: &incan_semantics_core::body_ir::Body,
        role: CheckedBodyRole,
    ) -> Result<Option<RecordedNominalFrame<'_>>, String> {
        self.nominal_record(body, &role.record_owner(&body.direct_call_id))
    }

    /// Borrow the declaration-side demands of the exact selected model field default.
    pub(crate) fn namespace_model_default(
        &self,
        body: &incan_semantics_core::body_ir::Body,
        slot: usize,
    ) -> Result<Option<RecordedNominalFrame<'_>>, String> {
        self.nominal_record(body, &crate::nominal_frames::model_default_owner(body, slot))
    }

    /// Select a lifted evaluator's demands from the same authenticated namespace as its parent.
    pub(crate) fn namespace_evaluator(
        &self,
        body: &incan_semantics_core::body_ir::Body,
        address: &str,
    ) -> Result<Option<RecordedNominalFrame<'_>>, String> {
        self.nominal_record(body, address)
    }

    /// Resolve a checked record from its module and exact address within the shared planning rows.
    fn nominal_record(
        &self,
        body: &incan_semantics_core::body_ir::Body,
        record: &str,
    ) -> Result<Option<RecordedNominalFrame<'_>>, String> {
        if (self.frames.is_empty() && self.dependency_frames.is_empty()) || body.canonical.is_none() {
            return Ok(None);
        }
        let owner = body_module_identity(body)?;
        match self.frames.get(&owner).or_else(|| self.dependency_frames.get(&owner)) {
            Some(frames) => frames.nominal(body, record),
            None => Ok(None),
        }
    }

    /// Whether this frame owns a yield, from its original statements or their independently checked demand.
    pub(crate) fn is_generator(&self, body: &incan_semantics_core::body_ir::Body) -> Result<bool, String> {
        self.is_generator_for_role(body, CheckedBodyRole::Callable)
    }

    /// Resolve the selected role's generator shape from its live body or authenticated layout projection.
    pub(crate) fn is_generator_for_role(
        &self,
        body: &incan_semantics_core::body_ir::Body,
        role: CheckedBodyRole,
    ) -> Result<bool, String> {
        if !body.block.stmts.is_empty() {
            return Ok(body.is_generator());
        }
        let frame = if role == CheckedBodyRole::Callable {
            self.namespace_frame(body)?
        } else {
            self.namespace_role(body, role)?
        };
        Ok(frame.map_or_else(|| body.is_generator(), |frame| frame.facts.demands.generator))
    }

    /// The witness recorded for a source model, which carries no type arguments.
    fn model(&self, declaration: &NominalDeclaration) -> Option<(String, String)> {
        if !declaration.native_type_arguments.is_empty() {
            return None;
        }
        self.models.get(&declaration.canonical).cloned()
    }

    /// The witness recorded for a source enum, which carries no type arguments.
    fn enumeration(&self, declaration: &SourceEnum) -> Option<(String, String)> {
        if !declaration.native_type_arguments.is_empty() {
            return None;
        }
        self.enums.get(&declaration.canonical).cloned()
    }
}

/// Borrow one module's positioned inputs without copying or joining its sorted witness rows.
#[derive(Default)]
pub(crate) struct PositionedPlanFrames<'a> {
    selected: &'a [PlanFrameWitness],
    authored: &'a [PlanFrameWitness],
}

impl<'a> PositionedPlanFrames<'a> {
    /// Prefer the graph's admitted frame, then use the exact authored inputs captured before spooling.
    pub(crate) fn get(&self, id: &CompilerNodeId) -> Option<&'a PlanFrameWitness> {
        plan_frame_witness(self.selected, id).or_else(|| plan_frame_witness(self.authored, id))
    }
}

/// Find the exact positioned frame in one authenticated, owner-ordered roster.
pub(crate) fn plan_frame_witness<'a>(
    rows: &'a [PlanFrameWitness],
    id: &CompilerNodeId,
) -> Option<&'a PlanFrameWitness> {
    let index = rows.binary_search_by(|row| row.owner.as_str().cmp(id.path())).ok()?;
    Some(&rows[index])
}

#[cfg(test)]
thread_local! {
    static COMPUTED_WITNESSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static COMPUTED_CARRIER_DESCRIPTIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many layout witnesses this thread has digested; a test counts them.
#[cfg(test)]
pub fn computed_layout_witnesses() -> usize {
    COMPUTED_WITNESSES.with(std::cell::Cell::get)
}

/// How many carrier descriptions this thread has constructed, including unnamed ones.
#[cfg(test)]
pub fn computed_carrier_descriptions() -> usize {
    COMPUTED_CARRIER_DESCRIPTIONS.with(std::cell::Cell::get)
}

/// Count one digested layout witness for a test.
fn count_witness() {
    #[cfg(test)]
    COMPUTED_WITNESSES.with(|count| count.set(count.get() + 1));
}

/// How many model, enum and static rows of the program are described.
pub fn described_rows(program: &ProgramContext) -> (usize, usize, usize) {
    let described = &program.described;
    (described.models.len(), described.enums.len(), described.statics.len())
}

/// Describe the unit's tables only for a request that reads or retains plan products.
pub fn product_nominal_table(
    program: &mut ProgramContext,
    intrinsics: &[EnumDeclaration],
    products: Option<&str>,
) -> UnitNominals {
    if products.is_none() {
        return unit_nominals(Vec::new(), Vec::new(), Vec::new(), Vec::new());
    }
    unit_product_nominals(program, intrinsics)
}

/// Describe every model and enum position of the program's tables, then each intrinsic carrier at its carrier position.
///
/// A declaration without a stable identity is described with an empty identity, which a product refuses to name.
pub fn unit_product_nominals(program: &mut ProgramContext, intrinsics: &[EnumDeclaration]) -> UnitNominals {
    describe_new_rows(program);
    describe_current_carriers(program, intrinsics);
    let described = &program.described;
    let (models, model_names) = described.models.iter().cloned().unzip();
    let (enums, enum_names) = described.enums.iter().cloned().unzip();
    let mut unit = unit_nominals(models, enums, model_names, enum_names).with_statics(described.statics.clone());
    for (carrier, declaration) in described.carriers.iter().zip(intrinsics) {
        unit.append_carrier(carrier.nominal.clone(), declaration.name.clone());
    }
    unit
}

/// Describe only the model suffix that governed frame preparation appended after product selection began.
///
/// The program's context and the product table use the same ordinal order. Earlier declarations keep their
/// bindings while these newly closed layouts become available for both product lookup and capture.
pub fn sync_product_models(program: &mut ProgramContext, unit: &mut UnitNominals) -> Result<(), String> {
    describe_new_rows(program);
    let start = unit.models.len();
    let added = program
        .described
        .models
        .get(start..)
        .ok_or("governed model preparation withdrew existing product ordinals")?;
    for (model, name) in added {
        unit.append_model(model.clone(), name.clone());
    }
    Ok(())
}

/// Borrow the retained carrier prefix, forgetting withdrawn slots before describing the current suffix.
fn describe_current_carriers(program: &mut ProgramContext, intrinsics: &[EnumDeclaration]) {
    let existing = &program.described.carriers;
    let retained = existing
        .iter()
        .zip(intrinsics)
        .take_while(|(carrier, declaration)| carrier.matches(declaration))
        .count();
    if retained == existing.len() && retained == intrinsics.len() {
        return;
    }
    let rows = &mut Arc::make_mut(&mut program.described).carriers;
    let rows = Arc::make_mut(rows);
    rows.truncate(retained);
    rows.extend(intrinsics[retained..].iter().map(DescribedCarrier::new));
}

/// Describe the rows each of the program's tables gained since it was last described. Rows beyond a table's length
/// cannot occur within one planning; such a table is described afresh.
fn describe_new_rows(program: &mut ProgramContext) {
    let (nominals, enums, statics) = (program.nominals.clone(), program.enums.clone(), program.statics.clone());
    let recorded = program.recorded.clone();
    let current = &program.described;
    if current.models.len() == nominals.len()
        && current.enums.len() == enums.len()
        && current.statics.len() == statics.len()
    {
        return;
    }
    let described = Arc::make_mut(&mut program.described);
    if described.models.len() > nominals.len()
        || described.enums.len() > enums.len()
        || described.statics.len() > statics.len()
    {
        described.models.clear();
        described.enums.clear();
        described.statics.clear();
    }
    for declaration in &nominals[described.models.len()..] {
        let witness = recorded
            .model(declaration)
            .or_else(|| {
                linked_layout(
                    &declaration.canonical,
                    declaration.linked_layout_witness.as_ref(),
                    !declaration.native_item.is_empty(),
                    declaration.native_type_arguments.is_empty(),
                )
            })
            .map_or_else(
                || {
                    count_witness();
                    model_layout_witness(declaration).map_err(|error| error.to_string())
                },
                Ok,
            );
        let row = declaration_nominal(&recorded, NominalKind::Model, &declaration.canonical, witness);
        described.models.push((row, model_symbol(&declaration.name)));
    }
    for declaration in &enums[described.enums.len()..] {
        let carrier = declaration.carrier_name();
        let witness = recorded
            .enumeration(declaration)
            .or_else(|| {
                linked_layout(
                    &declaration.canonical,
                    declaration.linked_layout_witness.as_ref(),
                    !declaration.native_item.is_empty(),
                    declaration.native_type_arguments.is_empty(),
                )
            })
            .map_or_else(
                || {
                    count_witness();
                    enum_layout_witness(declaration).map_err(|error| error.to_string())
                },
                Ok,
            );
        let row = declaration_nominal(&recorded, NominalKind::Enum, &declaration.canonical, witness);
        described.enums.push((row, model_symbol(&carrier)));
    }
    let start = described.statics.len();
    described.statics.extend(statics[start..].iter().map(static_nominal));
}

/// Use a source-level provider witness only on its unspecialized linked layout. Older compiled providers retain the
/// same local computation used before the witness was published.
fn linked_layout(
    identity: &CanonicalSymbolId,
    record: Option<&LinkedLayoutWitness>,
    native_linked: bool,
    unspecialized: bool,
) -> Option<(String, String)> {
    if !unspecialized {
        return None;
    }
    if crate::trace_channel::tracing_products() {
        if let Some(witness) = record {
            crate::trace_channel::emit(
                "linked_layout_record",
                "",
                &format!("{} {}", identity.render_compact(), witness.1),
            );
        } else if native_linked && matches!(identity.origin, SymbolOrigin::Package { .. }) {
            crate::trace_channel::emit("linked_layout_fallback", "", &identity.render_compact());
        }
    }
    record.map(|witness| witness.as_ref().clone())
}

/// Describe the static storage a consumer reads, including the representation and initialization policy.
fn static_nominal(declaration: &StaticDeclaration) -> ProductNominal {
    let identity = StableDeclarationId::from_canonical(&declaration.canonical, None, None);
    let meaning = match &declaration.initial {
        // A consumer calls the independently declared cell. The initializer's body keys its own executable.
        StaticInitializer::Computed(_) => semantic_digest(&(
            "incan.static-computed-storage/1",
            &declaration.canonical,
            &declaration.ty,
        )),
        _ => semantic_digest(declaration),
    };
    match (identity, meaning) {
        (Some(stable), Ok(digest)) => ProductNominal {
            kind: NominalKind::Static,
            identity: format!("static:{}", stable.render_compact()),
            digest,
        },
        _ => ProductNominal {
            kind: NominalKind::Static,
            identity: String::new(),
            digest: String::new(),
        },
    }
}

/// Describe intrinsic carriers lowering admitted since the table was described, each at its carrier position.
pub fn sync_carriers(unit: &mut UnitNominals, intrinsics: &[EnumDeclaration]) {
    while unit.carriers.len() < intrinsics.len() {
        let declaration = &intrinsics[unit.carriers.len()];
        unit.append_carrier(carrier_nominal(declaration), declaration.name.clone());
    }
}

/// Retain a fresh product, with the helper frames and generic instance requests its lowering made, naming each model
/// and enum it uses by declaration. Return their current positions and the exact published bytes.
#[allow(clippy::too_many_arguments)]
pub fn retain_named_scalar(
    directory: &str,
    inputs: &[String],
    function: &Function,
    runtime: &[ExternalFunction],
    unit: &UnitNominals,
    positions: &[(i64, i64)],
    frames: &[Function],
    requests: &[Vec<u8>],
) -> Result<(Vec<NominalReference>, Vec<u8>), String> {
    let (references, encoded) = encode_named_scalar(function, runtime, unit, inputs, positions, frames, requests)?;
    crate::scalar_store::publish_record(directory, inputs, &encoded)?;
    Ok((references, encoded))
}

/// Encode a function and its named declarations without assuming its selected input directory is writable.
pub(crate) fn encode_named_scalar(
    function: &Function,
    runtime: &[ExternalFunction],
    unit: &UnitNominals,
    inputs: &[String],
    positions: &[(i64, i64)],
    frames: &[Function],
    requests: &[Vec<u8>],
) -> Result<(Vec<NominalReference>, Vec<u8>), String> {
    let references = product_nominals(function, runtime, frames)?;
    let nominals = describe_nominals(&references, unit)?;
    let encoded =
        crate::scalar_store::encoded_record(inputs, function, runtime, &nominals, positions, frames.iter(), requests)?;
    Ok((references, encoded))
}

/// Combine an admitted declaration identity with its closed specialization and complete checked version.
/// Sysroot items are named by their checked path in the pinned compiler's producer profile. Other Rust items
/// are named by their selected provider definition so a public re-export cannot change their identity.
fn declaration_nominal(
    recorded: &RecordedLayouts,
    kind: NominalKind,
    canonical: &CanonicalSymbolId,
    witness: Result<(String, String), String>,
) -> ProductNominal {
    let unnamed = ProductNominal {
        kind,
        identity: String::new(),
        digest: String::new(),
    };
    let Ok((specialization, version)) = witness else {
        return unnamed;
    };
    let identity = match &canonical.origin {
        SymbolOrigin::RustCrate(path)
            if !matches!(path.first().map(String::as_str), Some("std" | "core" | "alloc")) =>
        {
            recorded
                .dependencies
                .as_ref()
                .and_then(|source| source.definition(&path.join("::")))
                .and_then(|(library, key)| semantic_digest(&("rust", library, key.kind.name(), key.identity)).ok())
        }
        _ => StableDeclarationId::from_canonical(canonical, None, None).map(|stable| stable.render_compact()),
    };
    let Some(identity) = identity else { return unnamed };
    ProductNominal {
        kind,
        identity: format!("{identity}#{specialization}"),
        digest: version,
    }
}

/// Name a standard carrier by the checked type it lays out; its variants and derives are its checked meaning.
///
/// The native name numbers carriers in admission order, which another module's types change, so it never names one.
/// A carrier without an encodable checked type stays unnamed, and a product refuses to name it.
pub fn carrier_nominal(declaration: &EnumDeclaration) -> ProductNominal {
    #[cfg(test)]
    COMPUTED_CARRIER_DESCRIPTIONS.with(|count| count.set(count.get() + 1));
    let unnamed = ProductNominal {
        kind: NominalKind::Enum,
        identity: String::new(),
        digest: String::new(),
    };
    let Ok(text) = carrier_type_text(declaration) else {
        return unnamed;
    };
    let mut meaning = vec![text.clone()];
    for (name, fields) in carrier_variant_shapes(declaration) {
        meaning.push(format!("{name}/{fields}"));
    }
    meaning.extend(declaration.derives.iter().cloned());
    match semantic_digest(&meaning) {
        Ok(digest) => ProductNominal {
            kind: NominalKind::Enum,
            identity: format!("carrier#{text}"),
            digest,
        },
        // A list of strings always serializes; were it to fail, the carrier stays unnamed and no product names it.
        Err(_) => unnamed,
    }
}

/// Borrow the ordered variant names and payload sizes used in the carrier's meaning digest.
fn carrier_variant_shapes(declaration: &EnumDeclaration) -> impl Iterator<Item = (&str, usize)> {
    declaration
        .variants
        .iter()
        .map(|variant| (variant.name.as_str(), variant.fields.len()))
}

/// Encode the exact checked type a carrier lays out; its nominal names carry no source span.
fn carrier_type_text(declaration: &EnumDeclaration) -> Result<String, String> {
    let Some(key) = &declaration.semantic_key else {
        return Err("carrier has no checked type".into());
    };
    let stored = encode_checked_layout(key)?;
    Ok(format!("sha256:{}", hex::encode(Sha256::digest(&stored))))
}
