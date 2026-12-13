//! A checked ordinary roster that can lower one executable without opening its siblings.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};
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
use crate::async_::{BoxedFutureDeclaration, declare_async_entry, evaluator_name};
use crate::checked_values::SourcePositions;
use crate::closure_evaluator::LiftedDeclaration;
use crate::computed_statics::{ModuleInitializer, module_initialization_externals, static_owner};
use crate::decls::publish_local_layouts;
use crate::decorator_caches::DecoratorFrame;
use crate::entry_frames::{AsyncRunner, IntegerEntry};
use crate::frame_instances::merge_externals;
use crate::function_frames::{FrameDeclaration, FrameSelection, LoweredFrame};
use crate::generators::{GeneratorConstructor, declare_generator_constructor};
use crate::method_refusals::FrameRefusal;
use crate::namespace_executable::NamespaceBodyDemand;
use crate::native_type_identity::ConstructorIndex;
use crate::plan_indices::plan_index;
use crate::plan_product_inputs::native_executable_input;
use crate::program_context::ProgramContext;
use crate::program_entries::{
    PlanEntries, TestEntryAbi, async_entry_name, async_export_name, no_emitted_frames, ordinary_body,
};
use crate::runtime_calls::{
    DeclaredRuntimeUse, RuntimeRedirects, declare_compiled_runtime_frames, module_original_positions,
    ordinary_runtime_requirements, ordinary_runtime_uses, runtime_selection, selected_runtime_requirements,
};
use crate::runtime_frames::RuntimeAdapter;
use crate::runtime_layouts::runtime_zip_carriers;
use crate::static_link_exports::{ScalarAccessor, declare_static_accessors};
use crate::static_storage::{LiteralStatic, declare_computed_cell, static_source_position};
use crate::type_parameters::Instance;
use crate::{LoweringError, RuntimeInputs, RuntimeRequirement, SourceInputs};

#[path = "prepared_closed_instances.rs"]
mod closed_instances;
#[path = "prepared_guarded_methods.rs"]
mod guarded_methods;
use closed_instances::{ClosedInstanceFrame, DeclaredInstances};

#[path = "prepared_helper_frames.rs"]
mod helpers;
use helpers::LiftedProducts;

#[path = "prepared_ordinary_products.rs"]
mod products;
use products::OrdinaryProducts;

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
    pub native_effects: &'a [Callee],
    /// Named Rust constant paths retained for this callable's native body.
    pub rust_items: &'a [String],
    /// Generated callee rustc boxes directly under the constructor ABI.
    pub future_callee: Option<&'a Callee>,
}

/// The native layout and linkage tables settled by ordinary declaration preparation.
pub struct OrdinaryDeclarationTables {
    /// Ordered model layouts.
    pub models: Vec<ModelDeclaration>,
    /// Source enums followed by the intrinsic carriers they share with this invocation.
    pub enums: Vec<EnumDeclaration>,
    /// Externals selected by the initial declaration producers.
    pub externals: Vec<ExternalFunction>,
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
    instances: DeclaredInstances,
    #[serde(skip)]
    lifted: LiftedProducts,
    runtime: RuntimeRedirects,
    pending: Vec<PendingFrame>,
    products: Option<OrdinaryProducts>,
}

/// Placement lookups needed to settle root declarations before releasing the roster builder.
struct DeclaredFrames {
    positions: BTreeMap<Arc<str>, usize>,
    statics: Vec<StaticCell>,
    library_bodies: Vec<usize>,
    static_exports: Vec<PlanExport>,
}

/// One ordinary declaration in its source scope, still waiting for its executable reader.
#[derive(serde::Serialize, serde::Deserialize)]
struct PendingFrame {
    #[serde(with = "crate::receipt_fields")]
    name: Arc<str>,
    source: usize,
    runtime_inputs: Vec<CalleeKind>,
    declaration: Option<OrdinaryRecipe>,
}

/// One selected checked body or an independent wrapper generated entirely from its declaration.
#[derive(serde::Serialize, serde::Deserialize)]
enum OrdinaryRecipe {
    Checked(FrameAddress, Result<FrameDeclaration, FrameRefusal>),
    Instance(Box<ClosedInstanceFrame>),
    Lifted {
        owner: usize,
        declaration: Box<LiftedDeclaration>,
    },
    RuntimeAdapter(RuntimeAdapter),
    Generated(GeneratedRoot),
    BoxedFuture(BoxedFutureDeclaration),
    AsyncRunner(AsyncRunner),
    ModuleInitializer(ModuleInitializer),
    LiteralStatic(LiteralStatic),
    ScalarAccessor(ScalarAccessor),
    IntegerEntry(IntegerEntry),
    GeneratorConstructor(Result<GeneratorConstructor, String>),
}

/// Address one checked frame in the unit's authored or computed-storage roster.
#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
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
                semantic_digest(&("incan.checked-module-initializer/1", entry, overflow_checks))
            }
            Self::LiteralStatic(entry) => return entry.input(module, overflow_checks).map(Some),
            Self::ScalarAccessor(accessor) => return accessor.input(program).map(Some),
            Self::IntegerEntry(entry) => semantic_digest(&("incan.checked-integer-entry/1", entry, overflow_checks)),
            Self::GeneratorConstructor(constructor) => semantic_digest(&(
                "incan.checked-generator-constructor/1",
                constructor.as_ref().map_err(Clone::clone)?,
                overflow_checks,
            )),
            Self::RuntimeAdapter(adapter) => {
                semantic_digest(&("incan.checked-runtime-adapter/1", adapter, overflow_checks))
            }
            Self::Checked(_, _) | Self::Instance(_) | Self::Lifted { .. } => return Ok(None),
            Self::Generated(root) => return root.input(overflow_checks).map(Some),
        };
        digest.map(Some).map_err(|why| why.to_string())
    }
}

impl PendingFrame {
    /// Reserve a single executable slot without replacing a previously admitted owner.
    fn admit(self, positions: &mut BTreeMap<Arc<str>, usize>, pending: &mut Vec<Self>) -> Result<(), String> {
        let Entry::Vacant(slot) = positions.entry(Arc::clone(&self.name)) else {
            return Err("ordinary frame roster repeats a native declaration".into());
        };
        slot.insert(pending.len());
        pending.push(self);
        Ok(())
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
        Self::start_with_sources(modules, inputs, sources, entry, kind)
    }

    /// Lend the checker's text until its declarations settle. A runtime continuation retains its current input.
    pub fn start_borrowed(
        modules: &[BodyIrModule],
        inputs: SourceInputs,
        sources: &[String],
        entry: i64,
        kind: &str,
    ) -> Result<CheckedDeclarationAttempt, LoweringError> {
        Self::start_with_sources(modules, inputs, Cow::Borrowed(sources), entry, kind)
    }

    /// Prepare one declaration generation using its selected source owner.
    fn start_with_sources(
        modules: &[BodyIrModule],
        inputs: SourceInputs,
        sources: Cow<'_, [String]>,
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
        Self::settle(
            prepared,
            inputs,
            sources,
            pending,
            RuntimeUsePrefix::default(),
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
            let ready = Self::declare_prepared(prepared, inputs, &sources, pending, original_owners, kind)?;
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
        original_owners: usize,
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
            checked_witnesses: std::mem::take(&mut inputs.scalar_bodies).into_iter().collect(),
            instances: DeclaredInstances::default(),
            lifted: LiftedProducts::default(),
            runtime: RuntimeRedirects::default(),
            pending: Vec::new(),
            products: None,
        };
        let DeclaredFrames {
            positions,
            statics,
            library_bodies,
            static_exports,
        } = prepared.declare(
            &owners,
            original_owners,
            entry,
            kind,
            &inputs,
            sources,
            &mut inventories.externals,
            pending,
            (&source_context, &template_constructors),
        )?;
        let mut library = if kind == "library" {
            publish_local_layouts(&mut inventories.models, &mut inventories.enums);
            LibraryDeclarationInputs {
                constructors: &template_constructors,
                source: &source_context,
                closed: &prepared.context,
                references: &template_references,
                instances: &nominal_instances,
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
                tests: Vec::new(),
                programs: Vec::new(),
                zip_carriers,
            },
            source_enums,
        )?;
        let entries = PlanEntries::select(
            &prepared.context,
            &prepared.program.body_indices,
            &owners[entry],
            kind,
            &inputs.tests,
        )?
        .resolve(&tables.enums, |evaluator, visit| {
            if let Some(&position) = positions.get(evaluator) {
                let signature = prepared.signature(position).map_err(String::from)?;
                let output = fold_native_type(signature.return_type, source_enums)?;
                visit(TestEntryAbi {
                    has_parameters: !signature.parameters.is_empty(),
                    output: &output,
                    is_async: signature.is_async,
                })?;
            }
            Ok(())
        })?;
        let declarations = OrdinaryDeclarationTables {
            models: tables.models,
            enums: tables.enums,
            externals: tables.externals,
            statics: tables.statics,
            zip_carriers: tables.zip_carriers,
            exports: tables.exports,
            generic_models: tables.generic_models,
            generic_enums: tables.generic_enums,
            source_enums,
            tests: entries.tests,
            programs: entries.programs,
        };
        prepared.products = OrdinaryProducts::select(&mut prepared, inputs.scalar_products, inputs.record_report);
        Ok((prepared, declarations))
    }

    /// Bind an ordinary owner once using its canonical module order and checked native frame name.
    #[allow(clippy::too_many_arguments)] // The ordered source and template inventories have distinct owners.
    fn declare(
        &mut self,
        owners: &[String],
        original_owners: usize,
        entry_source: usize,
        kind: &str,
        inputs: &SourceInputs,
        sources: &[String],
        externals: &mut Vec<ExternalFunction>,
        declarations: PendingDeclarations,
        templates: (&BodyIrModule, &ConstructorIndex),
    ) -> Result<DeclaredFrames, String> {
        let locations: Vec<_> = sources.iter().map(|text| SourcePositions::new(text)).collect();
        let tests = &inputs.tests;
        let emitted = no_emitted_frames();
        let mut pending = Vec::new();
        let mut selected_bodies = Vec::new();
        let mut frame_positions = BTreeMap::new();
        for root in declarations.roots {
            PendingFrame {
                name: Arc::from(root.signature().name),
                source: entry_source,
                runtime_inputs: Vec::new(),
                declaration: Some(OrdinaryRecipe::Generated(root)),
            }
            .admit(&mut frame_positions, &mut pending)?;
        }
        let positions = self.program.body_indices.modules()?;
        for (source, owner) in owners.iter().take(original_owners).enumerate() {
            let Some(bodies) = positions.get(owner) else {
                continue;
            };
            for &position in bodies {
                let body = FrameAddress::Callable(position);
                let selected = self.frame(body, source)?;
                if !ordinary_body(&self.context, selected.body, &emitted, kind) {
                    continue;
                }
                if kind == "library" {
                    selected_bodies.push(position);
                }
                let mut declaration = selected.declare(locations[source].shared(), &self.intrinsics);
                let prologue = if let Ok(frame) = &mut declaration {
                    let runtime = selected.declare_inputs(&self.intrinsics, body.role(), frame)?;
                    let mut externals = frame.prologue_externals(&self.context, selected.file);
                    externals.extend(runtime);
                    externals
                } else {
                    Vec::new()
                };
                let name: Arc<str> = match &declaration {
                    Ok(declaration) => Arc::from(declaration.native_owner()),
                    Err(_) => Arc::from(evaluator_name(&self.context, selected.body)),
                };
                let constructor = declaration
                    .as_ref()
                    .is_ok_and(FrameDeclaration::has_generator_constructor)
                    .then(|| {
                        let constructor = declare_generator_constructor(
                            &self.program.constructors,
                            &self.context,
                            selected.body,
                            &sources[source],
                            selected.file,
                            &self.intrinsics,
                        );
                        let name = match &constructor {
                            Ok(constructor) => Arc::from(constructor.name()),
                            Err(_) => Arc::from(crate::classes::function_name(&self.context, selected.body)),
                        };
                        PendingFrame {
                            name,
                            source,
                            runtime_inputs: Vec::new(),
                            declaration: Some(OrdinaryRecipe::GeneratorConstructor(constructor)),
                        }
                    });
                let export = declaration
                    .as_ref()
                    .ok()
                    .and_then(FrameDeclaration::async_evaluator)
                    .and_then(|evaluator| {
                        async_export_name(&self.context, selected.body, kind)
                            .map(|name| evaluator.exported_constructor(name))
                    });
                let async_entry = declaration
                    .as_ref()
                    .ok()
                    .and_then(FrameDeclaration::async_evaluator)
                    .and_then(|evaluator| {
                        async_entry_name(&self.context, selected.body, source == entry_source, tests)
                            .map(|name| declare_async_entry(evaluator, &self.intrinsics, &name))
                    });
                let entry = declaration.as_mut().ok().and_then(FrameDeclaration::take_integer_entry);
                let helpers = declaration
                    .as_mut()
                    .ok()
                    .map_or_else(Vec::new, FrameDeclaration::take_lifted_declarations);
                let owner_position = pending.len();
                PendingFrame {
                    name,
                    source,
                    runtime_inputs: self.runtime_inputs(&prologue),
                    declaration: Some(OrdinaryRecipe::Checked(body, declaration)),
                }
                .admit(&mut frame_positions, &mut pending)?;
                self.lifted
                    .declare(owner_position, source, helpers, &mut frame_positions, &mut pending)?;
                if let Some(export) = export {
                    PendingFrame {
                        name: Arc::from(export.signature().name),
                        source,
                        runtime_inputs: Vec::new(),
                        declaration: Some(OrdinaryRecipe::BoxedFuture(export)),
                    }
                    .admit(&mut frame_positions, &mut pending)?;
                }
                if let Some(entry) = entry {
                    PendingFrame {
                        name: Arc::from(entry.signature().name),
                        source,
                        runtime_inputs: Vec::new(),
                        declaration: Some(OrdinaryRecipe::IntegerEntry(entry)),
                    }
                    .admit(&mut frame_positions, &mut pending)?;
                }
                if let Some(entry) = async_entry {
                    let (runner, constructor) = entry?;
                    let runtime_inputs = self.runtime_inputs(std::slice::from_ref(runner.external()));
                    merge_externals(externals, vec![runner.external().clone()])?;
                    PendingFrame {
                        name: Arc::from(runner.signature().name),
                        source,
                        runtime_inputs,
                        declaration: Some(OrdinaryRecipe::AsyncRunner(runner)),
                    }
                    .admit(&mut frame_positions, &mut pending)?;
                    PendingFrame {
                        name: Arc::from(constructor.signature().name),
                        source,
                        runtime_inputs: Vec::new(),
                        declaration: Some(OrdinaryRecipe::BoxedFuture(constructor)),
                    }
                    .admit(&mut frame_positions, &mut pending)?;
                }
                merge_externals(externals, prologue)?;
                if let Some(constructor) = constructor {
                    constructor.admit(&mut frame_positions, &mut pending)?;
                }
            }
        }
        let statics = self.declare_statics(owners, &locations, externals, &mut frame_positions, &mut pending)?;
        self.declare_instances(
            declarations.callables,
            owners,
            &locations,
            sources,
            templates,
            externals,
            &mut frame_positions,
            &mut pending,
        )?;
        self.declare_required_callables(
            owners,
            &locations,
            sources,
            templates,
            externals,
            &mut frame_positions,
            &mut pending,
        )?;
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
                    merge_externals(externals, calls)?;
                    PendingFrame {
                        name: Arc::from(accessor.signature().name),
                        source: entry_source,
                        runtime_inputs,
                        declaration: Some(OrdinaryRecipe::ScalarAccessor(accessor)),
                    }
                    .admit(&mut frame_positions, &mut pending)
                },
            )?;
        }
        let (runtime, adapters) =
            declare_compiled_runtime_frames(&self.context, &self.program, &self.intrinsics, &self.unions, externals)?;
        for adapter in adapters {
            PendingFrame {
                name: Arc::from(adapter.signature().name),
                source: entry_source,
                runtime_inputs: Vec::new(),
                declaration: Some(OrdinaryRecipe::RuntimeAdapter(adapter)),
            }
            .admit(&mut frame_positions, &mut pending)?;
        }
        self.runtime = runtime;
        self.pending = pending;
        Ok(DeclaredFrames {
            positions: frame_positions,
            statics,
            library_bodies: selected_bodies,
            static_exports: exports,
        })
    }

    /// Remember the exact facade callees whose declarations can change this frame's native executable.
    fn runtime_inputs(&self, externals: &[ExternalFunction]) -> Vec<CalleeKind> {
        self.program.runtime.compiled_inputs(&self.context, externals)
    }

    /// Declare cells and their initializer recipes without materializing either literal or computed storage.
    fn declare_statics(
        &self,
        owners: &[String],
        locations: &[SourcePositions<'_>],
        externals: &mut Vec<ExternalFunction>,
        frame_positions: &mut BTreeMap<Arc<str>, usize>,
        pending: &mut Vec<PendingFrame>,
    ) -> Result<Vec<StaticCell>, String> {
        let mut keys = BTreeSet::new();
        let mut cells = Vec::new();
        let originals = module_original_positions(&self.context);
        for (slot, storage) in self.context.static_declarations.iter().enumerate() {
            if matches!(storage.initial, StaticInitializer::List(_) | StaticInitializer::Dict(_)) {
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
                merge_externals(externals, calls)?;
                cells.push(recipe.cell().clone());
                PendingFrame {
                    name: Arc::from(recipe.signature().name),
                    source,
                    runtime_inputs,
                    declaration: Some(OrdinaryRecipe::LiteralStatic(recipe)),
                }
                .admit(frame_positions, pending)?;
                continue;
            }
            let StaticInitializer::Computed(_) = &storage.initial else {
                continue;
            };
            let owner = static_owner(storage);
            let source = static_source_position(
                owners,
                &owner,
                "unsupported Body IR computed static without source provenance",
            )?;
            for &position in originals.get(&storage.canonical).into_iter().flatten() {
                self.declare_module_original(position, source, locations[source].shared(), externals)?
                    .admit(frame_positions, pending)?;
            }
            let address = FrameAddress::StaticInitializer(slot);
            let selected = self.frame(address, source)?;
            let mut declaration = crate::function_frames::prepare_frame_declaration(
                selected.module,
                selected.program,
                selected.body,
                selected.unions,
                locations[source].shared(),
                selected.file,
                &self.intrinsics,
                &[],
                DecoratorFrame::Normal,
                false,
            )
            .map_err(String::from)?;
            let runtime = selected.declare_inputs(&self.intrinsics, address.role(), &mut declaration)?;
            let runtime_inputs = self.runtime_inputs(&runtime);
            merge_externals(externals, runtime)?;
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
                declaration.span(),
            )?;
            if declaration.ordinary_signature()?.return_type != &cell.ty {
                return Err("invalid Body IR computed static initializer carrier".into());
            }
            if keys.insert(key) {
                let initializer = ModuleInitializer::checked(&owner, key, forced, &cell.span);
                let calls = module_initialization_externals(&cell.span);
                let runtime_inputs = self.runtime_inputs(&calls);
                merge_externals(externals, calls)?;
                PendingFrame {
                    name: Arc::from(initializer.signature().name),
                    source,
                    runtime_inputs,
                    declaration: Some(OrdinaryRecipe::ModuleInitializer(initializer)),
                }
                .admit(frame_positions, pending)?;
            }
            PendingFrame {
                name: Arc::from(cell.initializer.as_str()),
                source,
                runtime_inputs,
                declaration: Some(OrdinaryRecipe::Checked(address, Ok(declaration))),
            }
            .admit(frame_positions, pending)?;
            cells.push(cell);
        }
        Ok(cells)
    }

    /// Declare the original of a module-owned decoration under its independent executable role.
    fn declare_module_original(
        &self,
        position: usize,
        source: usize,
        starts: Arc<[i64]>,
        externals: &mut Vec<ExternalFunction>,
    ) -> Result<PendingFrame, String> {
        let address = FrameAddress::ModuleOriginal(position);
        let selected = self.frame(address, source)?;
        let mut declaration = selected.declare(starts, &self.intrinsics);
        let (base, runtime_inputs) = match &mut declaration {
            Ok(frame) => {
                let mut calls = frame.prologue_externals(&self.context, selected.file);
                calls.extend(selected.declare_inputs(&self.intrinsics, address.role(), frame)?);
                let runtime_inputs = self.runtime_inputs(&calls);
                merge_externals(externals, calls)?;
                (frame.native_owner().to_owned(), runtime_inputs)
            }
            Err(_) => (evaluator_name(&self.context, selected.body), Vec::new()),
        };
        Ok(PendingFrame {
            name: Arc::from(format!("{base}__incan_original")),
            source,
            runtime_inputs,
            declaration: Some(OrdinaryRecipe::Checked(address, declaration)),
        })
    }

    /// Lend the native owner names in the same canonical order used for declaration and body positions.
    pub fn owners(&self) -> impl ExactSizeIterator<Item = &str> {
        self.pending.iter().map(|frame| frame.name.as_ref())
    }

    /// Borrow the declaration and placement tables of exactly this frame, before reading its executable.
    fn frame(&self, body: FrameAddress, source: usize) -> Result<FrameSelection<'_>, String> {
        Ok(FrameSelection {
            module: &self.context,
            program: &self.program,
            body: body.body(&self.context)?,
            unions: &self.unions,
            file: &self.files[source],
            type_arguments: &[],
            role: if matches!(body, FrameAddress::ModuleOriginal(_)) {
                DecoratorFrame::ModuleOriginal
            } else {
                DecoratorFrame::Normal
            },
        })
    }

    /// Lend a selected ABI before opening its body or consuming the declaration.
    pub fn signature(&self, position: usize) -> Result<OrdinaryFrameSignature<'_>, LoweringError> {
        let frame = self.pending.get(position).ok_or("missing ordinary frame declaration")?;
        match frame.declaration.as_ref().ok_or("ordinary frame was already claimed")? {
            OrdinaryRecipe::Checked(address, declaration) => {
                let body = address.body(&self.context)?;
                let declaration = declaration
                    .as_ref()
                    .map_err(|why| why.in_frame(&body.name, &self.files[frame.source]))?;
                let mut signature = declaration.ordinary_signature()?;
                signature.name = &frame.name;
                Ok(signature)
            }
            OrdinaryRecipe::Generated(root) => Ok(root.signature()),
            OrdinaryRecipe::Instance(instance) => Ok(instance.declaration.ordinary_signature()?),
            OrdinaryRecipe::Lifted { declaration, .. } => Ok(declaration.signature()),
            OrdinaryRecipe::RuntimeAdapter(adapter) => Ok(adapter.signature()),
            OrdinaryRecipe::GeneratorConstructor(constructor) => {
                Ok(constructor.as_ref().map_err(Clone::clone)?.signature())
            }
            OrdinaryRecipe::BoxedFuture(export) => Ok(export.signature()),
            OrdinaryRecipe::AsyncRunner(entry) => Ok(entry.signature()),
            OrdinaryRecipe::IntegerEntry(entry) => Ok(entry.signature()),
            OrdinaryRecipe::ModuleInitializer(entry) => Ok(entry.signature()),
            OrdinaryRecipe::LiteralStatic(entry) => Ok(entry.signature()),
            OrdinaryRecipe::ScalarAccessor(entry) => Ok(entry.signature()),
        }
    }

    /// Lend the initial checked local carrier order without opening a pending executable.
    ///
    /// A generated wrapper declares its storage in its signature. An authored frame can lend more locals from
    /// its authenticated layout record, before executable lowering creates any additional temporaries.
    pub fn local_types(&self, position: usize) -> Result<Option<impl Iterator<Item = &PlanType>>, String> {
        let frame = self.pending.get(position).ok_or("missing ordinary frame declaration")?;
        Ok(
            match frame.declaration.as_ref().ok_or("ordinary frame was already claimed")? {
                OrdinaryRecipe::Checked(_, Ok(declaration)) => declaration.local_types(),
                OrdinaryRecipe::Instance(instance) => instance.declaration.local_types(),
                _ => None,
            },
        )
    }

    /// Fingerprint the selected checked authority without opening its executable or inspecting its output.
    ///
    /// The checker witness carries its source and dependency inputs. The executable identity independently binds
    /// those inputs to the frame supplied under the selected declaration scope.
    pub fn body_input(&self, position: usize) -> Result<Option<String>, String> {
        let selected = self.pending.get(position).ok_or("missing ordinary frame declaration")?;
        let Some(input) = self.unbound_body_input(selected)? else {
            return Ok(None);
        };
        let mut bindings = selected
            .runtime_inputs
            .iter()
            .filter_map(|input| self.runtime.binding(input));
        let Some(first) = bindings.next() else {
            return Ok(Some(input));
        };
        let selected = std::iter::once(first).chain(bindings).collect::<Vec<_>>();
        semantic_digest(&("incan.checked-runtime-binding/1", input, selected))
            .map(Some)
            .map_err(|why| why.to_string())
    }

    /// Identify the checked or generated owner independently of this unit's runtime redirect selections.
    fn unbound_body_input(&self, selected: &PendingFrame) -> Result<Option<String>, String> {
        let recipe = selected
            .declaration
            .as_ref()
            .ok_or("ordinary frame was already claimed")?;
        if let Some(digest) = recipe.generated_input(&self.context, &self.program)? {
            return Ok(Some(digest));
        }
        if let OrdinaryRecipe::Instance(instance) = recipe {
            return instance.input(self, selected.source);
        }
        if let OrdinaryRecipe::Lifted { owner, declaration } = recipe {
            let Some(input) = self.body_input(*owner)? else {
                return Ok(None);
            };
            return semantic_digest(&("incan.checked-native-helper/1", input, declaration.signature().name))
                .map(Some)
                .map_err(|why| why.to_string());
        }
        let OrdinaryRecipe::Checked(address, _) = recipe else {
            return Err("missing generated ordinary frame input".into());
        };
        let frame = self.frame(*address, selected.source)?;
        let role = address.role();
        let owner = role.record_node(&frame.body.direct_call_id);
        let witness = self.checked_witnesses.get(owner.as_ref()).map(String::as_str);
        let Some(input) = native_executable_input(&self.program.recorded, frame.body, role, witness)? else {
            return Ok(None);
        };
        let body_input = (
            "incan.checked-native-body/2",
            &frame.body.canonical,
            owner.as_ref(),
            input,
            frame.file,
            self.program.overflow_checks,
        );
        let digest = if frame.body.nominal_instantiation.is_empty() {
            semantic_digest(&body_input)
        } else {
            semantic_digest(&(
                "incan.checked-native-owner-instance/1",
                body_input,
                &frame.body.nominal_instantiation,
            ))
        }
        .map_err(|why| why.to_string())?;
        Ok(Some(digest))
    }

    /// Identify the first generic application whose exact template and arguments were never declared.
    pub fn unadmitted_instance<'a>(&self, requests: &'a [Instance]) -> Option<&'a Instance> {
        requests
            .iter()
            .find(|request| !self.instances.contains(&self.context, &self.program, request))
    }

    /// Consume the selected frame and return its product and requests. The body lease ends before the caller
    /// converts or publishes the native product.
    pub fn lower(&mut self, position: usize, demand: NamespaceBodyDemand) -> Result<LoweredFrame, LoweringError> {
        if let Some(function) = self.lifted.take(position) {
            return Ok(function);
        }
        let owner = self.executable_owner(position);
        let mut products = self.products.take();
        let product = match products.as_mut() {
            Some(products) => self.lower_keyed_owner(owner, demand, products),
            None => self.lower_owner(owner, demand),
        };
        self.products = products;
        let mut product = product?;
        self.bind_runtime_product(owner, &mut product)?;
        self.lifted.partition(owner, position, product).map_err(Into::into)
    }

    /// Identify the checked owner of a generated helper before opening their shared executable.
    pub fn executable_owner(&self, position: usize) -> usize {
        self.pending
            .get(position)
            .and_then(|frame| match &frame.declaration {
                Some(OrdinaryRecipe::Lifted { owner, .. }) => Some(*owner),
                _ => None,
            })
            .unwrap_or(position)
    }

    /// Apply only the facade declarations this owner was authorized to use before producing its executable.
    fn bind_runtime_product(&self, owner: usize, product: &mut LoweredFrame) -> Result<(), String> {
        if self.runtime.bindings.is_empty() {
            return Ok(());
        }
        let declared = &self.pending[owner].runtime_inputs;
        let mut redirected = false;
        for external in &product.1 {
            let selected = runtime_selection(external);
            if self.runtime.binding(&selected).is_some() {
                if !declared.contains(&selected) {
                    return Err(format!(
                        "checked body selected an undeclared runtime binding `{}`",
                        external.path
                    ));
                }
                redirected = true;
            }
        }
        if redirected {
            self.runtime.redirect_owned(&mut product.0)?;
            for helper in &mut product.3 {
                self.runtime.redirect_owned(helper)?;
            }
            product
                .1
                .retain(|external| self.runtime.binding(&runtime_selection(external)).is_none());
        }
        Ok(())
    }

    /// Lower the checked scope that owns the requested operation, keeping synthesized outputs with that scope.
    fn lower_owner(&mut self, position: usize, demand: NamespaceBodyDemand) -> Result<LoweredFrame, LoweringError> {
        let PendingFrame {
            name,
            source,
            declaration,
            ..
        } = self
            .pending
            .get_mut(position)
            .ok_or("missing ordinary frame declaration")?;
        let declaration = declaration
            .take()
            .ok_or_else(|| format!("ordinary frame {name} was already claimed"))?;
        let source = *source;
        let (body, declaration) = match declaration {
            OrdinaryRecipe::Checked(address, declaration) => (address, declaration),
            OrdinaryRecipe::Instance(instance) => {
                return instance.lower(self, source);
            }
            OrdinaryRecipe::Lifted { .. } => {
                return Err("lifted body requested without its selected checked owner".into());
            }
            OrdinaryRecipe::RuntimeAdapter(adapter) => {
                return Ok((adapter.lower(), Vec::new(), Vec::new(), Vec::new()));
            }
            OrdinaryRecipe::Generated(root) => {
                return root
                    .lower(&self.program.constructors, &self.context, &self.intrinsics)
                    .map_err(Into::into);
            }
            OrdinaryRecipe::GeneratorConstructor(constructor) => {
                return Ok((constructor?.lower(), Vec::new(), Vec::new(), Vec::new()));
            }
            OrdinaryRecipe::BoxedFuture(export) => {
                return Ok((export.lower(), Vec::new(), Vec::new(), Vec::new()));
            }
            OrdinaryRecipe::AsyncRunner(entry) => {
                return Ok((entry.lower(), Vec::new(), Vec::new(), Vec::new()));
            }
            OrdinaryRecipe::ModuleInitializer(entry) => {
                return Ok((entry.lower(), Vec::new(), Vec::new(), Vec::new()));
            }
            OrdinaryRecipe::LiteralStatic(entry) => {
                let (initializer, runtime) =
                    entry.lower(&self.context, &self.program, &self.unions, &self.intrinsics)?;
                return Ok((initializer, runtime, Vec::new(), Vec::new()));
            }
            OrdinaryRecipe::IntegerEntry(entry) => {
                return Ok((entry.lower(), Vec::new(), Vec::new(), Vec::new()));
            }
            OrdinaryRecipe::ScalarAccessor(entry) => {
                let (accessor, runtime) = entry.lower(&self.program)?;
                return Ok((accessor, runtime, Vec::new(), Vec::new()));
            }
        };
        let name = Arc::clone(name);
        let frame = self.frame(body, source)?;
        let authored = frame.body.name.as_str();
        let file = frame.file;
        let mut product = frame
            .with_declaration(&self.intrinsics, declaration)
            .open(if matches!(body, FrameAddress::StaticInitializer(_)) {
                NamespaceBodyDemand::StaticInitializer
            } else {
                demand
            })?
            .lower()
            .map_err(|refusal| refusal.in_frame(authored, file))?;
        if !matches!(body, FrameAddress::Callable(_)) {
            product.0.name.clear();
            product.0.name.push_str(&name);
        }
        Ok(product)
    }
}
