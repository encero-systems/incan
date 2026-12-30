//! The compiler's shared record contracts, one module per contract; none names Oven, a worker or a native compiler
//! object.
//!
//! `records` reads keyed compiler facts through one revision-bound scope, `record_service` is the producer interface
//! and `checker_records` the canonical checker record codec. Each module keeps the name and public items of the
//! reference Incan module of the same name; the root re-exports the reference facade.

pub mod activation_envelopes;
pub mod body_ir_declarations;
pub mod body_ir_values;
pub mod call_artifact_codecs;
pub mod callable_schema;
pub mod checked_body_counts;
pub mod checked_types;
pub mod checker_field_grammar;
pub mod checker_publication;
pub mod checker_record_models;
pub mod checker_record_rust_calls;
/// Typed Crumb transport of checker fields inside existing serialized envelopes.
pub mod checker_record_transport;
pub mod checker_record_types;
pub mod checker_records;
pub mod compiled_body_rows;
pub mod compiler_contributors;
pub mod compiler_export;
pub mod compiler_records;
pub mod crumb_rows;
mod encoded_descriptions;
pub mod executable_item_pack;
pub mod graph_crumb_fields;
mod hex_text;
mod incan_debug;
mod input_fields;
pub mod library_authored_inputs;
pub mod library_checked_signature;
/// Typed published contract metadata and its selected registry field.
pub mod library_contract_record;
pub mod library_declaration_cells;
pub mod library_declaration_index;
pub mod library_declaration_rows;
pub mod library_documentation;
pub mod library_executable_facts;
pub mod library_fact_archive;
pub mod library_fact_families;
pub mod library_fact_values;
/// Typed install authority and checked declarations for a Loaf.
pub mod library_install_record;
pub mod library_metadata;
pub mod library_name_facts;
/// Typed storage for independently selected public Loaf namespaces.
pub mod library_namespace_facts;
/// Archive selectors for independently typed native supplements.
pub(crate) mod library_native_archive;
/// Typed native source bindings selected through Rust aliases.
pub mod library_native_binding;
/// Typed native value types in independently selected Rust constants and statics.
pub mod library_native_constant;
/// Typed native callable fields in an independently selected Rust declaration.
pub mod library_native_function;
/// Declared native type-name routes, independent of declaration signatures.
pub mod library_native_item;
/// Typed Rust macro forms and their independently observed expansion evidence.
pub mod library_native_macro_signature;
/// Defining native identities and the public routes used to display them.
pub mod library_native_names;
/// Declared native declaration routes and alias facts.
pub mod library_native_paths;
/// Declared native storage fields and their referenced declaration keys.
pub mod library_native_storage;
/// Typed Rust trait signatures and their implementation references.
pub mod library_native_trait;
/// Typed nominal native signatures and their layout and structural evidence.
pub mod library_native_type;
mod library_record_admission;
/// Checked roots using the same callable, type and member descriptions as scoped publications.
pub mod library_root_signature;
pub mod library_runtime_facts;
pub mod library_signature_positions;
mod library_signature_wire;
pub mod library_trait_implementation;
/// Typed storage for independently selected Loaf module type scopes.
pub mod library_type_scope;
mod library_typed_row;
/// Typed vocabulary registration and provider grammar records.
pub mod library_vocabulary_facts;
/// An independently selected checked Incan signature from the namespace declaration model.
mod property_signature_projection;
/// One status observation of a file, for compiler crates that reach the standard library only through this crate.
pub use internal_models_bindings::FileStatus;
pub use internal_models_bindings::render_compiler_facts;
pub mod lowered_inputs;
/// The call form into Incan-lowered functions, for hand-written Rust that reaches the kernel through this crate.
pub use incan_semantics_core::{check_lowered_calls, incan_call};
pub mod manifest_cache;
pub mod namespace_headers;
pub mod namespace_layout_records;
pub mod namespace_loaf_interfaces;
pub mod namespace_nominal_records;
pub mod namespace_order;
pub mod namespace_proof;
pub mod namespace_publication;
pub mod namespace_references;
pub mod namespace_rows;
pub mod namespace_schema;
pub mod overload_members;
pub mod plan_wire_rows;
mod published_defaults;
pub mod read_receipts;
pub mod record_lengths;
pub mod record_scope;
pub mod record_service;
pub mod runtime_requirement_rows;
pub mod rust_fact_sets;
/// The finalizer's directory of native scalar definition events.
pub mod scalar_definition_roster;
pub mod selection_bindings;
pub mod settled_call_reads;
pub mod shared_signature_extents;
pub mod signature_documentation_records;
pub mod signature_reflection_records;
pub mod source_position_records;
pub mod source_value_records;
pub mod store_record_source;
pub mod stored_read_receipts;
pub mod toolchain_search;
pub mod unit_document;
pub mod vocabulary_replies;

/// The public read boundary over `record_scope`.
pub mod records {
    pub use crate::record_scope::{
        AbsentFact, DeletedFact, MemberFact, MemberSelection, PayloadSelection, PreparationEvidence, READ_SCHEMA,
        ReadCounters, ReadFault, ReadReceipt, ReadScope, ReadWitness, RecordKey, RecordRead, RecordReads,
        RecordRequest, RecordSelection, RecordSource, RevisionEvidence, SelectedFact,
    };
    pub use crate::store_record_source::{StoreRecordSource, encode_record_key, selected_record_bytes};
}

// Generated by run1/tools/root_exports.rb: every reference public name, from the module that defines it.
pub use activation_envelopes::{
    DEMAND_FAMILY, DEMAND_SCHEMA, PREPARED_FAMILY, PREPARED_SCHEMA, WORK_FAMILY, WORK_SCHEMA, decode_demand_page,
    decode_prepared_inputs, decode_ready_work, encode_demand_page, encode_prepared_inputs, encode_ready_work,
    envelope_key, stage_name,
};
pub use body_ir_declarations::{
    BODY_IR_ADAPTER_GENERATION, BODY_IR_ADAPTER_PROFILE, BODY_IR_ADAPTER_REMOVAL_GATE, BODY_IR_ADAPTER_SOURCE,
    CompilerBody, CompilerBodyCoverage, CompilerBodyIrModule, CompilerDeclarationSet, CompilerLoafCallable,
    CompilerNominalDeclaration, CompilerTraitAdoption, CompilerValidatedConstructor, ImplementedTrait,
    NamedTypeIdentity, TraitDefaultInstantiation, TraitFieldWitness, TraitTypeArgument, covered_body_count,
    invalidate_owned_callable_fields, valid_compiler_body, valid_invocation_view, valid_loaf_callable,
    valid_nominal_declaration, valid_optional_body, valid_published_expanded_body,
};
pub use body_ir_values::{CompilerBlock, CompilerCallee, CompilerRvalue, CompilerStatement, CompilerStatementKind};
pub use call_artifact_codecs::{CallArtifactCodec, OperatorKind, call_artifact_codec};
pub use callable_schema::{CALLABLE_PRODUCT, callable_descriptions};
pub use checked_body_counts::{CheckedBodyCounts, decode_checked_body_counts, encode_checked_body_counts};
pub use checked_types::{
    CheckedCallableParam, CheckedCallableParamKind, CheckedInputAccess, CheckedNumericType, CheckedPrimitiveType,
    CheckedRuntimeBuiltin, CheckedType, valid_checked_type,
};
pub use checker_field_grammar::{allocated_scope_index, decimal, full_digest, validate_field};
pub use checker_publication::{
    CheckerRecordCounts, checker_report_suffix, decode_checker_counts, encode_checker_counts,
};
pub use checker_record_models::{
    AdmittedCheckerRecord, AdmittedCheckerRecords, CanonicalField, CheckedFamily, CheckedHeldStore,
    CheckedNativeCallback, CheckedNativeLayout, CheckedRecord, CheckedReflection, CheckerFields, CodecFault,
    CompiledBodyDependencyRead, CompiledBodyFallback, CompiledBodyOutputs, CompiledBodyValue, CompiledNamespaceValue,
    GraphBodyFields, GraphBodyValue, GraphNamespaceValue, GraphNamespaceView, NativeLayoutKind, SettledCallContract,
    SettledCallRead,
};
pub use checker_record_rust_calls::rust_artifact_end;
pub use checker_record_types::{canonical_decimal, checked_type_end, parameters_end};
pub use checker_records::{
    CHECKER_PROFILE, CHECKER_SCHEMA, admitted_fields, admitted_reflections, admitted_root, callable_checker_fields,
    checker_fields, content_digest, decode_graph_body_page, decode_graph_body_values, decode_graph_checking_inputs,
    decode_graph_namespace_value, decode_graph_namespace_view, decode_owned_namespace_view, decode_owned_record,
    decode_record, decoded_checker_fields, encode_graph_body_values, encode_graph_checking_pair,
    encode_graph_namespace_value, encode_record, from_checker_fields, from_native_fields, from_native_final_fields,
    from_native_local_fields, graph_body_checker_fields, graph_body_input, record_root, semantic_digest,
    validate_package_roots,
};
pub use compiled_body_rows::{CompiledBodyOutput, decode_compiled_body_row, encode_compiled_body_rows};
pub use compiler_contributors::{CompilerContributors, decode_compiler_contributors, encode_compiler_contributors};
pub use compiler_export::{CompilerExportMember, decode_compiler_export, encode_compiler_export};
pub use compiler_records::{
    CanonicalSymbolId, DeclarationKind, DeclarationSignature, HirSourceSpan, IDENTITY_ADAPTER_GENERATION,
    IDENTITY_ADAPTER_PROFILE, IDENTITY_ADAPTER_REMOVAL_GATE, IDENTITY_ADAPTER_SOURCE, PackageIdentity,
    PlanSourceSpanRecord, RUNTIME_INSTANCE_IDENTITY, StableDeclarationComponent, StableDeclarationId,
    StableDeclarationLocation, SymbolNamespace, SymbolOrigin, valid_canonical_symbol_id, valid_hir_source_span,
    valid_stable_declaration_id,
};
pub use crumb_rows::{
    ModelField, admit_rows, admit_rows_view, decode_rows, description_field, encode_rows, field_value,
    model_description, operation_budget, required_value,
};
pub use executable_item_pack::{encode_executable_item_pack, executable_item_bytes, split_executable_item_pack};
pub use graph_crumb_fields::{
    GRAPH_OPERATION_ELEMENTS, KEY_TYPE, REQUEST_TYPE, admit_graph_row, decode_graph_field, decode_graph_row,
    encode_graph_row, graph_read_budget, integer, items, items_value, key_value, number, number_value, read_key,
    read_request, request_value, text, text_value, tuple_items, tuple_items_value,
};
pub use internal_models_bindings::MappedView;
pub use manifest_cache::{
    ManifestCacheValue, ManifestInventory, decode_manifest_cache, decode_manifest_inventory, encode_manifest_identity,
    encode_manifest_inventory, encode_manifest_inventory_cache,
};
pub use namespace_headers::{
    NamespaceHeaderValue, decode_namespace_header, encode_namespace_header, namespace_admission_records,
    namespace_header_of,
};
pub use namespace_loaf_interfaces::{
    LoafInterfaceRead, NAMESPACE_LOAF_INTERFACES_MODEL, decode_namespace_loaf_interfaces,
    encode_namespace_loaf_interfaces, keyed_namespace_page, namespace_loaf_interfaces_page,
};
pub use namespace_order::{
    CHECKING_BASIS, IMPORT_ORDER_FILE, LIBRARY_OWNER_OUTPUT_SUFFIX, NamespaceOrder, certified_namespace_order,
    checking_basis_key, checking_completion_receipt, decode_namespace_order, encode_checking_basis,
    encode_checking_completion, encode_import_closures, ranked_output_suffix, read_checking_basis,
    read_import_closures,
};
pub use namespace_proof::{
    encode_namespace_proof, namespace_proof_identity, namespace_proof_output_suffix, read_namespace_proof,
};
pub use namespace_references::{
    NAMESPACE_IDENTITY_PROFILE, NAMESPACE_INTERFACE_FAMILY, NamespaceReference, decode_namespace_references,
    encode_namespace_references, namespace_header_key, namespace_header_reference_filename, namespace_interface_key,
    namespace_interface_reference_filename, namespace_key, namespace_layout_candidate_filename, namespace_layout_key,
    namespace_layout_output_directory, namespace_layout_reference_filename, namespace_reference_filename,
};
pub use namespace_rows::{
    NamespaceAtom, NamespaceEntry, NamespaceField, NamespaceIdentity, NamespacePublication, PreparedNamespaceReader,
    checked_projection_fields, decode_callable_inventory, decode_checked_projection, decode_checked_projection_view,
    decode_namespace_interface, decode_prepared_checked_item, decode_prepared_checked_projection,
    decode_prepared_namespace, decode_prepared_namespace_view, encode_callable_inventory, encode_checked_projection,
    encode_namespace_interface, identify_prepared_namespace, identify_prepared_namespace_view, namespace_identity,
    prepare_namespace_reader, publish_namespace_interface,
};
pub use namespace_schema::{
    CanonicalLayoutSelectors, NAMESPACE_MODULE_NAME, NAMESPACE_MODULE_PATH, NAMESPACE_SCHEMA,
    canonical_layout_selectors, canonical_symbol_descriptions, executable_type_descriptions, namespace_descriptions,
    namespace_field_is_canonical, namespace_root, namespace_storage_descriptions,
};
pub use overload_members::{
    LOOKUP_FILE, MethodLookup, MethodReads, OVERLOAD_MEMBERS, contract_output_suffix, coordinate_output_suffix,
    encode_method_lookups, encode_method_members, method_lookup_suffix, method_member_request, read_method_lookups,
    read_method_members, scope_output_suffix,
};
pub use plan_wire_rows::{
    PreparedWireReader, admit_wire, enum_schema, read_wire, variant_schema, wire_field, write_wire,
};
pub use read_receipts::{RECEIPT_SCHEMA, decode_read_receipt, decode_read_receipt_view, encode_read_receipt};
pub use record_scope::{
    AbsentFact, DEFAULT_READ_BYTES, DeletedFact, MAX_CHECKER_ROW_BYTES, MemberFact, MemberSelection, PayloadSelection,
    PreparationEvidence, READ_SCHEMA, ReadCounters, ReadFault, ReadReceipt, ReadScope, ReadWitness, RecordKey,
    RecordRead, RecordReads, RecordRequest, RecordSelection, RecordSource, RevisionEvidence, SelectedFact,
    checked_row_family, checked_row_request, valid_key, valid_request,
};
pub use record_service::{
    CompilerFault, CompilerFaultKind, CompilerRecordService, DemandPage, Evaluation, InputSnapshot, NeedPrerequisite,
    Preparation, PreparedInputs, Produced, ProducerCounters, ProducerProfile, ProducerRank, ProducerStage,
    RECORD_SERVICE_SCHEMA, RankCertificate, ReadyWork, RecordRoot, SemanticRefusal, ValueReference, prepared_reader,
};
pub use rust_fact_sets::RUST_FACT_SET_LAYOUT;
pub use selection_bindings::{encode_binding, read_binding};
pub use settled_call_reads::{call_read_values, decode_owner_call_reads, decoded_call_reads, encode_owner_call_reads};
pub use source_value_records::{
    SOURCE_PROFILE, encode_documentation, encode_source_text, read_documentation, source_value,
};
pub use store_record_source::{StoreRecordSource, encode_record_key, selected_record_bytes};
pub use toolchain_search::{decode_search_paths, encode_search_paths};
pub use unit_document::{
    UnitAccessRecord, UnitCapabilityRecord, UnitCloveConfigurationRecord, UnitCloveRecord, UnitCoverageRecord,
    UnitLoafRecord, UnitNativeCrateRecord, UnitRecord, UnitRustRefusalRecord, UnitTargetRecord, decode_unit_document,
    encode_unit_document, read_unit_document_bytes, read_unit_document_text, unit_document_text, unit_schema,
};

#[cfg(test)]
mod module_size_tests;
#[cfg(test)]
mod namespace_header_tests;
#[cfg(test)]
mod namespace_package_path_tests;
#[cfg(test)]
mod ported_tests;
#[cfg(test)]
mod surface_tests;

#[cfg(test)]
mod tests {
    /// Callers importing the concrete store source can read through it with no trait import.
    #[test]
    fn concrete_store_source_exposes_read() {
        use super::{ReadScope, RecordRead, RecordRequest, StoreRecordSource};

        let _: fn(&StoreRecordSource, &ReadScope, &RecordRequest) -> RecordRead = StoreRecordSource::read;
    }
}

/// Observed library bodies that authorize native consumer reuse.
pub mod native_body_reads;
