//! Exact native invocation adapters. Incan owns the complete declared record schema and bounded codec.
//!
//! Capture copies borrowed text once into the owning boundary models and moves admitted facts back on restore.
//! Executable products retain unit-local nominal slots, native paths, invocation attributes and coroutine state.
//! Capture patterns name every source field so additions require an explicit transport decision.

use crate::body::{Callee, Parameter};
use crate::plan::{GenericLoan, NativeAttribute, OpenOwner, OpenParameter};
use crate::types::{PlanType, SourceSpan};

mod calls;
mod declarations;
mod pooled_callees;
mod shapes;
mod staged_products;
mod values;
pub use declarations::{capture_native_function_with_callees, restore_native_function_with_callees};
pub use pooled_callees::{
    capture_native_shape_authority, capture_native_shape_callee, restore_native_shape_authority,
    restore_native_shape_callee,
};

#[cfg(test)]
pub(crate) use staged_products::staged_dictionary_preparations;

pub use staged_products::{
    decode_staged_native_product, decode_staged_native_product_view, decode_staged_retained_frame,
    encode_staged_native_product, encode_staged_retained_frame, staged_native_product_schema,
};

pub use calls::{
    capture_native_basic_block, capture_native_callee, capture_native_callee_kind, capture_native_foreign_function,
    capture_native_terminator, capture_native_terminator_kind, capture_native_unwind, restore_native_basic_block,
    restore_native_callee, restore_native_callee_kind, restore_native_foreign_function, restore_native_terminator,
    restore_native_terminator_kind, restore_native_unwind,
};
pub use declarations::{
    capture_native_attribute_argument, capture_native_attribute_value, capture_native_external_function,
    capture_native_external_loan_contract, capture_native_function, capture_native_generic_layout_type,
    capture_native_generic_loan, capture_native_native_attribute, capture_native_open_bound,
    capture_native_open_forwarder, capture_native_open_owner, capture_native_open_parameter,
    restore_native_attribute_argument, restore_native_attribute_value, restore_native_external_function,
    restore_native_external_loan_contract, restore_native_function, restore_native_generic_layout_type,
    restore_native_generic_loan, restore_native_native_attribute, restore_native_open_bound,
    restore_native_open_forwarder, restore_native_open_owner, restore_native_open_parameter,
};
pub use shapes::{
    capture_native_field_lifecycle, capture_native_field_metadata, capture_native_shape_declaration,
    capture_native_shape_variant, capture_native_stored_shape, restore_native_field_lifecycle,
    restore_native_field_metadata, restore_native_shape_declaration, restore_native_shape_variant,
    restore_native_stored_shape,
};
pub use values::{
    capture_native_binary_op, capture_native_constant, capture_native_field_projection, capture_native_frozen_value,
    capture_native_local, capture_native_operand, capture_native_operand_kind, capture_native_parameter,
    capture_native_place, capture_native_projection, capture_native_rvalue, capture_native_rvalue_kind,
    capture_native_source_span, capture_native_statement, capture_native_statement_kind, capture_native_unary_op,
    restore_native_binary_op, restore_native_constant, restore_native_field_projection, restore_native_frozen_value,
    restore_native_local, restore_native_operand, restore_native_operand_kind, restore_native_parameter,
    restore_native_place, restore_native_projection, restore_native_rvalue, restore_native_rvalue_kind,
    restore_native_source_span, restore_native_statement, restore_native_statement_kind, restore_native_unary_op,
};

/// The exact native declaration borrowed from the driver's authority. No body or local-layout data is present.
pub struct NativeCallableFacts<'a> {
    /// Checked emitted name.
    pub name: &'a str,
    /// Ordered native parameter carriers and their source positions.
    pub parameters: &'a [Parameter],
    /// Exact result carrier.
    pub return_type: &'a PlanType,
    /// Whether rustc owns the async constructor.
    pub is_async: bool,
    /// Checked authored location.
    pub span: &'a SourceSpan,
    /// Exact boxed future target.
    pub future_callee: &'a Option<Callee>,
    /// Exact injected environment callback.
    pub injected_call: &'a Option<Callee>,
    /// Rust items demanded by the declaration.
    pub rust_items: &'a [String],
    /// Invocation native macro attributes.
    pub attributes: &'a [NativeAttribute],
    /// Ordered reference binders.
    pub signature_lifetimes: &'a [Vec<String>],
    /// Native type provenance.
    pub generic_loans: &'a [GenericLoan],
    /// Input retaining the result loan, or -1.
    pub retained_result_source: i64,
    /// Exact open callable binders.
    pub open_parameters: &'a [OpenParameter],
    /// Exact inherent owner.
    pub open_owner: &'a Option<OpenOwner>,
    /// Independently checked return/first-input storage slots.
    pub leading_slots: [&'a Option<PlanType>; 2],
    /// Declared native uses, kept independently of any executable body.
    pub native_effects: &'a [Callee],
}

/// The admitted native declaration; every value moves once into the driver's existing header owner.
pub struct NativeCallableRecord {
    /// Checked emitted name.
    pub name: String,
    /// Ordered native parameter carriers and their source positions.
    pub parameters: Vec<Parameter>,
    /// Exact result carrier.
    pub return_type: PlanType,
    /// Whether rustc owns the async constructor.
    pub is_async: bool,
    /// Checked authored location.
    pub span: SourceSpan,
    /// Exact boxed future target.
    pub future_callee: Option<Callee>,
    /// Exact injected environment callback.
    pub injected_call: Option<Callee>,
    /// Rust items demanded by the declaration.
    pub rust_items: Vec<String>,
    /// Invocation native macro attributes.
    pub attributes: Vec<NativeAttribute>,
    /// Ordered reference binders.
    pub signature_lifetimes: Vec<Vec<String>>,
    /// Native type provenance.
    pub generic_loans: Vec<GenericLoan>,
    /// Input retaining the result loan, or -1.
    pub retained_result_source: i64,
    /// Exact open callable binders.
    pub open_parameters: Vec<OpenParameter>,
    /// Exact inherent owner.
    pub open_owner: Option<OpenOwner>,
    /// Independently checked return/first-input storage slots.
    pub leading_slots: [Option<PlanType>; 2],
    /// Declared native uses, kept independently of any executable body.
    pub native_effects: Vec<Callee>,
}

/// Capture declaration authority without inspecting body or local-layout records.
pub fn capture_native_callable(
    value: NativeCallableFacts<'_>,
) -> Result<internal_models::NativeCallableRecord, String> {
    capture_native_callable_with_callees(value, &mut capture_native_callee)
}

/// Transfer complete callable authority while its owning file resolves every shape-bearing callee.
pub fn capture_native_callable_with_callees(
    value: NativeCallableFacts<'_>,
    callees: &mut impl FnMut(&Callee) -> Result<internal_models::NativeCallee, String>,
) -> Result<internal_models::NativeCallableRecord, String> {
    let NativeCallableFacts {
        name,
        parameters,
        return_type,
        is_async,
        span,
        future_callee,
        injected_call,
        rust_items,
        attributes,
        signature_lifetimes,
        generic_loans,
        retained_result_source,
        open_parameters,
        open_owner,
        leading_slots,
        native_effects,
    } = value;
    Ok(internal_models::NativeCallableRecord {
        name: name.to_owned(),
        parameters: parameters
            .iter()
            .map(capture_native_parameter)
            .collect::<Result<_, _>>()?,
        return_type: crate::capture_native_type(return_type)?,
        is_async,
        span: capture_native_source_span(span)?,
        future_callee: future_callee.as_ref().map(&mut *callees).transpose()?,
        injected_call: injected_call.as_ref().map(&mut *callees).transpose()?,
        rust_items: rust_items.to_vec(),
        attributes: attributes
            .iter()
            .map(capture_native_native_attribute)
            .collect::<Result<_, _>>()?,
        signature_lifetimes: signature_lifetimes.to_vec(),
        generic_loans: generic_loans
            .iter()
            .map(capture_native_generic_loan)
            .collect::<Result<_, _>>()?,
        retained_result_source,
        open_parameters: open_parameters
            .iter()
            .map(capture_native_open_parameter)
            .collect::<Result<_, _>>()?,
        open_owner: open_owner.as_ref().map(capture_native_open_owner).transpose()?,
        leading_slots: (
            leading_slots[0].as_ref().map(crate::capture_native_type).transpose()?,
            leading_slots[1].as_ref().map(crate::capture_native_type).transpose()?,
        ),
        native_effects: native_effects.iter().map(&mut *callees).collect::<Result<_, _>>()?,
    })
}

/// Move an admitted complete declaration into its native authority owner, sharing its source file handles.
pub fn restore_native_callable(value: internal_models::NativeCallableRecord) -> Result<NativeCallableRecord, String> {
    restore_native_callable_with_callees(value, &mut restore_native_callee)
}

/// Transfer complete callable authority while its owning file resolves every shape-bearing callee.
pub fn restore_native_callable_with_callees(
    value: internal_models::NativeCallableRecord,
    callees: &mut impl FnMut(internal_models::NativeCallee) -> Result<Callee, String>,
) -> Result<NativeCallableRecord, String> {
    crate::span_file::with_decoded_span_files(|| {
        Ok(NativeCallableRecord {
            name: value.name,
            parameters: value
                .parameters
                .into_iter()
                .map(restore_native_parameter)
                .collect::<Result<_, _>>()?,
            return_type: crate::restore_native_type(value.return_type)?,
            is_async: value.is_async,
            span: restore_native_source_span(value.span)?,
            future_callee: value.future_callee.map(&mut *callees).transpose()?,
            injected_call: value.injected_call.map(&mut *callees).transpose()?,
            rust_items: value.rust_items,
            attributes: value
                .attributes
                .into_iter()
                .map(restore_native_native_attribute)
                .collect::<Result<_, _>>()?,
            signature_lifetimes: value.signature_lifetimes,
            generic_loans: value
                .generic_loans
                .into_iter()
                .map(restore_native_generic_loan)
                .collect::<Result<_, _>>()?,
            retained_result_source: value.retained_result_source,
            open_parameters: value
                .open_parameters
                .into_iter()
                .map(restore_native_open_parameter)
                .collect::<Result<_, _>>()?,
            open_owner: value.open_owner.map(restore_native_open_owner).transpose()?,
            leading_slots: [
                value.leading_slots.0.map(crate::restore_native_type).transpose()?,
                value.leading_slots.1.map(crate::restore_native_type).transpose()?,
            ],
            native_effects: value
                .native_effects
                .into_iter()
                .map(&mut *callees)
                .collect::<Result<_, _>>()?,
        })
    })
}
