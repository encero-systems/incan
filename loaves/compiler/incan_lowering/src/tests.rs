//! Tests of the lowering, one module per file, most of them ported from the reference lowering's Incan test files.
//!
//! `test_parallel_ranges` and `test_runtime_layouts` live beside their modules (`parallel_ranges`, `runtime_calls`).

pub(super) mod bodies;
mod body_positions;
mod borrowed_callable_layouts;
mod bytes_joins;
mod callable_input_transfers;
mod captured_references;
mod carrier_identities;
mod cleanup_chains;
mod compiler_record_adapters;
mod consumed_carriers;
mod corpus_recording;
mod declared_storage_reads;
mod entry_errors;
mod enum_layouts;
mod explicit_arguments;
mod explicit_input_storage;
mod external_function_items;
mod fallible_factories;
mod field_moves;
mod file_access;
mod frame_symbols;
mod indexed_field_reads;
mod input_access;
mod instance_products;
mod instance_requests;
mod library_enum_display;
mod library_enum_keys;
mod list_spreads;
mod method_refusals;
mod model_types;
mod module_statics;
mod native_trait_adoptions;
mod nested_carrier_conversions;
mod nominal_tables;
mod open_clones;
mod positioned_plan_modules;
mod range_values;
mod record_plan_outputs;
mod record_positions;
mod rust_runtime_calls;
mod scalar_reads;
mod selected_body_lease;
mod static_field_reads;
pub(crate) mod test_rows;
mod value_enum_tags;
