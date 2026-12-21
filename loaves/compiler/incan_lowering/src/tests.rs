//! Tests of the lowering, one module per file, most of them ported from the reference lowering's Incan test files.
//!
//! `test_parallel_ranges` and `test_runtime_layouts` live beside their modules (`parallel_ranges`, `runtime_calls`).

pub(super) mod bodies;
mod body_positions;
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
mod fallible_factories;
mod field_moves;
mod file_access;
mod frame_symbols;
mod indexed_field_reads;
mod input_access;
mod instance_products;
mod instance_requests;
mod method_refusals;
mod model_types;
mod module_statics;
mod native_trait_adoptions;
mod nested_carrier_conversions;
mod nominal_tables;
mod positioned_plan_modules;
mod record_plan_outputs;
mod record_positions;
mod rust_runtime_calls;
mod scalar_reads;
mod selected_body_lease;
mod static_field_reads;
pub(crate) mod test_rows;

/// The calls a stored dictionary's reads and writes declare: its entry copy, default and exclusive loan, its insertion
/// and empty owner, and the lookup by a literal key that lends the stored value.
pub(crate) fn dictionary_calls(
    ty: &incan_mir_plan_native::PlanType,
    span: &incan_mir_plan_native::SourceSpan,
) -> Result<Vec<incan_mir_plan_native::ExternalFunction>, String> {
    use crate::collections::{
        collection_arguments, collection_declaration, collection_insert_declaration, collection_reference,
        dictionary_method_signature, empty_collection_declaration,
    };
    use incan_mir_plan_native::PlanType;

    let arguments = collection_arguments(ty);
    let [key, value] = arguments.as_slice() else {
        return Err("a stored dictionary has a key and a value".into());
    };
    let shared = collection_reference(ty, false);
    let (operation, defaults, result) =
        dictionary_method_signature(ty, incan_lang::lang::surface::dict_methods::DictMethodId::Get, 3)?;
    let mut parameters = vec![shared.clone()];
    parameters.extend(defaults);
    let mut calls = vec![collection_declaration(ty, &operation, parameters, result, span)?];
    calls.extend(crate::static_storage::guarded_entry_declaration(ty, span)?);
    calls.push(collection_declaration(
        ty,
        "contains",
        vec![shared.clone(), key.clone()],
        PlanType::Bool,
        span,
    )?);
    calls.push(crate::element_borrows::mutable_dictionary_element_declaration(
        ty,
        key.clone(),
        value.clone(),
        span,
    )?);
    calls.push(collection_insert_declaration(ty, span)?);
    calls.push(empty_collection_declaration(ty, span)?);
    calls.push(crate::display_projections::dictionary_element_declaration(
        shared,
        key.clone(),
        PlanType::NativeStr,
        PlanType::StrRef,
        value.clone(),
        false,
        span,
    )?);
    Ok(calls)
}

/// Add the key formatters the declared lookups need, as a frame's own declaration does.
pub(crate) fn with_key_formatters(
    owner: &str,
    mut calls: Vec<incan_mir_plan_native::ExternalFunction>,
) -> Result<Vec<incan_mir_plan_native::ExternalFunction>, String> {
    crate::dictionary_key_text::declare_key_formatters(owner, &[], &[], &mut calls, &mut Vec::new())?;
    Ok(calls)
}

/// Issue a fixture frame's native calls at its entry site, through the same issuing route a synthetic owner's header
/// takes, from the compiler's own declarations of those calls.
pub(crate) fn issue_calls(builder: &mut crate::frame::Builder, calls: &[incan_mir_plan_native::ExternalFunction]) {
    builder.native_claims = Some(
        crate::operation_cursor::OperationCursor::from_header(calls).expect("a fixture's calls issue at its entry"),
    );
}
