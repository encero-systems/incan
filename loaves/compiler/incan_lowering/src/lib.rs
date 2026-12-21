//! The lowering from checked Body IR to native plans for the rustc driver.
//!
//! The driver hands every checked module of a unit, with its source provenance, to [`unit_plan`]. Lowering answers a
//! complete [`Plan`], a refusal naming the construct it cannot lower, or the runtime declarations it still needs; the
//! driver resolves those and resumes with [`resume_unit_plan`]. The answers are byte-identical to the reference
//! toolchain's on the golden corpus ([`corpus`]).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use incan_semantics_core::body_ir::{BodyIrModule, LinkedStaticAccessors, NativeUnionDeclaration};
use incan_semantics_core::{CanonicalSymbolId, CompilerNodeId};

pub mod corpus;
pub mod corpus_recording;
pub mod file_access;
pub mod reuse_proof;

pub use defaults::default_parameter_docs;

mod arithmetic_abi;
mod array_views;
mod assertions;
mod assignments;
mod async_;
mod attributes;
mod body_index;
mod body_positions;
mod builtin_calls;
mod builtin_methods;
mod builtins;
mod bytes_plan;
mod c_bridges;
mod call_arguments;
mod callable_adapters;
mod callable_calls;
mod callable_default_projection;
mod callable_item_declarations;
mod callable_methods;
mod callable_optionals;
mod callable_values;
mod calls;
mod carrier_operands;
mod carrier_reads;
mod checked_json;
mod checked_json_contracts;
mod checked_values;
mod class_inheritance;
mod classes;
mod closure_constructor;
mod closure_evaluator;
mod closure_lifting;
mod closures;
mod collections;
mod comparison_methods;
mod compiler_record_adapters;
mod computed_statics;
mod continuation_context;
mod decimal_plan;
mod declared_index_read;
mod declared_membership;
mod decls;
mod decorator_caches;
mod default_operation_scopes;
mod defaults;
mod derived_defaults;
mod derived_methods;
mod dictionary_key_text;
mod display_methods;
mod display_projections;
mod element_borrows;
mod element_places;
mod entry_frames;
mod enum_display;
mod enum_instances;
mod enum_values;
mod enumeration;
mod enums;
mod equality;
mod explicit_arguments;
mod fallible_factories;
mod fallible_methods;
mod foreign_calls;
mod formatting;
mod frame;
mod frame_argument_reads;
mod frame_async_calls;
mod frame_boundary_payloads;
mod frame_call_types;
mod frame_capture_inputs;
mod frame_carrier_methods;
mod frame_carrier_writes;
mod frame_clone_receiver;
mod frame_clone_uses;
mod frame_collection_methods;
mod frame_collection_uses;
mod frame_comparisons;
mod frame_cursor_access;
mod frame_float_methods;
mod frame_format_uses;
mod frame_generator_expressions;
mod frame_generator_members;
mod frame_generic_arguments;
mod frame_indexed_fields;
mod frame_instances;
mod frame_literal_spreads;
mod frame_membership;
mod frame_method_arguments;
mod frame_model_deserialize;
mod frame_native_operands;
mod frame_payload_reads;
mod frame_projected_aliases;
mod frame_races;
mod frame_resize;
mod frame_runtime;
mod frame_runtime_bindings;
mod frame_rust_items;
mod frame_sequence_builtins;
mod frame_sequence_reads;
mod frame_source_operands;
mod frame_static_access;
mod frame_static_collections;
mod frame_static_field_copies;
mod frame_static_methods;
mod frame_static_projection;
mod frame_static_writer;
mod frame_storage_inputs;
mod frame_text_reads;
mod frame_typed_runtime;
mod frozen_equality;
mod frozen_key_probes;
mod frozen_list_equality;
mod frozen_plan;
mod function_frames;
mod function_items;
mod generator_adapters;
mod generator_clauses;
mod generator_consumers;
mod generator_expressions;
mod generators;
mod generic_callable_defaults;
mod generic_callables;
mod generic_enums;
mod generic_layouts;
mod hashed_collections;
mod helper_sites;
mod instance_products;
mod iterator_methods;
mod json_builtins;
mod layout_types;
mod library_exports;
mod library_methods;
mod library_model_arguments;
mod list_iteration;
mod list_methods;
mod list_values;
mod lists;
mod loop_exits;
mod lowering;
mod marker_traits;
mod matches;
mod method_calls;
mod method_refusals;
mod model_construction;
mod model_lists;
mod model_values;
mod models;
mod module_initializers;
mod mutable_parameters;
mod namespace_executable;
mod native_arguments;
mod native_callables;
mod native_interface;
mod native_recipe_context;
mod native_traits;
mod native_type_identity;
mod open_callables;
mod open_method_calls;
mod open_trait_fields;
pub use open_callables::{OpenBinder, OpenDeclaration, OpenMethod, OpenSelf};
mod open_source_traits;
mod open_trait_adoptions;
mod open_trait_calls;
pub use open_source_traits::{
    OpenSourceBound, OpenSourceField, OpenSourceSlot, OpenSourceTrait, open_native_trait_path,
};
mod guarded_comparison_body;
mod newtype_constants;
mod newtype_hooks;
mod newtype_sums;
mod nominal_frames;
mod nominal_instances;
mod nominal_records;
mod numerics;
mod operand_borrows;
mod operation_cursor;
mod operation_recipes;
mod operators;
mod option_tests;
mod optional_text_equality;
mod options;
mod owned_lists;
mod owner_implementations;
mod pair_generators;
mod parallel_ranges;
mod partial_callables;
mod patterns;
mod plan_indices;
mod plan_modules;
mod plan_product_inputs;
mod primitive_traits;
mod producer_trace;
mod program_context;
mod program_entries;
mod program_refusals;
mod project;
mod provider_calls;
mod races;
mod ranges;
mod receipt_fields;
#[cfg(test)]
mod record_codec_parity;
mod record_plan_outputs;
pub use native_interface::{
    INTERFACE_COST, publish_whole_plan_record, publish_whole_plan_record_from, read_report_plan, resolve_report_plan,
};
mod record_positions;
mod redo_counts;
mod reflection;
mod reflection_carriers;
pub mod resident_products;
mod resize;
mod result_carriers;
mod result_combinators;
mod result_requirements;
mod runtime_arguments;
mod runtime_calls;
mod runtime_frames;
mod runtime_futures;
mod runtime_layouts;
mod runtime_requirements;
mod scalar_reads;
mod scalar_store;
mod sdk_generic_callables;
mod sequence_builtins;
mod shared_callables;
mod signature_lifetimes;
mod slice_inputs;
mod statements;
mod static_field_writer;
mod static_guards;
mod static_link_exports;
mod static_matches;
mod static_methods;
mod static_observations;
mod static_projection_forwarder;
mod static_projections;
mod static_sdk_forwarder;
mod static_storage;
mod stored_collection_abi;
mod stored_decimals;
mod stored_dispatch;
mod stored_members;
mod stored_model;
mod stored_operation;
mod stored_reconstruction;
mod stored_scalar;
mod stored_sequence;
mod stored_shapes;
mod stored_types;
mod stored_walking;
mod string_conversion;
mod string_conversion_contracts;
mod string_input;
mod strings;
mod symbols;
mod text_cursor;
mod text_ownership;
mod text_plan;
mod text_positions;
mod text_primitives;
mod trace_channel;
mod trait_links;
mod traits;
mod tuple_iterators;
mod tuples;
mod type_metadata;
mod type_parameters;
mod types;
mod unions;
mod validated_constructors;
mod validation_errors;
mod value_enum_methods;
mod value_enums;

pub use closure_constructor::ClosureConstructor;
pub use explicit_arguments::reference_contract;
pub use incan_mir_plan_native::{Plan, PlanType, SourceSpan};
pub use layout_types::context_free_type;
pub use lowering::{
    CheckedDeclarationAttempt, CheckedDeclarationContinuation, NativeFrameEffects, NativeRecipeExtent,
    OrdinaryDeclarationTables, OrdinaryFrameSignature, PreparedOrdinaryFrames, ReadyUnit, UnitAttempt,
    UnitContinuation, UnitPlanning,
};
pub use method_refusals::{LoafDiagnosticSite, LoafLoweringRefusal, LoafProducerSite};
pub use namespace_executable::{
    BodyExecution, CheckedExecutableIdentity, NamespaceBodyDemand, NamespaceExecutableSource, SpooledExecutables,
    UnitBodySpool, UnitBodySpoolInputs,
};
pub use nominal_frames::namespace_nominal_frames;
pub use nominal_records::{AuthoredProductInputs, PlanDependencySource, PlanFrameSource, RecordedLayouts};
pub use plan_modules::{AuthenticatedWholeAdmission, PlanAdmissions, PlanModuleSelection};
pub use plan_product_inputs::namespace_plan_frames;
pub use record_plan_outputs::{PublicationBodies, PublishedPlanAdmissions, read_native_definition_events};
pub use runtime_calls::runtime_package;
pub use runtime_requirements::{RefusalPlanning, RuntimeRequirement};
pub use trace_channel::emit as emit_engine_trace;

/// Why one of Lowering's entry points failed, with source provenance for refused Loaf uses.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LoweringError {
    /// The unit holds a construct or an input Lowering cannot lower. The text names it, and it is the refusal the
    /// golden corpus records for the call.
    #[error("{0}")]
    Refused(String),
    /// A Loaf's body or executable requirement refused at a checked use.
    #[error("{0}")]
    Loaf(Box<LoafLoweringRefusal>),
    /// A records request's plan outputs cannot be published beside its report.
    #[error("{0}")]
    Publication(String),
    /// The activation's staged module selection or compact module admissions cannot be read or do not authenticate.
    #[error("{0}")]
    Admission(String),
}

impl From<String> for LoweringError {
    /// Keep ordinary lowering messages unchanged across the typed planning boundary.
    fn from(reason: String) -> Self {
        Self::Refused(reason)
    }
}

impl From<&str> for LoweringError {
    /// Carry a literal refusal through the same planning boundary.
    fn from(reason: &str) -> Self {
        Self::Refused(reason.into())
    }
}

impl From<LoweringError> for String {
    /// Render a Lowering failure as the message a String-reporting driver stage carries.
    fn from(error: LoweringError) -> Self {
        error.to_string()
    }
}

/// Source provenance, collected tests and the unit's integer overflow policy, aligned with the module list.
#[derive(Clone, Debug, Default)]
pub struct SourceInputs {
    pub sources: Vec<String>,
    pub files: Vec<String>,
    pub tests: Vec<String>,
    pub package_versions: BTreeMap<String, String>,
    /// Ordinary integer operations follow the selected unit's profile; explicit helpers keep their own policies.
    pub overflow_checks: bool,
    /// Producer-owned checked inputs and consumed signatures; absence preserves ordinary lowering.
    pub scalar_products: Option<String>,
    pub scalar_bodies: Vec<(CompilerNodeId, String)>,
    /// Native crate names from the unit descriptor, including crates used through values alone.
    pub linked_native_crates: BTreeSet<String>,
    /// A selected Rust caller requires its defining Loaf's open native layouts.
    pub open_native_layouts: bool,
    /// Checked stable member names for the bodies that can carry a closed generic request.
    pub member_owners: Arc<BTreeMap<CanonicalSymbolId, String>>,
    /// Request-local producer evidence; absence keeps ordinary lowering and emits no report files.
    pub record_report: Option<String>,
    /// Native bindings selected by this Loaf's executable publication, shared across lowering attempts.
    pub linked_static_exports: Arc<BTreeMap<CanonicalSymbolId, LinkedStaticAccessors>>,
    /// Checked layout witnesses selected for this request. Dependencies without records use ordinary lowering.
    pub recorded_layouts: std::sync::Arc<RecordedLayouts>,
    /// Authenticated diagnostic facts from the dependency resolver.
    pub dependency_diagnostics: Arc<incan_semantics_core::executable_representation::ExecutableDiagnosticFacts>,
}

/// Borrow the current checked runtime delta without copying the entry module or its source into a retry.
pub struct RuntimeInputs<'a> {
    pub modules: &'a [BodyIrModule],
    pub sources: &'a [String],
    pub files: &'a [String],
    /// Ordered positions in the checked program. Replay already supplies the exact slice.
    pub selected: Option<&'a [usize]>,
    pub entry: usize,
    pub kind: &'a str,
    pub package_versions: &'a BTreeMap<String, String>,
    /// Current diagnostic facts for every reached dependency, including this runtime selection.
    pub dependency_diagnostics: &'a Arc<incan_semantics_core::executable_representation::ExecutableDiagnosticFacts>,
}

impl SourceInputs {
    /// Borrow the checked layout witnesses and linked static exports for one lowering attempt.
    fn unit<'a>(&'a self, entry: i64, kind: &'a str) -> lowering::UnitInputs<'a> {
        lowering::UnitInputs {
            sources: &self.sources,
            files: &self.files,
            entry,
            kind,
            tests: &self.tests,
            package_versions: &self.package_versions,
            overflow_checks: self.overflow_checks,
            scalar_products: self.scalar_products.clone(),
            scalar_bodies: &self.scalar_bodies,
            linked_native_crates: &self.linked_native_crates,
            member_owners: &self.member_owners,
            record_report: self.record_report.clone(),
            recorded_layouts: &self.recorded_layouts,
            dependency_diagnostics: &self.dependency_diagnostics,
        }
    }
}

/// Lower one checked program, library, or collected test unit and retain its settled admissions for publication.
pub fn unit_plan(
    modules: &[BodyIrModule],
    inputs: &SourceInputs,
    entry: i64,
    kind: &str,
    published: &mut Vec<NativeUnionDeclaration>,
    admissions: &mut PlanAdmissions,
) -> Result<UnitPlanning, LoweringError> {
    start_unit_plan(modules, inputs, entry, kind, admissions)?.finish(
        &inputs.tests,
        &inputs.linked_static_exports,
        published,
    )
}

/// Lower frames and resolve their demands before the driver releases checked modules and completes native layouts.
pub fn start_unit_plan(
    modules: &[BodyIrModule],
    inputs: &SourceInputs,
    entry: i64,
    kind: &str,
    admissions: &mut PlanAdmissions,
) -> Result<UnitAttempt, LoweringError> {
    lowering::start_unit_plan(modules, &inputs.unit(entry, kind), admissions)
}

/// Resume retained work against the exact runtime declarations the driver resolved.
pub fn resume_unit_plan(
    continuation: UnitContinuation,
    modules: &[BodyIrModule],
    inputs: &SourceInputs,
    entry: i64,
    kind: &str,
    published: &mut Vec<NativeUnionDeclaration>,
) -> Result<UnitPlanning, LoweringError> {
    let entry = lowering::checked_entry(modules, entry)?;
    if inputs.sources.len() != modules.len() || inputs.files.len() != modules.len() {
        return Err("invalid Body IR project source provenance".into());
    }
    resume_selected_runtime_plan(
        continuation,
        &RuntimeInputs {
            modules,
            sources: &inputs.sources,
            files: &inputs.files,
            selected: None,
            entry,
            kind,
            package_versions: &inputs.package_versions,
            dependency_diagnostics: &inputs.dependency_diagnostics,
        },
        &mut PlanAdmissions::default(),
    )?
    .finish(&inputs.tests, &inputs.linked_static_exports, published)
}

/// Validate the ordinary retry selection and resume its preserved frames over borrowed checked modules.
pub fn resume_selected_runtime_plan(
    continuation: UnitContinuation,
    inputs: &RuntimeInputs<'_>,
    admissions: &mut PlanAdmissions,
) -> Result<UnitAttempt, LoweringError> {
    lowering::resume_runtime_selection(continuation, inputs, true, admissions)
}

/// Complete a recorded runtime batch within the current request's lowering attempt. The driver authenticated
/// the batch against the current Loaf closure and confirmed it was exactly the selection of the ordinary frames.
pub fn complete_recorded_runtime_plan(
    continuation: UnitContinuation,
    inputs: &RuntimeInputs<'_>,
    admissions: &mut PlanAdmissions,
) -> Result<UnitAttempt, LoweringError> {
    lowering::resume_runtime_selection(continuation, inputs, false, admissions)
}

/// Collect every body's first refusal, or all of one selected body's, for the refusal census.
pub fn program_refusals(
    modules: &[BodyIrModule],
    inputs: &SourceInputs,
    entry: i64,
    progress: bool,
    selection: &str,
    kind: &str,
) -> RefusalPlanning {
    let census = program_refusals::CensusInputs {
        sources: &inputs.sources,
        files: &inputs.files,
        entry,
        progress,
        selection,
        kind,
        package_versions: &inputs.package_versions,
        overflow_checks: inputs.overflow_checks,
        dependency_diagnostics: &inputs.dependency_diagnostics,
    };
    program_refusals::program_refusals(modules, &census)
}

/// The runtime layouts a unit needs installed before its first lowering attempt.
pub fn layout_runtime_requirements(modules: &[BodyIrModule], file: String) -> Vec<RuntimeRequirement> {
    runtime_calls::layout_runtime_requirements(modules, &file)
}

/// Whether a closure capture of this carrier is an owned snapshot the environment moves in and clones per call.
pub fn owned_capture(ty: PlanType) -> bool {
    closures::owned_capture(&ty)
}

/// Whether a closure capture retains a writable reference that each invocation must reborrow.
pub fn exclusive_capture(ty: &PlanType) -> bool {
    closures::exclusive_capture(ty)
}

/// Publish a records request's whole-program plan functions under their keyed products, its entry binding and its
/// native interface, for Bakery admission. The admissions are those lowering settled in the same request.
pub fn publish_plan_records(
    plan: &Plan,
    products: &str,
    report: &str,
    admissions: &PlanAdmissions,
) -> Result<PublishedPlanAdmissions, LoweringError> {
    record_plan_outputs::publish_plan_records(plan, products, report, admissions).map_err(LoweringError::Publication)
}

/// Commit native records in declaration order from an indexed body source and its executable-free unit tables.
pub fn publish_plan_records_from(
    tables: &Plan,
    bodies: &(impl PublicationBodies + ?Sized),
    products: &str,
    report: &str,
    admissions: &PlanAdmissions,
) -> Result<PublishedPlanAdmissions, LoweringError> {
    if !tables.functions.is_empty() {
        return Err(LoweringError::Publication(
            "native publication tables contain executable products".into(),
        ));
    }
    record_plan_outputs::publish_records_from_bodies(tables, bodies, products, report, admissions, None)
        .map_err(LoweringError::Publication)
}

/// Read all exact compact admissions the current activation staged under `products`, in canonical module-name order,
/// each authenticated against the independently accepted `selection`.
pub fn read_plan_module_admissions(
    products: &std::path::Path,
    selection: Option<&PlanModuleSelection>,
) -> Result<Vec<AuthenticatedWholeAdmission>, LoweringError> {
    plan_modules::read_plan_module_admissions(products, selection).map_err(LoweringError::Admission)
}

/// Authenticate the exact emitted notes against the accepted selection, using no backing page payloads.
/// A caller selects this when it already holds the lowering process's authenticated definitions.
pub fn read_plan_module_admission_notes(
    products: &std::path::Path,
    selection: Option<&PlanModuleSelection>,
) -> Result<Vec<AuthenticatedWholeAdmission>, LoweringError> {
    plan_modules::read_plan_module_admission_notes(products, selection).map_err(LoweringError::Admission)
}

/// Whether a plan type is an ordinary or sized numeric carrier, shared with native owned-result validation.
pub fn numeric_carrier(ty: &PlanType) -> bool {
    numerics::numeric_carrier(ty)
}

/// Whether a runtime call keys a process-wide cell by unit and slot, so the native adapter supplies its unit operand.
pub fn is_unit_keyed_runtime_call(path: &str) -> bool {
    computed_statics::is_unit_keyed_runtime_call(path)
}

#[cfg(test)]
mod tests;
