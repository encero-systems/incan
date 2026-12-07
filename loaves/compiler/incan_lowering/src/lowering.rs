//! Lower the frontend's canonical checked Body IR into a native plan.
//!
//! The Body IR is read through the real `incan_semantics_core` types, borrowed, never a serialized or mirrored copy.
//! Every module is validated before any lowering reads its identities, and every construct outside the supported
//! slice is refused by name rather than lowered approximately. This module owns the boundary types, project
//! validation, and plan assembly; program entries, function frames and each construct's lowering live in their own
//! modules.

use std::collections::BTreeMap;
use std::sync::Arc;

use incan_mir_plan_native::{
    Callee, EnumDeclaration, ExternalFunction, FunctionSlot, GenericEnumDeclaration, GenericModelDeclaration,
    ModelDeclaration, Plan, PlanExport, StaticCell, ZipCarrier, fold_carrier_positions, fold_function_slots,
    source_span,
};
use incan_semantics_core::body_ir::{BodyIrModule, LinkedStaticAccessors, NativeUnionDeclaration};
use incan_semantics_core::{CanonicalSymbolId, CompilerNodeId, IncanType};

use crate::async_::validate_futures;
use crate::body_index::{BodyIndex, body_index, extend_body_index};
use crate::checked_json::lower_checked_deserialize;
use crate::classes::{body_module_identity, is_program_entry};
use crate::comparison_methods::{attach_enum_comparisons, comparison_functions};
use crate::continuation_context::{
    RuntimeModule, continuation_inputs, extend_continuation_context, refresh_entry_context,
};
use crate::decls::{LayoutFacts, lower_model_declarations, publish_local_layouts};
use crate::decorator_caches::validate_instance_binding;
use crate::display_methods::display_functions;
use crate::enum_instances::{specialize_enums, specialized_enum_layouts};
use crate::enums::lower_enum_declarations;
use crate::frame_instances::{lower_instances, merge_externals};
use crate::generic_enums::generic_enums;
use crate::generic_layouts::{generic_models, referenced_templates};
use crate::instance_products::{InstanceProducts, instance_transport};
use crate::native_type_identity::{
    ConstructorIndex, constructor_index_with_packages as index_constructors, extend_constructor_authority,
    extend_constructor_index, extend_generic_constructor_arities, with_generic_constructor_arities,
};
use crate::nominal_instances::{NominalInstance, specialize_nominals_with_instances};
use crate::options::{ClosedCarrierSignatures, intrinsic_declarations};
use crate::plan_indices::plan_index;
use crate::plan_modules::PlanAdmissions;
use crate::program_context::{ProgramContext, extend_program_context};
use crate::program_entries::{
    EmittedFrames, collected_test_entries, comparison_bridge_instances, loaf_exports, lower_ordinary_bodies,
    no_emitted_frames, selected_program_entries, validate_program_entry_selection,
};
use crate::project::{project_context, project_context_parallel};
use crate::runtime_calls::selected_runtime_requirements;
use crate::runtime_layouts::runtime_zip_carriers;
use crate::runtime_requirements::{RuntimeRequirement, RuntimeRetention};
use crate::static_link_exports::publish_static_accessors;
use crate::static_storage::lower_computed_statics;
use crate::string_conversion::lower_string_conversions;
use crate::string_conversion_contracts::validate_conversion_placement;
use crate::trace_channel::{emit, planning_stage, traced};
use crate::trait_links::{has_open_trait_arguments, validate_project_implementation};
use crate::type_parameters::{Instance, merge_instance_requests};
use crate::unions::{collect_unions, extend_unions, publish_unions, trace_union_selection, union_index};

/// Ordinary-frame work retained while the frontend resolves only the runtime declarations that work selected.
pub struct UnitContinuation {
    pub source_context: Arc<BodyIrModule>,
    pub template_constructors: Arc<ConstructorIndex>,
    pub owners: Vec<String>,
    pub sources: Vec<String>,
    pub files: Vec<String>,
    pub entry_owner: String,
    pub entry_file: String,
    pub context: Arc<BodyIrModule>,
    pub template_references: Vec<String>,
    pub constructors: Arc<ConstructorIndex>,
    pub program: ProgramContext,
    pub unions: Vec<IncanType>,
    pub nominal_instances: Vec<NominalInstance>,
    pub intrinsic_layouts: Vec<EnumDeclaration>,
    closed_carrier_signatures: ClosedCarrierSignatures,
    /// A suspended generic instance pass appended nominals after these layouts were settled.
    layout_inputs_grew: bool,
    pub models: Vec<ModelDeclaration>,
    pub enums: Vec<EnumDeclaration>,
    pub functions: Vec<FunctionSlot>,
    pub externals: Vec<ExternalFunction>,
    pub instances: Vec<Instance>,
    pub emitted_frames: EmittedFrames,
    pub statics: Vec<StaticCell>,
    /// The keyed-product transport its closed instances read and retain in a records request.
    pub instance_products: Option<InstanceProducts>,
}

/// A complete native plan, or preserved ordinary-frame work awaiting exact runtime declarations.
#[allow(clippy::large_enum_variant)]
pub enum UnitPlanning {
    Complete(Option<Plan>),
    NeedsRuntime(UnitContinuation, Vec<RuntimeRequirement>),
}

/// Validate one module, resolving trait implementations against its current slice and retained project authority.
fn validate_project_module(
    module: &BodyIrModule,
    modules: &[BodyIrModule],
    retained: &BodyIrModule,
) -> Result<usize, String> {
    let count = validate_declarations_and_bodies(module, modules)?;
    for implementation in &module.trait_implementations {
        if let Err(reason) = validate_project_implementation(module, implementation, modules, retained) {
            if has_open_trait_arguments(implementation) {
                return Err("unsupported Body IR open trait default type arguments".into());
            }
            return Err(format!(
                "{reason}; owner={:?}; slot={:?}; implementation={:?}",
                implementation.owner, implementation.method, implementation.implementation
            ));
        }
    }
    Ok(count)
}

/// Validate a module's retained declarations and bodies; trait implementations are validated by the caller.
///
/// A generic decorator initializer is admitted only for a synchronous per-instantiation binding. Its closed instances
/// publish their own storage cells; they never enter ordinary module-static initialization or fall through to the
/// undecorated original.
fn validate_declarations_and_bodies(module: &BodyIrModule, modules: &[BodyIrModule]) -> Result<usize, String> {
    for binding in &module.decorated_bindings {
        if !module.is_well_formed_decorated_binding_in_project(binding, modules) {
            return Err("invalid Body IR decorated binding identity".into());
        }
        if binding.initializer.is_some() {
            validate_instance_binding(binding)?;
        }
    }
    for declaration in &module.static_declarations {
        if !module.is_well_formed_static_declaration_in_project(declaration, modules) {
            return Err("invalid Body IR static declaration".into());
        }
    }
    for declaration in &module.enum_declarations {
        if !module.is_well_formed_native_enum_declaration(declaration) {
            return Err("invalid Body IR normal enum declaration identity".into());
        }
    }
    for declaration in &module.nominal_declarations {
        if !module.is_well_formed_nominal_declaration_in_project(declaration, modules) {
            return Err(format!(
                "invalid Body IR nominal declaration identity {} in {}",
                declaration.name,
                module.module_id.path()
            ));
        }
    }
    for declaration in &module.fieldless_enum_declarations {
        if !module.is_well_formed_fieldless_enum_declaration(declaration) {
            return Err("invalid Body IR fieldless enum declaration identity".into());
        }
    }
    for declaration in &module.value_enum_declarations {
        if !module.is_well_formed_value_enum_declaration(declaration) {
            return Err("invalid Body IR value enum declaration identity".into());
        }
    }
    for body in &module.bodies {
        if !module.body_has_canonical_direct_call_id_in_project(body, modules) {
            return Err(format!(
                "unsupported Body IR body identity {}::{}",
                module.module_id.path(),
                body.name
            ));
        }
    }
    Ok(module.bodies.len())
}

/// The unit inputs the lowering reads besides its modules, aligned with them.
pub struct UnitInputs<'a> {
    pub sources: &'a [String],
    pub files: &'a [String],
    pub entry: i64,
    pub kind: &'a str,
    pub tests: &'a [String],
    pub package_versions: &'a BTreeMap<String, String>,
    pub overflow_checks: bool,
    pub scalar_products: Option<String>,
    pub scalar_bodies: &'a [(CompilerNodeId, String)],
    /// Checker-qualified generic method names for this invocation.
    pub member_owners: &'a Arc<BTreeMap<CanonicalSymbolId, String>>,
    pub record_report: Option<String>,
    /// Producer-owned native exports chosen before lowering the Loaf.
    pub linked_static_exports: &'a BTreeMap<CanonicalSymbolId, LinkedStaticAccessors>,
    pub recorded_layouts: &'a Arc<crate::RecordedLayouts>,
    /// Producer diagnostic facts stay outside reusable native products.
    pub dependency_diagnostics: &'a Arc<incan_semantics_core::executable_representation::ExecutableDiagnosticFacts>,
}

/// Lower one checked unit by kind; test entries come from session collection, never from naming heuristics here.
pub fn unit_plan(
    modules: &[BodyIrModule],
    inputs: &UnitInputs<'_>,
    published: &mut Vec<NativeUnionDeclaration>,
    admissions: &mut PlanAdmissions,
) -> Result<UnitPlanning, crate::LoweringError> {
    let kind = inputs.kind;
    if kind != "program" && kind != "library" && kind != "test" {
        return Err(format!("unsupported unit kind {kind}").into());
    }
    let mut scalar_index: BTreeMap<CompilerNodeId, String> = BTreeMap::new();
    for (identity, witness) in inputs.scalar_bodies {
        scalar_index.insert(identity.clone(), witness.clone());
    }
    lowered_plan(modules, inputs, scalar_index, published, admissions)
}

/// Freeze program dispatch mappings after layout admission, copying storage once from the still-borrowed module.
///
/// The body index was built from this module for carrier discovery. Moving it here keeps both consumers on the
/// same checked positions.
pub fn program_context(
    constructors: Arc<ConstructorIndex>,
    body_indices: BodyIndex,
    module: &BodyIrModule,
    intrinsics: &mut Vec<EnumDeclaration>,
    unions: &[IncanType],
    overflow_checks: bool,
) -> Result<ProgramContext, String> {
    let constructor_view = constructors.as_ref();
    let display = display_functions(constructor_view, module, intrinsics)?;
    let comparisons = comparison_functions(constructor_view, module, intrinsics)?;
    Ok(ProgramContext {
        body_indices,
        nominal_signatures: Arc::default(),
        member_owners: Arc::default(),
        display_functions: Arc::new(display),
        statics: Arc::new(module.static_declarations.clone()),
        comparison_functions: Arc::new(comparisons),
        enum_equality_bridges: Arc::default(),
        union_types: union_index(unions),
        nominals: Arc::new(module.nominal_declarations.clone()),
        constructors: constructors.clone(),
        enums: Arc::new(module.enum_declarations.clone()),
        value_enums: Arc::new(module.value_enum_declarations.clone()),
        decorated_bindings: Arc::new(module.decorated_bindings.clone()),
        overflow_checks,
        observe_work: std::env::var_os("INCAN_NATIVE_TIMING").is_some(),
        described: Arc::default(),
        recorded: Arc::default(),
        dependency_diagnostics: Arc::default(),
    })
}

/// The plan inventories one attempt fills.
#[derive(Default)]
pub struct Inventories {
    pub models: Vec<ModelDeclaration>,
    pub enums: Vec<EnumDeclaration>,
    pub functions: Vec<FunctionSlot>,
    pub externals: Vec<ExternalFunction>,
    pub instances: Vec<Instance>,
}

/// Lower a checked unit once, preserving ordinary frames when exact runtime declarations need resolution.
fn lowered_plan(
    modules: &[BodyIrModule],
    inputs: &UnitInputs<'_>,
    scalar_bodies: BTreeMap<CompilerNodeId, String>,
    published: &mut Vec<NativeUnionDeclaration>,
    admissions: &mut PlanAdmissions,
) -> Result<UnitPlanning, crate::LoweringError> {
    let trace = traced("INCAN_TRACE_LOWERING");
    let sources = inputs.sources;
    let files = inputs.files;
    // 1. Validate the checked inputs and prepare their shared layouts.
    let PreparedLowering {
        entry,
        source_context,
        template_constructors,
        owners,
        context,
        nominal_instances,
        template_references,
        closed_carrier_signatures,
        constructors,
        unions,
        mut intrinsics,
        mut inventories,
        mut program,
    } = prepared_lowering(modules, inputs, trace)?;
    program.dependency_diagnostics = Arc::clone(inputs.dependency_diagnostics);
    let mut emitted_frames = no_emitted_frames();
    // 2. Lower ordinary frames and static initializers exactly once.
    let instance_products = instance_transport(
        &context,
        inputs.scalar_products.clone(),
        &scalar_bodies,
        inputs.record_report.clone(),
        inputs.overflow_checks,
    );
    let ordinary = planning_stage("settle_ordinary_plan_frames");
    lower_ordinary_bodies(
        &context,
        &mut program,
        &owners,
        sources,
        files,
        entry,
        inputs.kind,
        inputs.tests,
        &mut intrinsics,
        &mut inventories,
        &mut emitted_frames,
        &unions,
        trace,
        inputs.scalar_products.clone(),
        &scalar_bodies,
        inputs.record_report.as_deref(),
        admissions,
    )?;
    drop(ordinary);
    let statics = lower_computed_statics(
        &context,
        &mut program,
        &unions,
        sources,
        files,
        &owners,
        &mut intrinsics,
        &mut inventories,
        0,
    )?;
    let requirements = selected_runtime_requirements(&context, &inventories.externals, &inventories.functions)?;
    let finishing = Finishing {
        template_constructors: Arc::new(template_constructors),
        constructors,
        source_context,
        template_references,
        context,
        program,
        entry_owner: owners[entry].clone(),
        entry_file: files[entry].clone(),
        owners,
        sources: sources.to_vec(),
        files: files.to_vec(),
        intrinsics,
        closed_carrier_signatures,
        inventories,
        emitted_frames,
        statics,
        unions,
        retained_nominals: nominal_instances,
        products: instance_products,
    };
    if !requirements.is_empty() {
        return Ok(UnitPlanning::NeedsRuntime(finishing.into_continuation(), requirements));
    }
    // 3. Complete instances and publish the plan when no declaration resolution is needed.
    finish_unit_plan(
        finishing,
        inputs.kind,
        inputs.tests,
        inputs.linked_static_exports,
        published,
        trace,
    )
}

/// A unit's checked inputs prepared for lowering: its contexts, layout tables, inventories and plan roots.
struct PreparedLowering {
    entry: usize,
    source_context: Arc<BodyIrModule>,
    template_constructors: ConstructorIndex,
    owners: Vec<String>,
    context: Arc<BodyIrModule>,
    nominal_instances: Vec<NominalInstance>,
    template_references: Vec<String>,
    closed_carrier_signatures: ClosedCarrierSignatures,
    constructors: Arc<ConstructorIndex>,
    unions: Vec<IncanType>,
    intrinsics: Vec<EnumDeclaration>,
    inventories: Inventories,
    program: ProgramContext,
}

/// Validate the checked inputs, then prepare their shared contexts, layout tables and plan roots.
fn prepared_lowering(
    modules: &[BodyIrModule],
    inputs: &UnitInputs<'_>,
    trace: bool,
) -> Result<PreparedLowering, String> {
    let _stage = planning_stage("prepare_joined_layouts");
    let source_files = source_file_index(modules, inputs.files)?;
    let entry = checked_entry(modules, inputs.entry)?;
    let empty_templates = index_constructors(&[], &source_files, inputs.package_versions);
    let PlanContexts {
        source_context,
        template_constructors,
        owners,
        context,
        nominal_instances,
        template_references,
        nominal_signatures,
    } = plan_contexts(
        modules,
        inputs.sources,
        inputs.files,
        inputs.entry,
        trace,
        &source_files,
        inputs.package_versions,
        &modules[entry],
        &empty_templates,
        inputs.recorded_layouts,
    )?;
    let context = Arc::new(context);
    let mut closed_carrier_signatures = ClosedCarrierSignatures::default();
    let (constructor_table, body_indices, unions, mut intrinsics) = layout_tables(
        &context,
        &inputs.files[entry],
        &source_files,
        inputs.package_versions,
        Vec::new(),
        Some(&mut closed_carrier_signatures),
        inputs.recorded_layouts,
    )?;
    let constructors = Arc::new(with_generic_constructor_arities(
        constructor_table,
        &template_constructors,
    ));
    let mut inventories = Inventories::default();
    let mut program = initial_plan_roots(
        constructors.clone(),
        body_indices,
        &context,
        &inputs.files[entry],
        &mut intrinsics,
        &nominal_instances,
        inputs.kind,
        &unions,
        inputs.overflow_checks,
        trace,
        &mut inventories,
        inputs.recorded_layouts,
    )?;
    program.recorded = Arc::clone(inputs.recorded_layouts);
    program.member_owners = Arc::clone(inputs.member_owners);
    program.nominal_signatures = Arc::new(nominal_signatures);
    Ok(PreparedLowering {
        entry,
        source_context: Arc::new(source_context),
        template_constructors,
        owners,
        context,
        nominal_instances,
        template_references,
        closed_carrier_signatures,
        constructors,
        unions,
        intrinsics,
        inventories,
        program,
    })
}

impl Finishing {
    /// The preserved lowering state that resumes once its runtime declarations are resolved.
    fn into_continuation(self) -> UnitContinuation {
        UnitContinuation {
            source_context: self.source_context,
            template_constructors: self.template_constructors,
            entry_owner: self.entry_owner,
            entry_file: self.entry_file,
            owners: self.owners,
            sources: self.sources,
            files: self.files,
            context: self.context,
            template_references: self.template_references,
            constructors: self.constructors,
            program: self.program,
            unions: self.unions,
            nominal_instances: self.retained_nominals,
            intrinsic_layouts: self.intrinsics,
            closed_carrier_signatures: self.closed_carrier_signatures,
            layout_inputs_grew: false,
            models: self.inventories.models,
            enums: self.inventories.enums,
            functions: self.inventories.functions,
            externals: self.inventories.externals,
            instances: self.inventories.instances,
            emitted_frames: self.emitted_frames,
            statics: self.statics,
            instance_products: self.products,
        }
    }
}

/// The entry position, refused before any table is indexed by it.
pub(super) fn checked_entry(modules: &[BodyIrModule], entry: i64) -> Result<usize, String> {
    match usize::try_from(entry) {
        Ok(position) if position < modules.len() => Ok(position),
        _ => Err("invalid Body IR project entry".into()),
    }
}

include!("runtime_continuation.rs");

#[cfg(test)]
#[path = "tests/retry_snapshots.rs"]
mod retry_snapshots;

/// Rebase ordinary-frame body positions after resolved dependency modules enter before authored modules.
fn rebase_emitted_frames(context: &BodyIrModule, previous: &EmittedFrames) -> EmittedFrames {
    let mut emitted = no_emitted_frames();
    for (position, body) in context.bodies.iter().enumerate() {
        if let Some(identity) = &body.canonical
            && previous.positions.contains_key(identity)
        {
            emitted.record(body, position);
        }
    }
    emitted
}

/// Everything one attempt carries into its completion.
struct Finishing {
    template_constructors: Arc<ConstructorIndex>,
    constructors: Arc<ConstructorIndex>,
    source_context: Arc<BodyIrModule>,
    template_references: Vec<String>,
    context: Arc<BodyIrModule>,
    program: ProgramContext,
    owners: Vec<String>,
    sources: Vec<String>,
    files: Vec<String>,
    entry_owner: String,
    entry_file: String,
    intrinsics: Vec<EnumDeclaration>,
    closed_carrier_signatures: ClosedCarrierSignatures,
    inventories: Inventories,
    emitted_frames: EmittedFrames,
    statics: Vec<StaticCell>,
    unions: Vec<IncanType>,
    retained_nominals: Vec<NominalInstance>,
    products: Option<InstanceProducts>,
}

/// Drain instances from preserved ordinary frames, finalize their layouts and publish one complete plan.
fn finish_unit_plan(
    finishing: Finishing,
    kind: &str,
    tests: &[String],
    linked_static_exports: &BTreeMap<CanonicalSymbolId, LinkedStaticAccessors>,
    published: &mut Vec<NativeUnionDeclaration>,
    trace: bool,
) -> Result<UnitPlanning, crate::LoweringError> {
    let original_nominal_count = finishing.context.nominal_declarations.len();
    trace_lowering(trace, "generic instances");
    let (finishing, instance_cells) = match finishing.lower_generic_instances(original_nominal_count)? {
        Ok(lowered) => lowered,
        Err((retry, requests)) => return Ok(UnitPlanning::NeedsRuntime(retry, requests)),
    };
    let Finishing {
        template_constructors,
        constructors,
        source_context,
        template_references,
        mut context,
        program: retained_program,
        entry_owner,
        entry_file,
        mut intrinsics,
        closed_carrier_signatures,
        mut inventories,
        emitted_frames,
        mut statics,
        retained_nominals,
        owners,
        sources,
        files,
        unions,
        products,
    } = finishing;
    // Generic instances have closed. Only library publication still needs the source templates and frame positions.
    drop((closed_carrier_signatures, owners, sources, files, unions, products));
    let retained_constructors = retained_program.constructors.clone();
    drop(emitted_frames.positions);
    statics.extend(instance_cells);
    if context.nominal_declarations.len() != original_nominal_count {
        let unions = collect_unions(&context);
        let facts = LayoutFacts::from_module(&context, &unions)?;
        inventories.models = lower_model_declarations(
            &retained_constructors,
            &context,
            &entry_file,
            &mut intrinsics,
            &retained_nominals,
            kind == "library",
            0,
            &facts,
        )?;
    }
    let zip_carriers = runtime_zip_carriers(&retained_constructors, &context, &intrinsics)?;
    drop(retained_constructors);
    // Closed frames keep their native layouts. Source readers use the original declaration inventory.
    Arc::make_mut(&mut context)
        .nominal_declarations
        .truncate(original_nominal_count);
    let sources_count = inventories.enums.len();
    let selection = if kind == "library" {
        // Library publication reads the original carrier positions while updating the folded output layouts.
        inventories.enums.extend(intrinsics.iter().cloned());
        CompletionSelection::Library(LibraryPublication {
            template_constructors,
            constructors,
            source_context,
            context,
            template_references,
            retained_nominals,
            retained_program,
            body_positions: emitted_frames.body_positions,
            intrinsics,
            entry_file: &entry_file,
            linked_static_exports,
        })
    } else {
        drop((
            template_constructors,
            source_context,
            template_references,
            retained_nominals,
            emitted_frames.body_positions,
        ));
        let futures = validate_futures(&constructors, &context, &intrinsics, &retained_program.recorded);
        drop((constructors, retained_program));
        inventories.enums.extend(intrinsics);
        let entries = select_entries(&context, &entry_owner, kind, tests, &inventories, Some(sources_count));
        drop(context);
        CompletionSelection::Entries { futures, entries }
    };
    fold_completed_inventories(&mut inventories, sources_count)?;

    // ---- Completed publication ----
    let (exports, templates, enum_templates, entries) = match selection {
        CompletionSelection::Library(library) => {
            publish_local_layouts(&mut inventories.models, &mut inventories.enums);
            validate_futures(
                &library.constructors,
                &library.context,
                &library.intrinsics,
                &library.retained_program.recorded,
            )?;
            let context = Arc::clone(&library.context);
            let (exports, templates, enum_templates) = library.publish(&mut inventories, published)?;
            let entries = select_entries(&context, &entry_owner, kind, tests, &inventories, None)?;
            (exports, templates, enum_templates, entries)
        }
        CompletionSelection::Entries { futures, entries } => {
            futures?;
            (Vec::new(), Vec::new(), Vec::new(), entries?)
        }
    };
    let Some(entries) = entries else {
        return Ok(UnitPlanning::Complete(None));
    };
    let planned = completed_plan(
        entries,
        &entry_file,
        inventories,
        statics,
        exports,
        templates,
        enum_templates,
        zip_carriers,
        sources_count,
    )?;
    Ok(UnitPlanning::Complete(Some(planned)))
}

/// Programs and test units carry only entry and coroutine results through carrier folding. A library also needs
/// its specialized context until its exports and generic layouts have been published.
#[allow(clippy::large_enum_variant)]
enum CompletionSelection<'a> {
    Library(LibraryPublication<'a>),
    Entries {
        futures: Result<(), String>,
        entries: Result<Option<PlanEntries>, String>,
    },
}

impl Finishing {
    /// Lower the generic instances the preserved ordinary frames demand. When they need runtime declarations, return
    /// the attempt as a continuation with its state from before them restored.
    fn lower_generic_instances(
        mut self,
        original_nominal_count: usize,
    ) -> Result<Result<(Self, Vec<StaticCell>), (UnitContinuation, Vec<RuntimeRequirement>)>, crate::LoweringError>
    {
        let snapshot = RetrySnapshot::take(&self.inventories, &self.intrinsics);
        let mut instance_cells: Vec<StaticCell> = Vec::new();
        let mut instances = std::mem::take(&mut self.inventories.instances);
        let retention = lower_instances(
            &self.template_constructors,
            Arc::make_mut(&mut self.context),
            &self.source_context,
            &mut self.program,
            &mut instances,
            &self.unions,
            &self.sources,
            &self.files,
            &self.owners,
            &mut self.inventories,
            &mut self.intrinsics,
            &mut self.retained_nominals,
            &mut instance_cells,
            self.products.as_ref(),
        )?;
        let RuntimeRetention::NeedsRuntime(requests) = retention else {
            // A completed attempt releases the retry-only snapshot before it assembles the published plan.
            return Ok(Ok((self, instance_cells)));
        };
        self.inventories.instances = instances;
        let layout_inputs_grew = self.context.nominal_declarations.len() != original_nominal_count;
        let (inventories, intrinsic_layouts) = snapshot.restore(std::mem::take(&mut self.inventories));
        self.inventories = inventories;
        self.intrinsics = intrinsic_layouts;
        let mut retry = self.into_continuation();
        retry.layout_inputs_grew = layout_inputs_grew;
        Ok(Err((retry, requests)))
    }
}

/// What a library unit's completed plan reads to publish its generic templates, exports and native unions.
struct LibraryPublication<'a> {
    template_constructors: Arc<ConstructorIndex>,
    constructors: Arc<ConstructorIndex>,
    source_context: Arc<BodyIrModule>,
    context: Arc<BodyIrModule>,
    template_references: Vec<String>,
    retained_nominals: Vec<NominalInstance>,
    retained_program: ProgramContext,
    body_positions: Vec<usize>,
    intrinsics: Vec<EnumDeclaration>,
    entry_file: &'a str,
    linked_static_exports: &'a BTreeMap<CanonicalSymbolId, LinkedStaticAccessors>,
}

impl LibraryPublication<'_> {
    /// The library's exports with its static accessors, and its generic model and enum templates; its native
    /// unions go to `published`.
    fn publish(
        self,
        inventories: &mut Inventories,
        published: &mut Vec<NativeUnionDeclaration>,
    ) -> Result<
        (
            Vec<PlanExport>,
            Vec<GenericModelDeclaration>,
            Vec<GenericEnumDeclaration>,
        ),
        String,
    > {
        let templates = generic_models(
            &self.template_constructors,
            &self.source_context,
            &self.template_references,
            &self.retained_nominals,
            self.entry_file,
        )?;
        drop((self.template_references, self.retained_nominals));
        let enum_templates = generic_enums(
            &self.template_constructors,
            &self.source_context,
            &self.context,
            &mut inventories.enums,
            &self.intrinsics,
            self.entry_file,
        )?;
        drop(self.template_constructors);
        let mut exports = loaf_exports(
            &self.context,
            &self.body_positions,
            &self.source_context,
            &templates,
            &enum_templates,
        );
        drop((self.body_positions, self.source_context));
        publish_static_accessors(
            &self.retained_program,
            self.linked_static_exports,
            self.entry_file,
            inventories,
            &mut exports,
        )?;
        drop(self.retained_program);
        publish_unions(&self.constructors, &self.context, &self.intrinsics, published)?;
        Ok((exports, templates, enum_templates))
    }
}

/// What a lowering attempt restores when its instances need runtime declarations: the intrinsic layouts, externals
/// and instances from before them, and the deferred future callees of the frames it had already lowered.
struct RetrySnapshot {
    intrinsic_layouts: Vec<EnumDeclaration>,
    functions: usize,
    future_callees: Vec<(usize, Callee)>,
    externals: Vec<ExternalFunction>,
    instances: Vec<Instance>,
    #[cfg(test)]
    held: retry_snapshots::HeldSnapshot,
}

impl RetrySnapshot {
    /// Prior to runtime closure, lowering only appends frames and binds deferred future callees. Preserve that small
    /// mutable surface; the native blocks of existing functions are rewritten only on success.
    fn take(inventories: &Inventories, intrinsics: &[EnumDeclaration]) -> Self {
        let functions = inventories.functions.len();
        Self {
            intrinsic_layouts: intrinsics.to_vec(),
            functions,
            future_callees: inventories.functions[..functions]
                .iter()
                .enumerate()
                .filter_map(|(index, function)| function.future_callee.clone().map(|callee| (index, callee)))
                .collect(),
            externals: inventories.externals.clone(),
            instances: inventories.instances.clone(),
            #[cfg(test)]
            held: retry_snapshots::HeldSnapshot::take(),
        }
    }

    /// The attempt's inventories without the frames it appended, with the deferred callees, externals and instances
    /// from before it, and the intrinsic layouts from before it.
    fn restore(self, mut inventories: Inventories) -> (Inventories, Vec<EnumDeclaration>) {
        inventories.functions.truncate(self.functions);
        for (index, callee) in self.future_callees {
            inventories.functions[index].make_mut().future_callee = Some(callee);
        }
        inventories.externals = self.externals;
        inventories.instances = self.instances;
        (inventories, self.intrinsic_layouts)
    }
}

/// Fill empty planning inventories with generated functions and declaration roots for either entry point.
///
/// 1. Retain checked deserialization and string conversion roots in declaration order.
/// 2. Admit model and enum layouts with the selected unit kind and profile policy.
/// 3. Merge their runtime and instance requests through the ordinary admission rules.
#[allow(clippy::too_many_arguments)]
pub fn initial_plan_roots(
    constructors: Arc<ConstructorIndex>,
    body_indices: BodyIndex,
    context: &BodyIrModule,
    file: &str,
    intrinsics: &mut Vec<EnumDeclaration>,
    nominal_instances: &[NominalInstance],
    kind: &str,
    unions: &[IncanType],
    overflow_checks: bool,
    trace: bool,
    inventories: &mut Inventories,
    recorded: &crate::RecordedLayouts,
) -> Result<ProgramContext, String> {
    trace_lowering(trace, "checked deserialize");
    let (checked_functions, checked_runtime, checked_instances) = lower_checked_deserialize(
        &constructors,
        context,
        nominal_instances,
        file,
        intrinsics,
        0,
        recorded,
        unions,
    )?;
    trace_lowering(trace, "string conversions");
    let (string_functions, conversion_runtime) =
        lower_string_conversions(&constructors, context, file, intrinsics, 0, unions)?;
    let (prepared_models, prepared_enums, program) = initial_plan_layouts(
        constructors,
        body_indices,
        context,
        file,
        intrinsics,
        nominal_instances,
        kind,
        unions,
        overflow_checks,
        trace,
    )?;
    inventories.models.extend(prepared_models);
    inventories.enums.extend(prepared_enums);
    inventories
        .functions
        .extend(checked_functions.into_iter().map(FunctionSlot::from));
    inventories
        .functions
        .extend(string_functions.into_iter().map(FunctionSlot::from));
    inventories.externals.extend(checked_runtime);
    merge_externals(&mut inventories.externals, conversion_runtime)?;
    merge_instance_requests(&mut inventories.instances, &checked_instances);
    let bridges = comparison_bridge_instances(context, &inventories.models, &inventories.enums);
    merge_instance_requests(&mut inventories.instances, &bridges);
    Ok(program)
}

/// Append roots introduced since the preserved attempt and extend the retained shared lookup generations.
///
/// `previous_nominal_count` separates newly resolved runtime declarations from layouts an earlier generic-instance
/// pass appended. `previous_model_count` also admits those already-closed layouts without rebuilding older models.
/// `new_unions` contains only the suffix the retained program has not indexed yet.
#[allow(clippy::too_many_arguments)]
fn resume_plan_roots(
    program: &mut ProgramContext,
    constructors: Arc<ConstructorIndex>,
    context: &BodyIrModule,
    file: &str,
    intrinsics: &mut Vec<EnumDeclaration>,
    nominal_instances: &[NominalInstance],
    kind: &str,
    new_unions: &[IncanType],
    previous_nominal_count: usize,
    previous_model_count: usize,
    inventories: &mut Inventories,
) -> Result<(), String> {
    let unions = collect_unions(context);
    let (checked_functions, checked_runtime, checked_instances) = lower_checked_deserialize(
        &constructors,
        context,
        nominal_instances,
        file,
        intrinsics,
        previous_nominal_count,
        &program.recorded,
        &unions,
    )?;
    let (string_functions, conversion_runtime) = lower_string_conversions(
        &constructors,
        context,
        file,
        intrinsics,
        previous_nominal_count,
        &unions,
    )?;
    let facts = LayoutFacts::from_module(context, &unions)?;
    let new_models = lower_model_declarations(
        &constructors,
        context,
        file,
        intrinsics,
        nominal_instances,
        kind == "library",
        previous_model_count,
        &facts,
    )?;
    extend_program_context(program, context, constructors, new_unions)?;
    inventories
        .functions
        .extend(checked_functions.into_iter().map(FunctionSlot::from));
    inventories
        .functions
        .extend(string_functions.into_iter().map(FunctionSlot::from));
    inventories.externals.extend(checked_runtime);
    merge_externals(&mut inventories.externals, conversion_runtime)?;
    merge_instance_requests(&mut inventories.instances, &checked_instances);
    let bridges = comparison_bridge_instances(context, &new_models, &[]);
    merge_instance_requests(&mut inventories.instances, &bridges);
    inventories.models.extend(new_models);
    Ok(())
}

/// Admit model and enum layouts in order, then freeze their matching program lookup context.
#[allow(clippy::too_many_arguments)]
fn initial_plan_layouts(
    constructors: Arc<ConstructorIndex>,
    body_indices: BodyIndex,
    context: &BodyIrModule,
    file: &str,
    intrinsics: &mut Vec<EnumDeclaration>,
    nominal_instances: &[NominalInstance],
    kind: &str,
    unions: &[IncanType],
    overflow_checks: bool,
    trace: bool,
) -> Result<(Vec<ModelDeclaration>, Vec<EnumDeclaration>, ProgramContext), String> {
    let facts = LayoutFacts::from_module(context, unions)?;
    trace_lowering(trace, "model declarations");
    let models = lower_model_declarations(
        &constructors,
        context,
        file,
        intrinsics,
        nominal_instances,
        kind == "library",
        0,
        &facts,
    )?;
    trace_lowering(trace, "enum declarations");
    let mut enums = lower_enum_declarations(&constructors, context, file, intrinsics, &facts)?;
    attach_enum_comparisons(&constructors, context, &mut enums, intrinsics)?;
    let mut program = program_context(constructors, body_indices, context, intrinsics, unions, overflow_checks)?;
    program.enum_equality_bridges = Arc::new(
        enums
            .iter()
            .enumerate()
            .filter(|(_, declaration)| !declaration.comparison_methods.is_empty())
            .map(|(index, _)| plan_index(index))
            .collect(),
    );
    Ok((models, enums, program))
}

/// Prepare matching layout tables and the single specialized body index used by carrier discovery and dispatch.
pub(crate) fn layout_tables(
    context: &BodyIrModule,
    file: &str,
    source_files: &BTreeMap<String, String>,
    package_versions: &BTreeMap<String, String>,
    retained_intrinsics: Vec<EnumDeclaration>,
    closed_carrier_signatures: Option<&mut ClosedCarrierSignatures>,
    recorded: &crate::RecordedLayouts,
) -> Result<(ConstructorIndex, BodyIndex, Vec<IncanType>, Vec<EnumDeclaration>), String> {
    let constructors = index_constructors(&context.nominal_declarations, source_files, package_versions);
    let body_indices = body_index(context);
    let unions = collect_unions(context);
    let intrinsics = intrinsic_declarations(
        &constructors,
        context,
        &body_indices,
        file,
        retained_intrinsics,
        "initial",
        closed_carrier_signatures,
        recorded,
    )?;
    trace_union_selection("initial", unions.len(), unions.len(), &unions);
    Ok((constructors, body_indices, unions, intrinsics))
}

/// The selected native roots after source entry and test validation.
struct PlanEntries {
    tests: Vec<String>,
    programs: Vec<String>,
}

/// Validate the checked roots while the body context is live. Before the fold, test return carriers still use
/// their lowering positions.
fn select_entries(
    context: &BodyIrModule,
    entry_owner: &str,
    kind: &str,
    tests: &[String],
    inventories: &Inventories,
    unfolded_sources: Option<usize>,
) -> Result<Option<PlanEntries>, String> {
    let (has_main, declares_main) = main_selection(context, entry_owner);
    let tests = collected_test_entries(
        context,
        entry_owner,
        tests,
        &inventories.functions,
        &inventories.enums,
        unfolded_sources,
    )?;
    let programs = if kind == "program" {
        if !has_main {
            if declares_main {
                return Err("unsupported Body IR selected main representation".into());
            }
            return Ok(None);
        }
        selected_program_entries(context)?
    } else {
        Vec::new()
    };
    Ok(Some(PlanEntries { tests, programs }))
}

/// Transfer native inventories and selected roots into the plan and fold its remaining storage and templates.
#[allow(clippy::too_many_arguments)]
fn completed_plan(
    entries: PlanEntries,
    file: &str,
    inventories: Inventories,
    statics: Vec<StaticCell>,
    exports: Vec<PlanExport>,
    templates: Vec<GenericModelDeclaration>,
    enum_templates: Vec<GenericEnumDeclaration>,
    zip_carriers: Vec<ZipCarrier>,
    sources: usize,
) -> Result<Plan, String> {
    let planned = Plan {
        enums: inventories.enums,
        models: inventories.models,
        functions: inventories.functions,
        externals: inventories.externals,
        span: source_span(file, 1, 1),
        statics,
        exports,
        tests: entries.tests,
        zip_carriers,
        programs: entries.programs,
        generic_models: templates,
        generic_enums: enum_templates,
    };
    // The inventories were folded when the last carrier was appended; storage and templates are folded here.
    fold_carrier_positions(planned, plan_index(sources))
}

/// Fold the closed inventories, retaining fold refusals ahead of the coroutine and entry selection results.
fn fold_completed_inventories(inventories: &mut Inventories, sources: usize) -> Result<(), String> {
    // No carrier is appended after this point, so each carrier position takes its place in the plan's enum table.
    fold_function_slots(
        &mut inventories.functions,
        &mut inventories.models,
        &mut inventories.enums,
        &mut inventories.externals,
        plan_index(sources),
    )
}

/// The immutable source context with its matching constructor index, module provenance and specialized layouts.
pub struct PlanContexts {
    pub source_context: BodyIrModule,
    pub template_constructors: ConstructorIndex,
    pub owners: Vec<String>,
    pub context: BodyIrModule,
    pub nominal_instances: Vec<NominalInstance>,
    pub template_references: Vec<String>,
    /// Native lifetime slots for specialized nominal methods, keyed by their frame names.
    pub(crate) nominal_signatures: crate::signature_lifetimes::NominalSignatures,
}

/// Validate against retained authority and prepare only the current slice's compact specialized contexts.
#[allow(clippy::too_many_arguments)]
pub fn plan_contexts(
    modules: &[BodyIrModule],
    sources: &[String],
    files: &[String],
    entry: i64,
    trace: bool,
    source_files: &BTreeMap<String, String>,
    package_versions: &BTreeMap<String, String>,
    validation_context: &BodyIrModule,
    retained_templates: &ConstructorIndex,
    recorded: &crate::RecordedLayouts,
) -> Result<PlanContexts, String> {
    let footprint_trace = traced("INCAN_TRACE_LOWERING_FOOTPRINT");
    trace_lowering(trace, "validate modules");
    let entry = validate_plan_inputs(modules, sources, files, entry, validation_context)?;
    trace_lowering_footprint(footprint_trace, "validated modules");
    trace_lowering(trace, "project context");
    let (mut context, owners) = project_context(modules, entry)?;
    let mut nominal_signatures = BTreeMap::new();
    let (source_context, template_constructors, nominal_instances, template_references) = specialize_plan_context(
        &mut context,
        source_files,
        package_versions,
        retained_templates,
        footprint_trace,
        trace,
        &mut nominal_signatures,
        recorded,
    )?;
    Ok(PlanContexts {
        source_context,
        template_constructors,
        owners,
        context,
        nominal_instances,
        template_references,
        nominal_signatures,
    })
}

/// Validate a resumed runtime slice and project its body-weighted module ranges concurrently.
#[allow(clippy::too_many_arguments)]
fn plan_contexts_parallel(
    modules: Arc<Vec<BodyIrModule>>,
    sources: &[String],
    files: &[String],
    entry: i64,
    trace: bool,
    source_files: &BTreeMap<String, String>,
    package_versions: &BTreeMap<String, String>,
    validation_context: &BodyIrModule,
    retained_templates: &ConstructorIndex,
    recorded: &crate::RecordedLayouts,
) -> Result<PlanContexts, String> {
    let footprint_trace = traced("INCAN_TRACE_LOWERING_FOOTPRINT");
    trace_lowering(trace, "validate resumed modules");
    let entry = validate_plan_inputs(&modules, sources, files, entry, validation_context)?;
    trace_lowering_footprint(footprint_trace, "validated resumed modules");
    trace_lowering(trace, "parallel resumed project context");
    let (mut context, owners) = project_context_parallel(modules, entry)?;
    let mut nominal_signatures = BTreeMap::new();
    let (source_context, template_constructors, nominal_instances, template_references) = specialize_plan_context(
        &mut context,
        source_files,
        package_versions,
        retained_templates,
        footprint_trace,
        trace,
        &mut nominal_signatures,
        recorded,
    )?;
    Ok(PlanContexts {
        source_context,
        template_constructors,
        owners,
        context,
        nominal_instances,
        template_references,
        nominal_signatures,
    })
}

/// Specialize one serially or concurrently projected module context under the same deterministic layout rules.
fn specialize_plan_context(
    context: &mut BodyIrModule,
    source_files: &BTreeMap<String, String>,
    package_versions: &BTreeMap<String, String>,
    retained_templates: &ConstructorIndex,
    footprint_trace: bool,
    trace: bool,
    nominal_signatures: &mut crate::signature_lifetimes::NominalSignatures,
    recorded: &crate::RecordedLayouts,
) -> Result<(BodyIrModule, ConstructorIndex, Vec<NominalInstance>, Vec<String>), String> {
    trace_lowering_footprint(footprint_trace, "joined project");
    // Later generic-instance and publication work reads only source nominal and enum declarations. Retain that
    // declaration authority without keeping a second copy of executable bodies or the other joined module tables.
    let mut source_context = BodyIrModule::declarations_only(context.module_id.path().to_owned());
    source_context.nominal_declarations = context.nominal_declarations.clone();
    source_context.enum_declarations = context.enum_declarations.clone();
    let constructors = with_generic_constructor_arities(
        index_constructors(&source_context.nominal_declarations, source_files, package_versions),
        retained_templates,
    );
    let template_references = referenced_templates(context);
    trace_lowering_footprint(footprint_trace, "retained source templates");
    // A closed enum payload can name a nominal instance no frame uses, and a closed nominal field or method frame can
    // name an enum instance no source frame uses, so enum layouts are discovered before nominal specialization and
    // installed again from the same joined context afterwards.
    trace_lowering(trace, "discover enum payload dependencies");
    let enum_layouts = specialized_enum_layouts(context)?;
    trace_lowering(trace, "specialize nominals");
    let nominal_instances =
        specialize_nominals_with_instances(&constructors, context, &enum_layouts, nominal_signatures, recorded)?;
    trace_lowering_footprint(footprint_trace, "specialized nominals");
    trace_lowering(trace, "specialize enums");
    specialize_enums(context)?;
    trace_lowering_footprint(footprint_trace, "specialized enums");
    Ok((source_context, constructors, nominal_instances, template_references))
}

/// Bind every checked module identity to its aligned source input without inferring files from reference sites.
pub fn source_file_index(modules: &[BodyIrModule], files: &[String]) -> Result<BTreeMap<String, String>, String> {
    if modules.len() != files.len() {
        return Err("invalid Body IR project source provenance".into());
    }
    let mut indexed: BTreeMap<String, String> = BTreeMap::new();
    for (module, file) in modules.iter().zip(files) {
        let path = module.module_id.path().to_owned();
        if indexed.contains_key(&path) {
            return Err(format!("duplicate Body IR source provenance for module {path}"));
        }
        indexed.insert(path, file.clone());
    }
    Ok(indexed)
}

/// Trace one `lowering: STAGE` progress line when lowering tracing is enabled for this request.
fn trace_lowering(enabled: bool, stage: &str) {
    if enabled {
        emit("lowering", "INCAN_TRACE_LOWERING", &format!("lowering: {stage}"));
    }
}

/// Footprint tracing reads the platform probes; this lowering reports the boundary only.
fn trace_lowering_footprint(enabled: bool, boundary: &str) {
    if enabled {
        emit(
            "lowering_footprint",
            "INCAN_TRACE_LOWERING_FOOTPRINT",
            &format!("lowering footprint: {boundary}: unavailable: not measured by the Rust lowering"),
        );
    }
}

/// Validate source provenance and checked authority, including retained continuation facts, before indexing, and answer
/// the checked entry position.
pub fn validate_plan_inputs(
    modules: &[BodyIrModule],
    sources: &[String],
    files: &[String],
    entry: i64,
    retained: &BodyIrModule,
) -> Result<usize, String> {
    let entry = checked_entry(modules, entry)?;
    if sources.len() != modules.len() || files.len() != modules.len() {
        return Err("invalid Body IR project source provenance".into());
    }
    validate_program_entry_selection(modules.iter(), &modules[entry], retained)?;
    validate_conversion_placement(modules.iter(), entry)?;
    for module in modules {
        validate_project_module(module, modules, retained)?;
    }
    Ok(entry)
}

/// Separate the checked program entry from an ordinary declaration merely spelled main.
fn main_selection(context: &BodyIrModule, entry_owner: &str) -> (bool, bool) {
    let mut selected = false;
    let mut declared = false;
    for body in &context.bodies {
        match body_module_identity(body) {
            Ok(owner) if owner == entry_owner => {}
            _ => continue,
        }
        if body.name == "main" {
            declared = true;
        }
        if is_program_entry(context, body) {
            selected = true;
        }
    }
    (selected, declared)
}
