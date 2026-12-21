//! A checked ordinary roster that can lower one executable without opening its siblings.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

use incan_mir_plan_native::{
    Callee, CalleeKind, EnumDeclaration, ExternalFunction, GenericEnumDeclaration, GenericLoan,
    GenericModelDeclaration, ModelDeclaration, NativeAttribute, Parameter, Plan, PlanExport, PlanType, SourceSpan,
    StaticCell, ZipCarrier, fold_carrier_positions, fold_native_type, source_span,
};
use incan_semantics_core::body_ir::{Body, BodyIrModule, StaticInitializer};
use incan_semantics_core::executable_representation::CheckedBodyRole;
use incan_semantics_core::semantic_digest::semantic_digest;
use incan_semantics_core::{CompilerNodeId, IncanType};

use super::{
    Finishing, GeneratedRoot, LibraryDeclarationInputs, LibraryDeclarations, PendingDeclarations, PreparedLowering,
    UnitContinuation, prepared_lowering, refresh_runtime_inventory, selected_runtime_modules,
    validate_conversion_placement, validate_program_entry_selection,
};
use crate::async_::{AsyncEvaluator, BoxedFutureDeclaration, declare_async_entry};
use crate::computed_statics::{ModuleInitializer, static_owner};
use crate::decls::publish_local_layouts;
use crate::decorator_caches::{BindingFrame, CachedBinding, CachedBindingFrame};
use crate::entry_frames::AsyncRunner;
use crate::frame_instances::{ExternalBatch, frame_name_collision};
use crate::frame_runtime_bindings::declare_compiled_runtime_frames;
use crate::generators::{GeneratorConstructor, declare_generator_constructor};
use crate::plan_indices::plan_index;
use crate::program_context::ProgramContext;
use crate::program_entries::{PlanEntries, TestEntryAbi, async_entry_name, async_export_name, no_emitted_frames};
use crate::runtime_calls::{
    DeclaredRuntimeUse, RuntimeRedirects, ordinary_runtime_requirements, ordinary_runtime_uses,
    selected_runtime_requirements,
};
use crate::runtime_frames::RuntimeAdapter;
use crate::runtime_layouts::runtime_zip_carriers;
use crate::static_link_exports::{ScalarAccessor, declare_static_accessors};
use crate::static_storage::{LiteralStatic, declare_computed_cell, static_source_position};
use crate::{LoweringError, RuntimeInputs, RuntimeRequirement, SourceInputs};

#[path = "prepared_closed_instances.rs"]
mod closed_instances;
use closed_instances::{ClosedInstanceFrame, DeclaredInstances};

#[path = "prepared_frame_headers.rs"]
mod headers;
use headers::{DeclaredFrame, FrameHeader, FrameProduct, ProductExtent, StagedProducts};

#[path = "prepared_frame_lowering.rs"]
mod settling;
pub use settling::NativeFrameStores;
use settling::{FrameScope, SettledFrames, SettledInstance, SourceLines, UnitSelection, computed_statics};

#[path = "prepared_ordinary_products.rs"]
mod products;
use products::OrdinaryProducts;

#[path = "prepared_stored_headers.rs"]
mod stored_headers;

#[path = "prepared_open_callables.rs"]
mod open_callables;
use open_callables::OpenLayoutScope;

#[path = "prepared_ordinary_demand.rs"]
mod demand;

#[path = "prepared_ordinary_receipt.rs"]
mod receipt;

/// A checked frame's declaration inputs, lent without granting executable reads.
pub struct OrdinaryFrameSignature<'a> {
    /// Symbol of the evaluator or generator producer.
    pub name: &'a str,
    /// Checked parameter storage in declaration order.
    pub parameters: &'a [Parameter],
    /// The generator producer has a separate leading yield parameter.
    pub yield_parameter: Option<&'a Parameter>,
    /// The evaluator's native result.
    pub return_type: &'a PlanType,
    /// Checked source position of the declaration.
    pub span: &'a SourceSpan,
    /// Whether rustc owns an injected coroutine shell for this evaluator.
    pub is_async: bool,
    /// Source-selected native macros.
    pub attributes: &'a [NativeAttribute],
    /// Ordered source reference binders of its inputs and result.
    pub signature_lifetimes: &'a [Vec<String>],
    /// Generic loan provenance consumed by the native signature query.
    pub generic_loans: &'a [GenericLoan],
    /// Input slot whose loan a returned native value preserves.
    pub retained_result_source: i64,
    /// Generated callback operation, selected before either containing or injected executable is lowered.
    pub injected_call: Option<&'a Callee>,
    /// Checked native declarations selected by this owner before its executable opens.
    pub native_effects: NativeFrameEffects<'a>,
    /// Named Rust constant paths retained for this callable's native body.
    pub rust_items: &'a [String],
    /// Generated callee rustc boxes directly under the constructor ABI.
    pub future_callee: Option<&'a Callee>,
}

/// Ordered effects of the callable's declaration.
#[derive(Clone, Copy, Default)]
pub struct NativeFrameEffects<'a> {
    pub(crate) legacy: &'a [Callee],
    pub(crate) operations: Option<&'a incan_mir_plan_native::operation_recipe::FrameOperationTable>,
}

impl<'a> NativeFrameEffects<'a> {
    /// Lend the exact declaration sequence without rebuilding or allocating a target list.
    pub fn iter(self) -> impl Iterator<Item = &'a Callee> {
        let mut legacy = self.legacy.iter();
        let mut positioned = self
            .operations
            .into_iter()
            .flat_map(|table| table.declaration_effects())
            .peekable();
        (0..).map_while(move |position| {
            if positioned.peek().is_some_and(|(next, _)| *next == position) {
                positioned.next().map(|(_, callee)| callee)
            } else {
                legacy.next()
            }
        })
    }

    /// Keep a compiler-issued effect list whose owning declaration has no checked operation table.
    pub(crate) fn independent(legacy: &'a [Callee]) -> Self {
        Self {
            legacy,
            operations: None,
        }
    }
}

/// The native layout and linkage tables settled by ordinary declaration preparation.
pub struct OrdinaryDeclarationTables {
    /// Ordered model layouts.
    pub models: Vec<ModelDeclaration>,
    /// Source enums followed by the intrinsic carriers they share with this invocation.
    pub enums: Vec<EnumDeclaration>,
    /// Externals selected by the initial declaration producers.
    pub externals: Vec<ExternalFunction>,
    pub(crate) external_index: crate::frame_instances::ExternalIndex,
    /// Storage cells whose initializer signatures and placement are already selected.
    pub statics: Vec<StaticCell>,
    /// Concrete carrier pairs selected from the governed zip result and closed nominal declarations.
    pub zip_carriers: Vec<ZipCarrier>,
    /// Canonical native aliases owned by the selected library's checked declarations.
    pub exports: Vec<PlanExport>,
    /// Native model layouts defined by retained library templates.
    pub generic_models: Vec<GenericModelDeclaration>,
    /// Native enum layouts defined by retained library templates.
    pub generic_enums: Vec<GenericEnumDeclaration>,
    /// Checked source traits required by the defining Loaf's open callable signatures.
    pub open_traits: Vec<incan_mir_plan_native::OpenTrait>,
    /// Number of source enums, the placement base for callable declarations and their bodies.
    pub source_enums: i64,
    /// Ordered native test entry names admitted from the requested checked evaluators.
    pub tests: Vec<String>,
    /// Ordered native program entries. A selected program with no entry supplies `None`.
    pub programs: Option<Vec<String>>,
}

/// A checked declaration roster is complete, or awaits the runtime providers named by its declaration prefix.
pub enum CheckedDeclarationAttempt {
    /// The driver can inject these declarations before opening any selected executable.
    Ready(Box<(PreparedOrdinaryFrames, OrdinaryDeclarationTables)>),
    /// The frontend must supply the exact runtime delta before continuing the same declaration work.
    NeedsRuntime(Box<CheckedDeclarationContinuation>, Vec<RuntimeRequirement>),
}

/// The already prepared declaration generation and its unresolved runtime requests.
pub struct CheckedDeclarationContinuation {
    state: UnitContinuation,
    options: SourceInputs,
    pending: PendingDeclarations,
    runtime_uses: RuntimeUsePrefix,
    frames: SettledFrames,
    entry: usize,
    original_owners: usize,
    kind: String,
}

/// Already visited ordinary owners and runtime uses across successive declaration generations.
#[derive(Default)]
struct RuntimeUsePrefix {
    owners: usize,
    uses: Vec<DeclaredRuntimeUse>,
}

/// Move only declaration and worklist state into the existing runtime continuation owner.
fn retain_declarations(
    prepared: PreparedLowering,
    inputs: &mut SourceInputs,
    sources: Cow<'_, [String]>,
) -> UnitContinuation {
    Finishing {
        entry_owner: prepared.owners[prepared.entry].clone(),
        entry_file: inputs.files[prepared.entry].clone(),
        template_constructors: prepared.template_constructors,
        constructors: prepared.constructors,
        source_context: prepared.source_context,
        template_references: prepared.template_references,
        context: prepared.context,
        program: prepared.program,
        owners: prepared.owners,
        sources,
        files: Cow::Owned(std::mem::take(&mut inputs.files)),
        intrinsics: prepared.intrinsics,
        closed_carrier_signatures: prepared.closed_carrier_signatures,
        inventories: prepared.inventories,
        emitted_frames: no_emitted_frames(),
        statics: Vec::new(),
        unions: prepared.unions,
        retained_nominals: prepared.nominal_instances,
        products: None,
    }
    .into_continuation()
}

impl CheckedDeclarationContinuation {
    /// Continue with only the runtime modules admitted for this attempt's previous requests.
    pub fn resume(self, inputs: &RuntimeInputs<'_>) -> Result<CheckedDeclarationAttempt, LoweringError> {
        let Self {
            mut state,
            mut options,
            mut pending,
            runtime_uses,
            frames,
            entry,
            original_owners,
            kind,
        } = self;
        if inputs.kind != kind {
            return Err("checked declaration continuation changed unit kind".into());
        }
        let (modules, selected_entry) = selected_runtime_modules(inputs)?;
        let selected = modules.iter().map(|module| module.module);
        validate_program_entry_selection(selected.clone(), modules[selected_entry].module, &state.context)?;
        validate_conversion_placement(selected, selected_entry)?;
        let inventories = refresh_runtime_inventory(
            &mut state,
            &modules,
            selected_entry,
            &kind,
            inputs.package_versions,
            inputs.dependency_diagnostics,
            Some(&mut pending),
        )?;
        options.files = state.files;
        options.dependency_diagnostics = Arc::clone(inputs.dependency_diagnostics);
        let prepared = PreparedLowering {
            entry,
            source_context: state.source_context,
            template_constructors: state.template_constructors,
            owners: state.owners,
            context: state.context,
            nominal_instances: state.nominal_instances,
            template_references: state.template_references,
            closed_carrier_signatures: state.closed_carrier_signatures,
            constructors: state.constructors,
            unions: state.unions,
            intrinsics: state.intrinsic_layouts,
            inventories,
            program: state.program,
        };
        PreparedOrdinaryFrames::settle(
            prepared,
            options,
            Cow::Owned(state.sources),
            pending,
            runtime_uses,
            frames,
            original_owners,
            &kind,
        )
    }
}

/// One checked unit's selected ordinary frame declarations and their shared prepared lowering inputs.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct PreparedOrdinaryFrames {
    #[serde(with = "crate::native_recipe_context")]
    context: Arc<BodyIrModule>,
    program: ProgramContext,
    intrinsics: Vec<EnumDeclaration>,
    unions: Vec<IncanType>,
    files: Vec<String>,
    checked_witnesses: BTreeMap<CompilerNodeId, String>,
    /// The line starts of every source that declares a checked frame.
    lines: BTreeMap<usize, SourceLines>,
    instances: DeclaredInstances,
    /// The products this build lowered while it declared their frames.
    #[serde(skip)]
    staged: StagedProducts,
    /// Products lowered on demand together with the one rustc asked for, until rustc asks for them too.
    #[serde(skip)]
    late: BTreeMap<usize, FrameProduct>,
    runtime: RuntimeRedirects,
    pending: Vec<PendingFrame>,
    products: Option<OrdinaryProducts>,
    #[serde(skip)]
    open_scope: Option<OpenLayoutScope>,
}

/// What the placed roster gives the unit's linkage tables.
struct DeclaredFrames {
    positions: BTreeMap<Arc<str>, usize>,
    statics: Vec<StaticCell>,
    library_bodies: Vec<usize>,
    static_exports: Vec<PlanExport>,
}

/// The unit's native frames in declaration order, and each name's position among them.
#[derive(Default)]
struct Roster {
    positions: BTreeMap<Arc<str>, usize>,
    pending: Vec<PendingFrame>,
}

impl Roster {
    /// Continue a placed roster by name.
    fn reopen(pending: Vec<PendingFrame>) -> Self {
        let positions = pending.iter().map(|frame| Arc::clone(&frame.name)).zip(0..).collect();
        Self { positions, pending }
    }

    /// Give one frame the next position, refusing a second declaration under its name.
    fn admit(&mut self, frame: PendingFrame) -> Result<usize, String> {
        let position = self.pending.len();
        if let Some(&declared) = self.positions.get(&frame.name) {
            return Err(match (&self.pending[declared].header, &frame.header) {
                (Some(first), Some(second)) => frame_name_collision(first.declaration(), second.declaration()),
                _ => format!("ordinary frame roster declares {} twice", frame.name),
            });
        }
        self.positions.insert(Arc::clone(&frame.name), position);
        self.pending.push(frame);
        Ok(position)
    }

    /// Place a lowered frame, then the functions its lowering synthesized. Frames that synthesize the same function
    /// share its first declaration, and must agree on it.
    fn place(
        &mut self,
        source: usize,
        recipe: OrdinaryRecipe,
        frame: DeclaredFrame,
        runtime_inputs: Vec<CalleeKind>,
    ) -> Result<usize, String> {
        let owner = self.admit(PendingFrame {
            name: Arc::from(frame.function.name()),
            source,
            runtime_inputs,
            declaration: Some(recipe),
            header: Some(frame.function.header),
            product: frame.function.product,
            helpers: Vec::new(),
        })?;
        let mut positions = Vec::with_capacity(frame.helpers.len());
        for helper in frame.helpers {
            if let Some(&shared) = self.positions.get(helper.name())
                && let PendingFrame {
                    declaration: Some(OrdinaryRecipe::Lifted { .. }),
                    header: Some(header),
                    product,
                    ..
                } = &self.pending[shared]
            {
                let same = match (product, &helper.product) {
                    (Some(first), Some(second)) => first.holds(second),
                    _ => header.declaration() == helper.header.declaration(),
                };
                if !same {
                    return Err(format!(
                        "invalid Body IR synthesized function collision {}",
                        helper.name()
                    ));
                }
                positions.push(shared);
                continue;
            }
            positions.push(self.admit(PendingFrame {
                name: Arc::from(helper.name()),
                source,
                runtime_inputs: Vec::new(),
                declaration: Some(OrdinaryRecipe::Lifted { owner }),
                header: Some(helper.header),
                product: helper.product,
                helpers: Vec::new(),
            })?);
        }
        self.pending[owner].helpers = positions;
        Ok(owner)
    }

    /// Place a frame generated entirely from its declaration.
    fn generated(
        &mut self,
        source: usize,
        name: &str,
        recipe: OrdinaryRecipe,
        runtime_inputs: Vec<CalleeKind>,
    ) -> Result<(), String> {
        self.admit(PendingFrame {
            name: Arc::from(name),
            source,
            runtime_inputs,
            declaration: Some(recipe),
            header: None,
            product: None,
            helpers: Vec::new(),
        })
        .map(|_| ())
    }

    /// Lend what a placed frame was lowered to.
    fn header(&self, position: usize) -> Result<&FrameHeader, String> {
        self.pending[position]
            .header
            .as_ref()
            .ok_or_else(|| "generated frame has no lowered declaration".into())
    }
}

/// One declared frame in its source scope, still waiting for its executable reader.
#[derive(serde::Serialize, serde::Deserialize)]
struct PendingFrame {
    #[serde(with = "crate::receipt_fields")]
    name: Arc<str>,
    source: usize,
    runtime_inputs: Vec<CalleeKind>,
    declaration: Option<OrdinaryRecipe>,
    /// What the frame's product declares. The native roster carries it to a detached worker.
    #[serde(skip)]
    header: Option<FrameHeader>,
    /// The frame's staged product, absent when the declaration came from an earlier product.
    product: Option<ProductExtent>,
    /// Positions of the functions this frame's lowering synthesizes, in product order.
    helpers: Vec<usize>,
}

/// One selected checked body or an independent wrapper generated entirely from its declaration.
#[derive(serde::Serialize, serde::Deserialize)]
enum OrdinaryRecipe {
    Checked(FrameAddress),
    Instance(Box<ClosedInstanceFrame>),
    /// A function synthesized by the lowering of the frame at `owner`.
    Lifted {
        owner: usize,
    },
    Open(incan_mir_plan_native::FunctionSlot),
    RuntimeAdapter(RuntimeAdapter),
    Generated(GeneratedRoot),
    BoxedFuture(BoxedFutureDeclaration),
    AsyncRunner(AsyncRunner),
    ModuleInitializer(ModuleInitializer),
    LiteralStatic(LiteralStatic),
    ScalarAccessor(ScalarAccessor),
    GeneratorConstructor(GeneratorConstructor),
    CachedBinding(Box<CachedBindingFrame>),
}

/// Address one checked frame in the unit's authored or computed-storage roster.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
enum FrameAddress {
    Callable(usize),
    StaticInitializer(usize),
    ModuleOriginal(usize),
}

impl FrameAddress {
    /// Lend the declared frame through its owning checked list.
    fn body(self, context: &BodyIrModule) -> Result<&Body, String> {
        match self {
            Self::Callable(position) => context.bodies.get(position),
            Self::ModuleOriginal(position) => context
                .decorated_bindings
                .get(position)
                .map(|binding| &binding.original_body),
            Self::StaticInitializer(slot) => {
                context
                    .static_declarations
                    .get(slot)
                    .and_then(|cell| match &cell.initial {
                        StaticInitializer::Computed(body) => Some(body.as_ref()),
                        _ => None,
                    })
            }
        }
        .ok_or_else(|| "missing checked frame declaration".into())
    }

    /// Select the archive role that owns the executable behind this address.
    fn role(self) -> CheckedBodyRole {
        match self {
            Self::Callable(_) => CheckedBodyRole::Callable,
            Self::StaticInitializer(_) => CheckedBodyRole::StaticInitializer,
            Self::ModuleOriginal(_) => CheckedBodyRole::OriginalCallable,
        }
    }
}

impl OrdinaryRecipe {
    /// Identify a generated executable by its complete declaration and profile, independently of its source body.
    fn generated_input(&self, module: &BodyIrModule, program: &ProgramContext) -> Result<Option<String>, String> {
        let overflow_checks = program.overflow_checks;
        let digest = match self {
            Self::BoxedFuture(export) => {
                semantic_digest(&("incan.checked-future-constructor/1", export, overflow_checks))
            }
            Self::AsyncRunner(entry) => semantic_digest(&("incan.checked-async-entry/1", entry, overflow_checks)),
            Self::ModuleInitializer(entry) => {
                semantic_digest(&("incan.checked-module-initializer/2", entry, overflow_checks))
            }
            Self::LiteralStatic(entry) => return entry.input(module, overflow_checks).map(Some),
            Self::ScalarAccessor(accessor) => return accessor.input(program).map(Some),
            Self::GeneratorConstructor(constructor) => {
                semantic_digest(&("incan.checked-generator-constructor/1", constructor, overflow_checks))
            }
            Self::RuntimeAdapter(adapter) => {
                semantic_digest(&("incan.checked-runtime-adapter/1", adapter, overflow_checks))
            }
            Self::CachedBinding(binding) => return binding.input(overflow_checks).map(Some),
            Self::Open(product) => {
                return product
                    .positioned_digest()
                    .map(|digest| Some(format!("sha256:{}", hex::encode(digest))))
                    .map_err(str::to_owned);
            }
            Self::Checked(_) | Self::Instance(_) | Self::Lifted { .. } => return Ok(None),
            Self::Generated(root) => return root.input(overflow_checks).map(Some),
        };
        digest.map(Some).map_err(|why| why.to_string())
    }
}

impl PreparedOrdinaryFrames {
    /// Collect the emitted union layouts that the checked library's manifest publishes.
    pub fn published_unions(&self) -> Result<Vec<incan_semantics_core::body_ir::NativeUnionDeclaration>, String> {
        let mut published = Vec::new();
        crate::unions::publish_unions(
            &self.program.constructors,
            &self.context,
            &self.intrinsics,
            &mut published,
        )?;
        Ok(published)
    }

    /// Prepare held ordinary declarations against the same checked layout authority as normal lowering.
    ///
    /// The caller can lend declaration projections with already leased executable sources. This stage never opens
    /// their executable rows. Computed statics, synthesized wrappers and closed instances have their own producers.
    pub fn prepare(
        modules: &[BodyIrModule],
        inputs: SourceInputs,
        entry: i64,
        kind: &str,
    ) -> Result<(Self, OrdinaryDeclarationTables), LoweringError> {
        match Self::start(modules, inputs, entry, kind)? {
            CheckedDeclarationAttempt::Ready(ready) => Ok(*ready),
            CheckedDeclarationAttempt::NeedsRuntime(_, requests) => {
                let path = requests
                    .first()
                    .map_or("unknown provider", |request| request.path.as_str());
                Err(format!("checked declarations require a runtime continuation for {path}").into())
            }
        }
    }

    /// Prepare available checked declarations and suspend before resolving any missing runtime provider.
    pub fn start(
        modules: &[BodyIrModule],
        mut inputs: SourceInputs,
        entry: i64,
        kind: &str,
    ) -> Result<CheckedDeclarationAttempt, LoweringError> {
        let sources = Cow::Owned(std::mem::take(&mut inputs.sources));
        Self::start_with_sources(modules, inputs, sources, &NativeFrameStores::default(), entry, kind)
    }

    /// Lend the checker's text until its declarations settle. A runtime continuation retains its current input.
    pub fn start_borrowed(
        modules: &[BodyIrModule],
        inputs: SourceInputs,
        sources: &[String],
        stores: &NativeFrameStores,
        entry: i64,
        kind: &str,
    ) -> Result<CheckedDeclarationAttempt, LoweringError> {
        Self::start_with_sources(modules, inputs, Cow::Borrowed(sources), stores, entry, kind)
    }

    /// Prepare one declaration generation using its selected source owner.
    fn start_with_sources(
        modules: &[BodyIrModule],
        mut inputs: SourceInputs,
        sources: Cow<'_, [String]>,
        stores: &NativeFrameStores,
        entry: i64,
        kind: &str,
    ) -> Result<CheckedDeclarationAttempt, LoweringError> {
        if !matches!(kind, "program" | "library" | "test") {
            return Err(format!("unsupported unit kind {kind}").into());
        }
        let mut selected = inputs.unit(entry, kind);
        selected.sources = sources.as_ref();
        let mut pending = PendingDeclarations::default();
        let prepared = prepared_lowering(modules, &selected, false, Some(&mut pending))?;
        let owner_count = prepared.owners.len();
        let witnesses = std::mem::take(&mut inputs.scalar_bodies).into_iter().collect();
        let frames = SettledFrames::beside(stores, witnesses)?;
        Self::settle(
            prepared,
            inputs,
            sources,
            pending,
            RuntimeUsePrefix::default(),
            frames,
            owner_count,
            kind,
        )
    }

    /// Reuse the settled ordinary prefix while a new runtime generation contributes its own declaration uses.
    fn settle(
        mut prepared: PreparedLowering,
        mut inputs: SourceInputs,
        sources: Cow<'_, [String]>,
        pending: PendingDeclarations,
        mut runtime_uses: RuntimeUsePrefix,
        mut frames: SettledFrames,
        original_owners: usize,
        kind: &str,
    ) -> Result<CheckedDeclarationAttempt, LoweringError> {
        prepared.program.dependency_diagnostics = Arc::clone(&inputs.dependency_diagnostics);
        let mut requirements = selected_runtime_requirements(
            &prepared.context,
            &prepared.program,
            &prepared.inventories.externals,
            &[],
        )?;
        if requirements.is_empty() {
            let start = runtime_uses.owners;
            if start < prepared.owners.len() {
                runtime_uses.uses.extend(ordinary_runtime_uses(
                    &prepared.context,
                    &prepared.program,
                    &prepared.owners[start..],
                    &sources[start..],
                    &inputs.files[start..],
                    &no_emitted_frames(),
                    kind,
                )?);
                runtime_uses.owners = prepared.owners.len();
            }
            requirements = ordinary_runtime_requirements(&prepared.context, &prepared.program, &runtime_uses.uses)?;
        }
        if requirements.is_empty() {
            // The checked uses name most providers before any frame lowers. The products name whatever is left.
            let selection = UnitSelection {
                sources: &sources,
                owners: original_owners,
                kind,
            };
            requirements = frames.settle(&mut prepared, &inputs, selection)?;
        }
        if requirements.is_empty() {
            frames.keep_headers();
            let ready = Self::declare_prepared(prepared, inputs, &sources, pending, frames, kind)?;
            return Ok(CheckedDeclarationAttempt::Ready(Box::new(ready)));
        }
        let entry = prepared.entry;
        let state = retain_declarations(prepared, &mut inputs, sources);
        Ok(CheckedDeclarationAttempt::NeedsRuntime(
            Box::new(CheckedDeclarationContinuation {
                state,
                options: inputs,
                pending,
                runtime_uses,
                frames,
                entry,
                original_owners,
                kind: kind.into(),
            }),
            requirements,
        ))
    }

    /// Establish the final native positions once the reached declaration closure is complete.
    fn declare_prepared(
        prepared: PreparedLowering,
        mut inputs: SourceInputs,
        sources: &[String],
        pending: PendingDeclarations,
        frames: SettledFrames,
        kind: &str,
    ) -> Result<(Self, OrdinaryDeclarationTables), LoweringError> {
        let PreparedLowering {
            entry,
            context,
            source_context,
            template_constructors,
            template_references,
            nominal_instances,
            program,
            intrinsics,
            unions,
            owners,
            mut inventories,
            ..
        } = prepared;
        let source_enum_count = inventories.enums.len();
        let source_enums = plan_index(source_enum_count);
        let mut prepared = Self {
            context,
            program,
            intrinsics,
            unions,
            files: std::mem::take(&mut inputs.files),
            checked_witnesses: BTreeMap::new(),
            lines: BTreeMap::new(),
            instances: DeclaredInstances::default(),
            staged: StagedProducts::default(),
            late: BTreeMap::new(),
            runtime: RuntimeRedirects::default(),
            pending: Vec::new(),
            products: None,
            open_scope: None,
        };
        let adopters = frames.boxed_adopters();
        let DeclaredFrames {
            positions,
            statics,
            library_bodies,
            static_exports,
        } = prepared.declare(
            frames,
            &owners,
            (entry, kind),
            &inputs,
            sources,
            &mut inventories.external_declarations(),
            pending.roots,
        )?;
        crate::callable_methods::declare_boxed_adopter_bridges(
            &prepared.program,
            &prepared.context,
            &prepared.intrinsics,
            &prepared.unions,
            &adopters,
            &mut inventories.models,
        )?;
        let mut library = if kind == "library" {
            publish_local_layouts(&mut inventories.models, &mut inventories.enums);
            LibraryDeclarationInputs {
                constructors: &template_constructors,
                source: &source_context,
                closed: &prepared.context,
                references: &template_references,
                instances: &nominal_instances,
                open_native_callables: inputs.open_native_layouts,
                bodies: &library_bodies,
                intrinsics: &prepared.intrinsics,
                file: &prepared.files[entry],
            }
            .declare(&mut inventories.enums)?
        } else {
            LibraryDeclarations::default()
        };
        library.exports.extend(static_exports);
        let zip_carriers = runtime_zip_carriers(
            &prepared.program.constructors,
            &prepared.context,
            &prepared.program.body_indices,
            &prepared.program.runtime,
            &prepared.intrinsics,
        )?;
        inventories.enums.extend(prepared.intrinsics.iter().cloned());
        if kind == "library" {
            publish_local_layouts(&mut [], &mut inventories.enums[source_enum_count..]);
        }
        let tables = fold_carrier_positions(
            Plan {
                models: inventories.models,
                enums: inventories.enums,
                externals: inventories.externals,
                functions: Vec::new(),
                span: source_span(&prepared.files[entry], 1, 1),
                statics,
                exports: library.exports,
                generic_models: library.models,
                generic_enums: library.enums,
                open_traits: Vec::new(),
                tests: Vec::new(),
                programs: Vec::new(),
                zip_carriers,
            },
            source_enums,
        )?;
        let declarations = prepared.bind_declaration_entries(
            tables,
            inventories.external_index,
            source_enums,
            (&owners[entry], kind, &inputs.tests),
            &positions,
        )?;
        if inputs.open_native_layouts && kind == "library" {
            prepared.open_scope = Some(OpenLayoutScope::new(template_constructors, source_context));
        }
        Ok((prepared, declarations))
    }

    /// Bind selected entry ABIs against the completed native table before handing declarations to rustc.
    fn bind_declaration_entries(
        &self,
        tables: Plan,
        external_index: crate::frame_instances::ExternalIndex,
        source_enums: i64,
        (entry_owner, kind, tests): (&str, &str, &[String]),
        positions: &BTreeMap<Arc<str>, usize>,
    ) -> Result<OrdinaryDeclarationTables, String> {
        let entries = PlanEntries::select(&self.context, &self.program.body_indices, entry_owner, kind, tests)?
            .resolve(&tables.enums, |evaluator, visit| {
                if let Some(&position) = positions.get(evaluator) {
                    let signature = self.signature(position).map_err(String::from)?;
                    let output = fold_native_type(signature.return_type, source_enums)?;
                    visit(TestEntryAbi {
                        has_parameters: !signature.parameters.is_empty(),
                        output: &output,
                        is_async: signature.is_async,
                    })?;
                }
                Ok(())
            })?;
        Ok(OrdinaryDeclarationTables {
            models: tables.models,
            enums: tables.enums,
            externals: tables.externals,
            external_index,
            statics: tables.statics,
            zip_carriers: tables.zip_carriers,
            exports: tables.exports,
            generic_models: tables.generic_models,
            generic_enums: tables.generic_enums,
            open_traits: tables.open_traits,
            source_enums,
            tests: entries.tests,
            programs: entries.programs,
        })
    }

    /// Place every settled frame with the wrappers, statics and adapters that belong to it, in native order.
    #[allow(clippy::too_many_arguments)] // Each inventory keeps its own owner while the roster reads them together.
    fn declare(
        &mut self,
        settled: SettledFrames,
        owners: &[String],
        (entry_source, kind): (usize, &str),
        inputs: &SourceInputs,
        sources: &[String],
        externals: &mut ExternalBatch<'_>,
        roots: Vec<GeneratedRoot>,
    ) -> Result<DeclaredFrames, String> {
        let SettledFrames {
            staged,
            lines,
            keyed,
            callables,
            mut checked,
            declared,
            instances,
            witnesses,
            ..
        } = settled;
        self.staged = staged;
        self.lines = lines;
        self.products = keyed;
        self.instances = declared;
        self.checked_witnesses = Arc::unwrap_or_clone(witnesses);
        let mut roster = Roster::default();
        for root in roots {
            let name = root.signature().name.to_owned();
            roster.generated(entry_source, &name, OrdinaryRecipe::Generated(root), Vec::new())?;
        }
        let tests: HashSet<_> = inputs.tests.iter().map(String::as_str).collect();
        for &(position, source) in &callables {
            let address = FrameAddress::Callable(position);
            let mut frame = checked.remove(&address).ok_or("ordinary callable was never lowered")?;
            let calls = std::mem::take(&mut frame.externals);
            let runtime_inputs = self.runtime_inputs(&calls);
            let owner = roster.place(source, OrdinaryRecipe::Checked(address), frame, runtime_inputs)?;
            let body = &self.context.bodies[position];
            let is_entry_module = source == entry_source;
            // An async entry links its runner ahead of the functions its evaluator calls.
            self.place_async_wrappers(&mut roster, owner, body, (is_entry_module, kind, &tests), externals)?;
            externals.merge(calls)?;
            if self.program.recorded.is_generator(body)? {
                self.place_generator_constructor(&mut roster, body, source, &sources[source])?;
            }
        }
        let mut statics = self.declare_statics(&mut roster, owners, checked, externals)?;
        for instance in instances {
            self.place_instance(&mut roster, instance, sources, externals, &mut statics)?;
        }
        let mut exports = Vec::new();
        if kind == "library" {
            declare_static_accessors(
                &self.program,
                &inputs.linked_static_exports,
                &self.files[entry_source],
                &mut exports,
                |accessor| {
                    let calls = accessor.externals(&self.program)?;
                    let runtime_inputs = self.runtime_inputs(&calls);
                    externals.merge(calls)?;
                    let name = accessor.signature().name.to_owned();
                    let recipe = OrdinaryRecipe::ScalarAccessor(accessor);
                    roster.generated(entry_source, &name, recipe, runtime_inputs)
                },
            )?;
        }
        let (runtime, adapters) =
            declare_compiled_runtime_frames(&self.context, &self.program, &self.intrinsics, &self.unions, externals)?;
        for adapter in adapters {
            let name = adapter.signature().name.to_owned();
            let recipe = OrdinaryRecipe::RuntimeAdapter(adapter);
            roster.generated(entry_source, &name, recipe, Vec::new())?;
        }
        self.runtime = runtime;
        self.pending = roster.pending;
        Ok(DeclaredFrames {
            positions: roster.positions,
            statics,
            library_bodies: match kind {
                "library" => callables.into_iter().map(|(position, _)| position).collect(),
                _ => Vec::new(),
            },
            static_exports: exports,
        })
    }

    /// Place one lowered frame and merge the native functions its product calls into the unit's linkage.
    fn place(
        &self,
        roster: &mut Roster,
        source: usize,
        recipe: OrdinaryRecipe,
        mut frame: DeclaredFrame,
        externals: &mut ExternalBatch<'_>,
    ) -> Result<usize, String> {
        let calls = std::mem::take(&mut frame.externals);
        let runtime_inputs = self.runtime_inputs(&calls);
        externals.merge(calls)?;
        roster.place(source, recipe, frame, runtime_inputs)
    }

    /// Place the boxed-future export and the process or test entry of an async callable.
    fn place_async_wrappers(
        &self,
        roster: &mut Roster,
        owner: usize,
        body: &Body,
        (is_entry_module, kind, tests): (bool, &str, &HashSet<&str>),
        externals: &mut ExternalBatch<'_>,
    ) -> Result<(), String> {
        if !body.is_async {
            return Ok(());
        }
        let source = roster.pending[owner].source;
        let declared = roster.header(owner)?.declaration();
        let export = async_export_name(&self.context, body, kind)
            .map(|name| AsyncEvaluator::from(declared).exported_constructor(name));
        let entry = async_entry_name(&self.context, body, is_entry_module, tests)
            .map(|name| declare_async_entry(AsyncEvaluator::from(declared), &self.intrinsics, &name))
            .transpose()?;
        if let Some(export) = export {
            let name = export.signature().name.to_owned();
            roster.generated(source, &name, OrdinaryRecipe::BoxedFuture(export), Vec::new())?;
        }
        if let Some((runner, constructor)) = entry {
            let runtime_inputs = self.runtime_inputs(std::slice::from_ref(runner.external()));
            externals.merge(vec![runner.external().clone()])?;
            let name = runner.signature().name.to_owned();
            roster.generated(source, &name, OrdinaryRecipe::AsyncRunner(runner), runtime_inputs)?;
            let name = constructor.signature().name.to_owned();
            roster.generated(source, &name, OrdinaryRecipe::BoxedFuture(constructor), Vec::new())?;
        }
        Ok(())
    }

    /// Place the lazy constructor of a generator, whose evaluator runs as the producer.
    fn place_generator_constructor(
        &self,
        roster: &mut Roster,
        body: &Body,
        source: usize,
        text: &str,
    ) -> Result<(), String> {
        let constructor = declare_generator_constructor(
            &self.program.constructors,
            &self.context,
            body,
            text,
            &self.files[source],
            &self.intrinsics,
        )?;
        let name = constructor.name().to_owned();
        roster.generated(
            source,
            &name,
            OrdinaryRecipe::GeneratorConstructor(constructor),
            Vec::new(),
        )
    }

    /// Place a closed instance, and the original, initializer and cache frames of its decorator when it has one.
    fn place_instance(
        &self,
        roster: &mut Roster,
        SettledInstance {
            source,
            recipe,
            frame,
            decorated,
        }: SettledInstance,
        sources: &[String],
        externals: &mut ExternalBatch<'_>,
        cells: &mut Vec<StaticCell>,
    ) -> Result<(), String> {
        let generator = match &recipe {
            OrdinaryRecipe::Instance(instance) => instance.generator(self.scope())?.cloned(),
            _ => None,
        };
        let wrapper = self.place(roster, source, recipe, frame, externals)?;
        if let Some((binding, [original, initializer])) = decorated {
            let original = self.place(roster, source, original.0, original.1, externals)?;
            let initializer = self.place(roster, source, initializer.0, initializer.1, externals)?;
            let authored_slots = plan_index(self.program.statics.len());
            let slot = cells
                .last()
                .map_or(authored_slots, |cell| authored_slots.max(cell.slot + 1));
            let declared = roster.header(wrapper)?.declaration();
            let cache = Arc::new(CachedBinding::declare(
                &self.context.decorated_bindings[binding],
                declared.name.clone(),
                roster.header(original)?.signature(),
                roster.header(initializer)?.signature(),
                slot,
                declared.span.clone(),
            )?);
            cells.push(cache.cell());
            for role in BindingFrame::ORDER {
                let frame = CachedBindingFrame::declare(Arc::clone(&cache), role);
                let calls = frame.externals();
                let runtime_inputs = self.runtime_inputs(&calls);
                externals.merge(calls)?;
                let name = frame.signature().name.to_owned();
                let recipe = OrdinaryRecipe::CachedBinding(Box::new(frame));
                roster.generated(source, &name, recipe, runtime_inputs)?;
            }
        }
        if let Some(body) = generator {
            self.place_generator_constructor(roster, &body, source, &sources[source])?;
        }
        Ok(())
    }

    /// Remember the exact facade callees whose declarations can change this frame's native executable.
    fn runtime_inputs(&self, externals: &[ExternalFunction]) -> Vec<CalleeKind> {
        self.program.runtime.compiled_inputs(&self.context, externals)
    }

    /// Declare every storage cell in slot order, with the frames that initialize it.
    fn declare_statics(
        &self,
        roster: &mut Roster,
        owners: &[String],
        mut checked: BTreeMap<FrameAddress, DeclaredFrame>,
        externals: &mut ExternalBatch<'_>,
    ) -> Result<Vec<StaticCell>, String> {
        let mut computed: BTreeMap<_, _> = computed_statics(&self.context, owners)?
            .into_iter()
            .map(|(slot, source, originals)| (slot, (source, originals)))
            .collect();
        let mut keys = BTreeSet::new();
        let mut cells = Vec::new();
        for (slot, storage) in self.context.static_declarations.iter().enumerate() {
            if storage.initial.is_literal_collection() {
                let source = static_source_position(
                    owners,
                    &static_owner(storage),
                    "unsupported Body IR literal collection without source provenance",
                )?;
                let recipe = LiteralStatic::declare(
                    &self.context,
                    &self.program,
                    slot,
                    &self.unions,
                    &self.intrinsics,
                    &self.files[source],
                )?;
                let calls = recipe.externals(&self.context)?;
                let runtime_inputs = self.runtime_inputs(&calls);
                externals.merge(calls)?;
                cells.push(recipe.cell().clone());
                let name = recipe.signature().name.to_owned();
                roster.generated(source, &name, OrdinaryRecipe::LiteralStatic(recipe), runtime_inputs)?;
                continue;
            }
            let Some((source, originals)) = computed.remove(&slot) else {
                continue;
            };
            let mut lowered = |address| checked.remove(&address).ok_or("static frame was never lowered");
            for binding in originals {
                let address = FrameAddress::ModuleOriginal(binding);
                self.place(
                    roster,
                    source,
                    OrdinaryRecipe::Checked(address),
                    lowered(address)?,
                    externals,
                )?;
            }
            let address = FrameAddress::StaticInitializer(slot);
            let initializer = lowered(address)?;
            let owner = static_owner(storage);
            let forced = self.program.initializers.computed_cells(&owner);
            let key = *forced
                .first()
                .ok_or("invalid Body IR computed static without its module declaration")?;
            let cell = declare_computed_cell(
                &self.context,
                &self.program,
                &self.unions,
                &self.intrinsics,
                slot,
                key,
                &initializer.function.header.declaration().span,
            )?;
            if initializer.function.header.declaration().return_type != cell.ty {
                return Err("invalid Body IR computed static initializer carrier".into());
            }
            if keys.insert(key) {
                let initializer = ModuleInitializer::checked(&owner, key, forced, &cell.span);
                let calls = initializer.externals().to_vec();
                let runtime_inputs = self.runtime_inputs(&calls);
                externals.merge(calls)?;
                let name = initializer.signature().name.to_owned();
                roster.generated(
                    source,
                    &name,
                    OrdinaryRecipe::ModuleInitializer(initializer),
                    runtime_inputs,
                )?;
            }
            self.place(roster, source, OrdinaryRecipe::Checked(address), initializer, externals)?;
            cells.push(cell);
        }
        Ok(cells)
    }

    /// Lend the native owner names in the same canonical order used for declaration and body positions.
    pub fn owners(&self) -> impl ExactSizeIterator<Item = &str> {
        self.pending.iter().map(|frame| frame.name.as_ref())
    }

    /// Lend the declarations and layouts this unit's frames lower against.
    fn scope(&self) -> FrameScope<'_> {
        FrameScope {
            context: &self.context,
            program: &self.program,
            intrinsics: &self.intrinsics,
            unions: &self.unions,
            files: &self.files,
            witnesses: &self.checked_witnesses,
        }
    }

    /// Lend a selected ABI before opening its body or consuming the declaration.
    pub fn signature(&self, position: usize) -> Result<OrdinaryFrameSignature<'_>, LoweringError> {
        let frame = self.pending.get(position).ok_or("missing ordinary frame declaration")?;
        match frame.declaration.as_ref().ok_or("ordinary frame was already claimed")? {
            OrdinaryRecipe::Checked(_) | OrdinaryRecipe::Instance(_) | OrdinaryRecipe::Lifted { .. } => frame
                .header
                .as_ref()
                .map(FrameHeader::signature)
                .ok_or_else(|| "a lowered frame's declaration travels in the native roster".into()),
            OrdinaryRecipe::Open(_) => Err("open functions have a placed callable header".into()),
            OrdinaryRecipe::Generated(root) => Ok(root.signature()),
            OrdinaryRecipe::RuntimeAdapter(adapter) => Ok(adapter.signature()),
            OrdinaryRecipe::GeneratorConstructor(constructor) => Ok(constructor.signature()),
            OrdinaryRecipe::BoxedFuture(export) => Ok(export.signature()),
            OrdinaryRecipe::CachedBinding(binding) => Ok(binding.signature()),
            OrdinaryRecipe::AsyncRunner(entry) => Ok(entry.signature()),
            OrdinaryRecipe::ModuleInitializer(entry) => Ok(entry.signature()),
            OrdinaryRecipe::LiteralStatic(entry) => Ok(entry.signature()),
            OrdinaryRecipe::ScalarAccessor(entry) => Ok(entry.signature()),
        }
    }

    /// Lend every local carrier of a lowered frame, in its product's order. A generated wrapper declares its storage
    /// in its signature.
    pub fn local_types(&self, position: usize) -> Result<Option<impl Iterator<Item = &PlanType>>, String> {
        let frame = self.pending.get(position).ok_or("missing ordinary frame declaration")?;
        if frame.declaration.is_none() {
            return Err("ordinary frame was already claimed".into());
        }
        Ok(frame.header.as_ref().map(FrameHeader::local_types))
    }
}
