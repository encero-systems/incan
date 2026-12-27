//! The native runtime every compiled Incan program links.
//!
//! Lowering names each operation by its public path, `incan_native_runtime::<name>`, and the rustc driver verifies the
//! plan's declared signature against this crate's metadata before building a call. A non-generic operation therefore
//! takes exactly the arguments its call sites declare; a generic one keeps the type-parameter order of its checked
//! source declaration, so a plan's explicit type arguments close it unchanged.

#![deny(unsafe_code)]

mod async_;
#[cfg(test)]
mod behavior_tests;
mod builtins;
#[cfg(test)]
mod call_site_signatures;
mod carriers;
mod checked_json;
mod collections;
mod decimals;
mod dict_entries;
mod diverging_errors;
mod frozen_collections;
mod frozen_text;
#[cfg(test)]
mod generator_callback_value_tests;
mod generator_callback_values;
mod generators;
mod generic_decorators;
mod initialization_claims;
mod integer_entries;
mod integer_helpers;
mod linked_entries;
mod list_views;
#[cfg(test)]
mod list_views_tests;
mod lists;
mod loop_views;
mod model_values;
mod newtype_hooks;
mod numeric_builtins;
mod numerics;
mod panic_hook;
mod pattern_assertions;
mod race;
mod raises_assertions;
mod seed_calls;
mod static_collections;
mod static_generators;
mod static_loans;
pub use static_generators::{
    static_dict_copied, static_dict_items, static_enumerate_items, static_list_copied, static_list_items,
    static_set_copied, static_set_items, static_slice_copied, static_slice_items, static_sorted_copied,
    static_sorted_items, static_text_items, static_values_copied, static_values_items, static_zip_items,
};
mod statics;
mod strings;
mod text_codecs;
mod text_indices;
mod tuple_iterators;
mod validation_errors;

use std::io::Write;

pub use loop_views::{
    EnumeratedListView, SortedListView, ZippedListView, enumerate_list_view, sorted_list_view, zip_list_view,
};
pub use static_loans::{
    StaticReadGuard, StaticWriteGuard, static_cell_read, static_cell_write, static_guard_value, static_loop_guard,
};

pub use async_::{run_async_entry, run_future_entry, run_integer_future_entry, run_result_future_entry};
pub use builtins::{
    boolean_and, boolean_or, maximum_bool, maximum_float, maximum_int, maximum_text, minimum_bool, minimum_float,
    minimum_int, minimum_text, power_f32, power_f64, power_i64, read_file_text, truth_bool, truth_float, truth_int,
    truth_list, truth_text, write_file_text,
};
pub use carriers::{clone_carrier_payload, format_carrier};
pub use checked_json::checked_json_result;
pub use collections::{
    DictEntryWalk, clear_dict, clear_set, clone_dict, clone_set, empty_dict, empty_set, equal_dict, equal_set,
    extend_dict, extend_list_set, extend_set, insert_dict, insert_set, items_dict, keys_dict, length_dict, length_set,
    next_dict_entry, nth_dict, nth_set, unequal_dict, unequal_set, values_dict, walk_dict_entries,
};
pub use decimals::{
    decimal_from_parts, equal_decimal, format_decimal, greater_decimal, greater_equal_decimal, less_decimal,
    less_equal_decimal, unequal_decimal,
};
pub use dict_entries::{add_set, pop_dict, pop_dict_or, setdefault_dict, setdefault_dict_probed};
pub use diverging_errors::raise_value_error;
pub use frozen_collections::{
    borrow_frozen_dict, borrow_frozen_dict_by, borrow_frozen_list, borrow_indexed_frozen_dict,
    borrow_indexed_frozen_dict_by, freeze_list, frozen_dict_byte_keys, frozen_dict_contains, frozen_dict_contains_by,
    frozen_dict_get, frozen_dict_indexed_contains, frozen_dict_indexed_contains_by, frozen_dict_indexed_get,
    frozen_dict_key, frozen_dict_keys, frozen_dict_length, frozen_dict_length_ref, frozen_dict_str_contains,
    frozen_dict_str_get, frozen_dict_text_contains, frozen_dict_text_get, frozen_dict_text_keys,
    frozen_key_bytes_equal, frozen_key_text_equal, frozen_list_byte_items, frozen_list_contains,
    frozen_list_contains_by, frozen_list_item, frozen_list_items, frozen_list_length, frozen_list_length_ref,
    frozen_list_text_items, frozen_set_byte_items, frozen_set_contains, frozen_set_contains_by,
    frozen_set_indexed_contains, frozen_set_indexed_contains_by, frozen_set_item, frozen_set_items, frozen_set_length,
    frozen_set_length_ref, frozen_set_text_items, own_static_bytes,
};
pub use frozen_text::{copy_frozen_bytes, format_frozen, frozen_bytes_view, length_frozen_bytes};
pub use generator_callback_values::{
    all_value_generator, any_value_generator, filter_lent_generator, filter_value_generator, find_lent_generator,
    find_static_generator, find_value_generator, flat_map_frozen_list_value_generator,
    flat_map_frozen_set_value_generator, flat_map_value_generator, fold_value_generator, for_each_value_generator,
    skip_while_lent_generator, skip_while_value_generator, take_while_lent_generator, take_while_value_generator,
};
pub use generators::{
    all_int_generator, any_int_generator, any_text_callable_generator, batch_generator, bool_callable_step_generator,
    bool_step_generator, chain_generators, count_generator, empty_generator, enumerate_generator,
    filter_bool_generator, filter_float_generator, filter_int_generator, find_int_generator, flat_map_int_generator,
    flat_map_int_generators, flat_map_int_set_generator, flat_map_text_callable_generator,
    float_callable_step_generator, float_step_generator, fold_int_generator, for_each_int_generator,
    int_callable_step_generator, int_step_generator, item_callable_step_generator, list_generator, map_bool_generator,
    map_float_generator, map_int_generator, map_text_callable_generator, once_generator, poll_generator,
    range_generator, reduce_int_generator, set_generator, skip_generator, skip_while_int_generator,
    str_callable_step_generator, sum_int_generator, take_generator, take_while_int_generator, zip_generators,
};
pub use generic_decorators::{callable_name, initialize_binding, register_callable_name};
pub use incan_std_primitives::authority::{
    authority_scope_text, enter_capability_scope, initialize_invocation, poll_with_capability_scope, provider_refusal,
    restriction_specification,
};
pub use incan_std_primitives::frozen::{FrozenBytes as FrozenBytesCarrier, FrozenStr as FrozenCarrier};
pub use incan_std_primitives::num::Decimal128 as DecimalCarrier;
pub use incan_std_primitives::validation::ValidationError as ValidationErrorCarrier;
pub use integer_entries::{IntegerEntryValue, finish_integer_entry};
pub use integer_helpers::{
    checked_add_u8, checked_mul_u8, checked_pow_u8, checked_sub_u8, saturating_add_u8, saturating_mul_u8,
    saturating_pow_u8, saturating_sub_u8, wrapping_add_u8, wrapping_mul_u8, wrapping_pow_u8, wrapping_sub_u8,
};
pub use linked_entries::{LinkedEntry, finish_linked_entry};
pub use list_views::{ListSlice, borrow_list_slice, length_list_slice};
pub use lists::{
    append_list, borrow_list_mut, clear_list, clone_list, concat_bytes, concat_list, contains_bytes, empty_list,
    equal_list, extend_list, get_list, length_list, move_into_list, not_contains_bytes, pop_list, reborrow_list_mut,
    remove_list, repeat_list, set_list, slice_list, slice_list_view, sorted_float, sorted_list, swap_list,
    unequal_list,
};
pub use model_values::{
    debug_model, debug_value, deserialize_model, display_type_parameter, display_value, equal_model,
    greater_equal_model, greater_model, less_equal_model, less_model, serialize_bool, serialize_float, serialize_int,
    serialize_model, serialize_string, unequal_model,
};
pub use newtype_hooks::{
    add_newtype_sum, checked_newtype_field_result, checked_newtype_result, checked_sum_result, parse_newtype_int,
    validate_newtype_constraint,
};
pub use numeric_builtins::{
    BuiltinAbsolute, BuiltinTotal, absolute_integer, sum_dict_keys, sum_frozen_dict_keys, sum_frozen_list,
    sum_frozen_set, sum_generator, sum_list, sum_range, sum_set,
};
pub use numerics::{
    float_f32, float_f64, float_i8, float_i16, float_i32, float_i128, float_isize, float_u8, float_u16, float_u32,
    float_u64, float_u128, float_usize, format_f32, format_f64, format_i8, format_i16, format_i32, format_i128,
    format_isize, format_u8, format_u16, format_u32, format_u64, format_u128, format_usize, int_f32, int_f64, int_i8,
    int_i16, int_i32, int_i128, int_isize, int_u8, int_u16, int_u32, int_u64, int_u128, int_usize, is_finite_f32,
    is_finite_f64, is_nan_f32, is_nan_f64, negate_i8, negate_i16, negate_i32, negate_i128, negate_isize, parse_float,
    parse_int, power_i8, power_i16, power_i32, power_i128, power_isize, power_u8, power_u16, power_u32, power_u64,
    power_u128, power_usize, py_floor_div_f32, py_floor_div_f64, py_floor_div_i8, py_floor_div_i16, py_floor_div_i32,
    py_floor_div_i128, py_floor_div_isize, py_floor_div_u8, py_floor_div_u16, py_floor_div_u32, py_floor_div_u64,
    py_floor_div_u128, py_floor_div_usize, py_mod_f32, py_mod_f64, py_mod_i8, py_mod_i16, py_mod_i32, py_mod_i128,
    py_mod_isize, py_mod_u8, py_mod_u16, py_mod_u32, py_mod_u64, py_mod_u128, py_mod_usize,
};
pub use pattern_assertions::{
    missing_err, missing_err_with, missing_ok, missing_ok_with, missing_some, missing_some_with, unexpected_some,
    unexpected_some_with, unwrap_err, unwrap_none,
};
pub use race::race_pair;
pub use raises_assertions::{assert_raises_value, finish_raises_failure, raises_failure};
pub use seed_calls::{
    borrow_mut_dict, borrow_mut_dict_with_key_text, contains_dict, contains_list, contains_set, count_list,
    default_dict, get_dict, get_dict_with_key_text, index_list, optional_dict, text_items,
};
pub use static_collections::{
    read_static_int_set_in_unit, read_static_text_int_dict_in_unit, write_static_int_set_in_unit,
    write_static_text_int_dict_in_unit,
};
pub use statics::{
    begin_unit_module_initialization, end_unit_module_initialization, fail_unit_module_initialization,
    read_static_bool_in_unit, read_static_float_in_unit, read_static_int_in_unit, read_static_text_in_unit,
    write_static_bool_in_unit, write_static_float_in_unit, write_static_int_in_unit, write_static_text_in_unit,
};
pub use strings::{
    concat_text, contains_text, ends_text, equal_text, greater_equal_text, greater_text, index_text_cached, join_text,
    length_text, length_text_cached, less_equal_text, less_text, lower_text, not_contains_text, replace_text,
    slice_text, slice_text_bounds, slice_text_cached, split_default_text, split_text, split_whitespace_text,
    starts_text, strip_text, unequal_text, upper_text,
};
pub use text_codecs::{
    decode_replacement_policy, invalid_decoder_options, invalid_utf8_error, text_codec_encoding_valid,
    text_codec_errors_valid, validate_encoder_label,
};
pub use tuple_iterators::{
    ZipLists, clone_zip, enumerate_bytes, enumerate_dict, enumerate_frozen_bytes, enumerate_frozen_dict,
    enumerate_frozen_list, enumerate_frozen_set, enumerate_frozen_text, enumerate_generator_values, enumerate_set,
    enumerate_slice, enumerate_text, poll_zip, text_scalar_at, text_scalar_width, zip_lists, zip_lists_generator,
};
pub use validation_errors::{format_validation_error, make_coded_validation_error, make_validation_error};

/// Format an integer with the same conversion used by language string interpolation.
pub fn format_int(value: i64) -> String {
    value.to_string()
}

/// Preserve the language's float spelling, including visibly integral floats.
pub fn format_float(value: f64) -> String {
    incan_std_primitives::strings::float_to_string(value)
}

/// Format a boolean with the language's scalar conversion.
pub fn format_bool(value: bool) -> String {
    if value { "true".to_owned() } else { "false".to_owned() }
}

/// Print one line: retain the UTF-8 bytes, append a newline, and write the whole line or raise its I/O failure.
pub fn println_text(value: String) {
    let mut bytes = value.into_bytes();
    bytes.push(b'\n');
    if let Err(error) = std::io::stdout().write_all(&bytes) {
        std::panic::panic_any(format!("failed printing to stdout: {error}"));
    }
}

/// Create the owned display text for an already formatted borrowed string.
pub fn clone_text(value: &String) -> String {
    value.clone()
}

/// Own a copy of a borrowed text slice, such as a text literal or the probe a dictionary lookup needs for KeyError.
pub fn clone_text_slice(value: &str) -> String {
    value.to_owned()
}

/// Use the range constructor's error behavior before a normalized counting loop.
pub fn validate_range(start: i64, end: i64, step: i64) {
    let _ = incan_std_primitives::iter::range(start, end, step);
}

/// Raise an assertion panic: the empty message keeps the bare `AssertionError` payload. The panic location is the
/// authored `assert` that failed, not this function.
#[track_caller]
pub fn assert_failure(message: String) {
    if message.is_empty() {
        std::panic::panic_any("AssertionError".to_owned());
    }
    std::panic::panic_any(format!("AssertionError: {message}"));
}

/// Initialize canonical language panic reporting before executing a native main body.
pub fn initialize_panic_hook() {
    panic_hook::initialize_panic_hook();
}

/// Initialize the same reporting before a collected test's body, through the test harness's output capture.
pub fn initialize_test_panic_hook() {
    panic_hook::initialize_test_panic_hook();
}

/// Preserve the tuple element debug spelling of an integer.
pub fn debug_int(value: i64) -> String {
    format!("{value:?}")
}

/// Preserve the tuple element debug spelling of a float.
pub fn debug_float(value: f64) -> String {
    format!("{value:?}")
}

/// Preserve the tuple element debug spelling of a boolean.
pub fn debug_bool(value: bool) -> String {
    format!("{value:?}")
}

/// Preserve the empty tuple spelling of a unit element.
pub fn debug_unit(value: ()) -> String {
    format!("{value:?}")
}

/// Quote and escape text with the tuple debug formatter.
pub fn debug_text(value: &String) -> String {
    format!("{value:?}")
}
