//! Behavior of the runtime's public surface, pinned to the reference toolchain (release run 6 on `f0fa3b405d`).
//!
//! Expected values come from programs the reference home ran (`run1/golden` in the runtime lane: `ref1-main.incn`,
//! `ref2-main.incn` and `errs-cases.txt` with their captured output) and from the reference Incan runtime's own
//! source. Each test calls the runtime exactly as a plan does: through the public path and the call-site types.

use crate::{
    FrozenBytesCarrier, FrozenCarrier, absolute_integer, add_newtype_sum, all_int_generator, any_int_generator,
    any_text_callable_generator, append_list, assert_failure, assert_raises_value, batch_generator,
    begin_unit_module_initialization, bool_callable_step_generator, bool_step_generator, boolean_and, boolean_or,
    borrow_list_mut, borrow_mut_dict, callable_name, chain_generators, checked_add_u8, checked_json_result,
    checked_mul_u8, checked_newtype_result, checked_pow_u8, checked_sub_u8, checked_sum_result, clone_carrier_payload,
    clone_dict, clone_list, clone_set, clone_zip, concat_bytes, concat_list, concat_text, contains_bytes,
    contains_dict, contains_list, contains_set, contains_text, copy_frozen_bytes, count_generator, count_list,
    debug_bool, debug_float, debug_int, debug_model, debug_text, debug_unit, debug_value, decimal_from_parts,
    decode_replacement_policy, default_dict, deserialize_model, display_type_parameter, display_value, empty_dict,
    empty_generator, empty_list, empty_set, end_unit_module_initialization, ends_text, enumerate_bytes,
    enumerate_generator, enumerate_slice, enumerate_text, equal_decimal, equal_dict, equal_list, equal_model,
    equal_set, equal_text, extend_dict, extend_list, extend_list_set, extend_set, filter_bool_generator,
    filter_float_generator, filter_int_generator, find_int_generator, flat_map_int_generator, flat_map_int_generators,
    flat_map_int_set_generator, flat_map_text_callable_generator, float_callable_step_generator, float_f32, float_i8,
    float_step_generator, float_u64, float_usize, fold_int_generator, for_each_int_generator, format_bool,
    format_carrier, format_decimal, format_f32, format_f64, format_float, format_frozen, format_i8, format_int,
    format_isize, format_u128, format_usize, format_validation_error, freeze_list, frozen_bytes_view,
    frozen_dict_contains, frozen_dict_get, frozen_dict_keys, frozen_dict_length, frozen_dict_length_ref,
    frozen_dict_text_contains, frozen_dict_text_get, frozen_dict_text_keys, frozen_list_byte_items, frozen_list_items,
    frozen_list_length, frozen_list_length_ref, frozen_list_text_items, frozen_set_items, frozen_set_length,
    frozen_set_length_ref, frozen_set_text_items, get_dict, get_list, greater_decimal, greater_equal_decimal,
    greater_equal_model, greater_equal_text, greater_model, greater_text, index_list, initialize_binding, insert_dict,
    insert_set, int_callable_step_generator, int_f32, int_f64, int_i16, int_i128, int_isize, int_step_generator,
    int_u8, int_u64, int_u128, int_usize, invalid_decoder_options, invalid_utf8_error, is_finite_f32, is_finite_f64,
    is_nan_f32, is_nan_f64, item_callable_step_generator, items_dict, join_text, keys_dict, length_dict,
    length_frozen_bytes, length_list, length_set, length_text, less_decimal, less_equal_decimal, less_equal_model,
    less_equal_text, less_model, less_text, list_generator, lower_text, make_coded_validation_error,
    make_validation_error, map_bool_generator, map_float_generator, map_int_generator, map_text_callable_generator,
    maximum_bool, maximum_float, maximum_int, maximum_text, minimum_bool, minimum_float, minimum_int, minimum_text,
    missing_err, missing_ok, missing_some, missing_some_with, negate_i8, negate_i128, negate_isize, not_contains_bytes,
    not_contains_text, nth_dict, nth_set, once_generator, optional_dict, own_static_bytes, parse_float, parse_int,
    parse_newtype_int, poll_generator, poll_zip, pop_list, power_f32, power_f64, power_i8, power_i32, power_i64,
    power_u8, power_u128, py_floor_div_f32, py_floor_div_i8, py_floor_div_i128, py_floor_div_u8, py_mod_f64, py_mod_i8,
    py_mod_i32, py_mod_i128, race_pair, raise_value_error, range_generator, read_file_text, read_static_bool_in_unit,
    read_static_float_in_unit, read_static_int_in_unit, read_static_int_set_in_unit, read_static_text_in_unit,
    read_static_text_int_dict_in_unit, reborrow_list_mut, reduce_int_generator, register_callable_name, remove_list,
    repeat_list, replace_text, run_async_entry, run_future_entry, run_result_future_entry, saturating_add_u8,
    saturating_mul_u8, saturating_pow_u8, saturating_sub_u8, serialize_bool, serialize_float, serialize_int,
    serialize_model, serialize_string, set_generator, set_list, skip_generator, skip_while_int_generator, slice_list,
    slice_list_view, slice_text, slice_text_bounds, sorted_float, sorted_list, split_default_text, split_text,
    split_whitespace_text, starts_text, str_callable_step_generator, strip_text, sum_dict_keys, sum_generator,
    sum_int_generator, sum_list, sum_range, sum_set, swap_list, take_generator, take_while_int_generator,
    text_codec_encoding_valid, text_codec_errors_valid, text_items, text_scalar_at, text_scalar_width, truth_bool,
    truth_float, truth_int, truth_list, truth_text, unequal_decimal, unequal_dict, unequal_list, unequal_model,
    unequal_set, unequal_text, unexpected_some, unwrap_err, unwrap_none, upper_text, validate_encoder_label,
    validate_newtype_constraint, validate_range, values_dict, wrapping_add_u8, wrapping_mul_u8, wrapping_pow_u8,
    wrapping_sub_u8, write_file_text, write_static_bool_in_unit, write_static_float_in_unit, write_static_int_in_unit,
    write_static_int_set_in_unit, write_static_text_in_unit, write_static_text_int_dict_in_unit, zip_generators,
    zip_lists, zip_lists_generator,
};
use std::collections::{HashMap, HashSet};

/// Unit used by runtime tests whose slots do not overlap.
const TEST_UNIT: u64 = 0x5465_7374_0000_0001;

/// Read a caught panic's text payload, as the language panic hook and `std.testing` read it.
fn panic_message<R>(run: impl FnOnce() -> R + std::panic::UnwindSafe) -> Option<String> {
    let payload = std::panic::catch_unwind(run).err()?;
    match payload.downcast_ref::<String>() {
        Some(text) => Some(text.clone()),
        None => payload.downcast_ref::<&str>().map(|text| (*text).to_owned()),
    }
}

/// Copy a literal into the owned `String` that the runtime's text parameters take.
fn text(value: &str) -> String {
    value.to_owned()
}

mod scalars {
    use super::{
        absolute_integer, assert_failure, boolean_and, boolean_or, debug_bool, debug_float, debug_int, debug_text,
        debug_unit, format_bool, format_float, format_int, maximum_bool, maximum_float, maximum_int, maximum_text,
        minimum_bool, minimum_float, minimum_int, minimum_text, panic_message, power_f32, power_f64, power_i8,
        power_i32, power_i64, power_u8, power_u128, range_generator, read_file_text, sum_dict_keys, sum_generator,
        sum_list, sum_range, sum_set, text, truth_bool, truth_float, truth_int, truth_list, truth_text, validate_range,
        write_file_text,
    };

    /// Ints, floats and bools format with the language spelling: integral floats keep `.0`, floats from `1e16` up
    /// switch to exponent form, and `-0.0` keeps its sign.
    #[test]
    fn scalar_formatting_keeps_the_language_spelling() {
        assert_eq!(format_int(-42), "-42");
        assert_eq!(format_float(3.0), "3.0");
        assert_eq!(format_float(1.0e16), "1e+16");
        assert_eq!(format_float(1.0e15), "1000000000000000.0");
        assert_eq!(format_float(-0.0), "-0.0");
        assert_eq!(format_float(0.1 + 0.2), "0.30000000000000004");
        assert_eq!(format_float(1.8446744073709552e19), "1.8446744073709552e+19");
        assert_eq!(format_bool(true), "true");
        assert_eq!(format_bool(false), "false");
    }

    /// Debug spellings match what tuple display prints: integral floats keep `.0`, unit is `()`, and text is quoted
    /// and escaped.
    #[test]
    fn debug_spellings_match_tuple_display() {
        assert_eq!(debug_int(1), "1");
        assert_eq!(debug_float(2.0), "2.0");
        assert_eq!(debug_bool(true), "true");
        assert_eq!(debug_unit(()), "()");
        assert_eq!(debug_text(&text("x\n")), "\"x\\n\"");
    }

    /// A failed assertion panics with `AssertionError`, followed by `: message` only when a message was given.
    #[test]
    fn assertion_failures_carry_the_language_payload() {
        assert_eq!(
            panic_message(|| assert_failure(String::new())).as_deref(),
            Some("AssertionError")
        );
        assert_eq!(
            panic_message(|| assert_failure(text("numbers differ"))).as_deref(),
            Some("AssertionError: numbers differ")
        );
    }

    /// A nonzero range step passes, and a zero step raises the language's `range()` ValueError.
    #[test]
    fn range_validation_rejects_a_zero_step() {
        validate_range(0, 5, 1);
        assert_eq!(
            panic_message(|| validate_range(0, 5, 0)).as_deref(),
            Some("ValueError: range() arg 3 must not be zero")
        );
    }

    /// Zero, either signed zero, empty text and empty lists are false while NaN is true, and `boolean_and` and
    /// `boolean_or` combine like their operators.
    #[test]
    fn truth_follows_the_language_rules() {
        assert!(!truth_int(0) && truth_int(-1));
        assert!(!truth_float(0.0) && !truth_float(-0.0) && truth_float(f64::NAN));
        assert!(truth_bool(true) && !truth_bool(false));
        assert!(!truth_text(&String::new()) && truth_text(&text("x")));
        assert!(!truth_list::<i64>(&Vec::new()) && truth_list(&vec![1]));
        assert!(boolean_and(true, true) && !boolean_and(true, false));
        assert!(boolean_or(false, true) && !boolean_or(false, false));
    }

    /// `abs` of `i64::MIN` and an overflowing integer `sum` raise their builtin overflow ValueErrors, and a bool `sum`
    /// counts the true items.
    #[test]
    fn absolute_and_sum_keep_their_overflow_errors() {
        assert_eq!(absolute_integer(-7_i64), 7);
        assert_eq!(absolute_integer(7_i64), 7);
        assert_eq!(
            panic_message(|| absolute_integer(i64::MIN)).as_deref(),
            Some("ValueError: integer overflow in builtin `abs`")
        );
        assert_eq!(sum_list::<i64, i64>(&vec![1, 2, 3]), 6);
        assert_eq!(sum_list::<bool, i64>(&vec![true, true, false]), 2);
        assert_eq!(
            panic_message(|| sum_list::<i64, i64>(&vec![i64::MAX, 1])).as_deref(),
            Some("ValueError: integer overflow in builtin `sum`")
        );
        assert_eq!(sum_list::<i64, i64>(&vec![i64::MIN, -0]), i64::MIN);
    }

    /// `sum` and `abs` keep each numeric element's own carrier and container order, and exact-width integers raise
    /// the same overflow ValueErrors as `int`.
    #[test]
    fn sum_and_absolute_keep_every_numeric_carrier() {
        assert_eq!(sum_list::<u8, u8>(&vec![1, 2, 250]), 253);
        assert_eq!(
            panic_message(|| sum_list::<u8, u8>(&vec![250, 6])).as_deref(),
            Some("ValueError: integer overflow in builtin `sum`")
        );
        assert_eq!(sum_list::<f32, f32>(&vec![0.5, 0.25]), 0.75_f32);
        assert_eq!(sum_list::<f64, f64>(&Vec::new()), 0.0);
        assert_eq!(sum_set::<i16, i16>(&std::collections::HashSet::from([-3, 5])), 2);
        let keys = std::collections::HashMap::from([(2_u32, "a"), (3_u32, "b")]);
        assert_eq!(sum_dict_keys::<u32, &str, u32>(&keys), 5);
        assert_eq!(sum_generator::<i64, i64>(range_generator(0, 4, 1)), 6);
        assert_eq!(sum_range(0, 4, 1, false), 6);
        assert_eq!(sum_range(1, 4, 1, true), 10);
        assert_eq!(sum_range(5, 0, -2, false), 9);
        assert_eq!(sum_range(i64::MAX, i64::MAX, 1, true), i64::MAX);
        assert_eq!(
            panic_message(|| sum_range(i64::MAX - 1, i64::MAX, 1, true)).as_deref(),
            Some("ValueError: integer overflow in builtin `sum`")
        );
        assert_eq!(absolute_integer(-128_i16), 128);
        assert_eq!(absolute_integer(200_u8), 200);
        assert_eq!(
            panic_message(|| absolute_integer(i8::MIN)).as_deref(),
            Some("ValueError: integer overflow in builtin `abs`")
        );
    }

    /// `min` and `max` read borrowed lists of every scalar carrier, and an empty list raises the empty-sequence
    /// ValueError.
    #[test]
    fn extrema_borrow_their_lists() {
        assert_eq!(minimum_int(&vec![3, 1, 2]), 1);
        assert_eq!(maximum_int(&vec![3, 1, 2]), 3);
        assert_eq!(minimum_float(&vec![3.5, 1.25]), 1.25);
        assert_eq!(maximum_float(&vec![3.5, 1.25]), 3.5);
        assert!(maximum_bool(&vec![true, false]));
        assert!(!minimum_bool(&vec![true, false]));
        assert_eq!(maximum_text(&vec![text("b"), text("a")]), "b");
        assert_eq!(minimum_text(&vec![text("b"), text("a")]), "a");
        assert_eq!(
            panic_message(|| minimum_int(&Vec::new())).as_deref(),
            Some("ValueError: min() arg is an empty sequence")
        );
    }

    /// Integer powers wrap at each width as the release runtime does, and honor only the low 32 bits of the exponent.
    #[test]
    fn integer_power_wraps_like_the_release_runtime() {
        assert_eq!(power_i64(2, 62), 4611686018427387904);
        assert_eq!(power_i64(3, 40), -6289078614652622815);
        assert_eq!(power_i64(5, 0), 1);
        assert_eq!(power_i8(3, 5), -13);
        assert_eq!(power_u8(2, 9), 0);
        assert_eq!(power_i32(-2, 3), -8);
        assert_eq!(power_u128(10, 20), 100_000_000_000_000_000_000);
        // Only the low 32 exponent bits count: -1 selects 4294967295, an odd exponent of -1 stays -1.
        assert_eq!(power_i64(-1, -1), -1);
        assert_eq!(power_i64(7, 1 << 32), 1);
    }

    /// Float powers of both widths give the native `powf` result.
    #[test]
    fn float_power_uses_the_native_operation() {
        assert_eq!(power_f64(2.0, 0.5), 2.0_f64.powf(0.5));
        assert_eq!(power_f64(2.0, 2.0), 4.0);
        assert_eq!(power_f32(2.0, 3.0), 8.0);
    }

    /// Text files round-trip UTF-8, and reading a missing file returns the native error's display text.
    #[test]
    fn files_report_their_native_errors() {
        let directory = std::env::temp_dir().join(format!("incan-runtime-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&directory);
        let path = directory.join("note.txt").to_string_lossy().into_owned();
        assert_eq!(write_file_text(&path, &text("héllo")), Ok(()));
        assert_eq!(read_file_text(&path), Ok(text("héllo")));
        let missing = directory.join("missing.txt").to_string_lossy().into_owned();
        assert_eq!(
            read_file_text(&missing),
            Err(std::fs::read_to_string(&missing)
                .err()
                .map(|error| error.to_string())
                .unwrap_or_default())
        );
        let _ = std::fs::remove_dir_all(&directory);
    }
}

mod numbers {
    use super::{
        checked_add_u8, checked_mul_u8, checked_pow_u8, checked_sub_u8, decimal_from_parts, equal_decimal, float_f32,
        float_i8, float_u64, float_usize, format_decimal, format_f32, format_f64, format_i8, format_isize, format_u128,
        format_usize, greater_decimal, greater_equal_decimal, int_f32, int_f64, int_i16, int_i128, int_isize, int_u8,
        int_u64, int_u128, int_usize, is_finite_f32, is_finite_f64, is_nan_f32, is_nan_f64, less_decimal,
        less_equal_decimal, negate_i8, negate_i128, negate_isize, panic_message, parse_float, parse_int,
        py_floor_div_f32, py_floor_div_i8, py_floor_div_i128, py_floor_div_u8, py_mod_f64, py_mod_i8, py_mod_i32,
        py_mod_i128, saturating_add_u8, saturating_mul_u8, saturating_pow_u8, saturating_sub_u8, text, unequal_decimal,
        wrapping_add_u8, wrapping_mul_u8, wrapping_pow_u8, wrapping_sub_u8,
    };

    /// Exact-width casts follow the language: wider integers keep their low 64 bits, floats truncate toward zero and
    /// saturate, and NaN becomes zero.
    #[test]
    fn exact_widths_cast_like_the_language() {
        assert_eq!(int_u64(u64::MAX), -1);
        assert_eq!(int_i128(i128::MAX), -1);
        assert_eq!(int_i128(i128::MIN), 0);
        assert_eq!(int_i128(-5), -5);
        assert_eq!(int_u128(u128::MAX), -1);
        assert_eq!(int_u128((1 << 64) | 5), 5);
        assert_eq!(int_i16(-300), -300);
        assert_eq!(int_usize(7), 7);
        assert_eq!(int_f64(1e30), i64::MAX);
        assert_eq!(int_f64(f64::NAN), 0);
        assert_eq!(int_f32(-2.75), -2);
        assert_eq!(int_u8(250), 250);
        assert_eq!(float_u64(u64::MAX), 1.8446744073709552e19);
        assert_eq!(float_i8(-3), -3.0);
        assert_eq!(float_f32(1.5), 1.5);
        assert_eq!(int_isize(-9), -9);
        assert_eq!(float_usize(4), 4.0);
    }

    /// Exact-width numbers format with their own display, integral floats of both widths keep `.0`, and a small
    /// `f32` stays in positional form.
    #[test]
    fn exact_widths_format_with_their_display() {
        assert_eq!(format_i8(-13), "-13");
        assert_eq!(format_u128(u128::MAX), "340282366920938463463374607431768211455");
        assert_eq!(format_f32(1.5), "1.5");
        assert_eq!(format_f32(3.0), "3.0");
        assert_eq!(format_f32(0.0000001), "0.0000001");
        assert_eq!(format_f64(3.0), "3.0");
        assert_eq!(format_isize(-1), "-1");
        assert_eq!(format_usize(7), "7");
    }

    /// Floor division and modulo round toward negative infinity at each width, and an integer zero divisor raises
    /// ZeroDivisionError.
    #[test]
    fn python_division_keeps_flooring_and_zero_errors() {
        assert_eq!(py_floor_div_i8(-7, 3), -3);
        assert_eq!(py_mod_i8(-7, 3), 2);
        assert_eq!(py_floor_div_i128(-7, 2), -4);
        assert_eq!(py_mod_i128(-7, 3), 2);
        assert_eq!(py_floor_div_u8(124, 30), 4);
        assert_eq!(py_mod_f64(-1.0, 3.0), 2.0);
        assert_eq!(py_floor_div_f32(7.0, 2.0), 3.0);
        assert_eq!(
            panic_message(|| py_mod_i32(5, 0)).as_deref(),
            Some("ZeroDivisionError: integer division or modulo by zero")
        );
    }

    /// Negating a signed minimum wraps back to that minimum instead of overflowing.
    #[test]
    fn negation_wraps_at_the_minimum() {
        assert_eq!(negate_i8(5), -5);
        assert_eq!(negate_i8(i8::MIN), i8::MIN);
        assert_eq!(negate_i128(-3), 3);
        assert_eq!(negate_isize(isize::MIN), isize::MIN);
    }

    /// Text parses to int and float, and rejected input, surrounding whitespace included, raises the
    /// `cannot convert` ValueError.
    #[test]
    fn parsing_keeps_the_language_errors() {
        assert_eq!(parse_int(&text("42")), 42);
        assert_eq!(parse_float(&text("1.5")), 1.5);
        assert_eq!(
            panic_message(|| parse_int(&text("4x"))).as_deref(),
            Some("ValueError: cannot convert '4x' to int")
        );
        assert_eq!(
            panic_message(|| parse_int(&text("  42 "))).as_deref(),
            Some("ValueError: cannot convert '  42 ' to int")
        );
        assert_eq!(
            panic_message(|| parse_float(&text("abc"))).as_deref(),
            Some("ValueError: cannot convert 'abc' to float")
        );
    }

    /// Finite and NaN checks answer for each float width on its own carrier.
    #[test]
    fn float_classification_uses_the_carrier() {
        assert!(is_finite_f64(1.0) && !is_finite_f64(f64::INFINITY));
        assert!(is_nan_f32(f32::NAN) && !is_nan_f32(0.0));
        assert!(is_finite_f32(1.0) && is_nan_f64(f64::NAN));
    }

    /// The explicit u8 checked, wrapping and saturating operations give the native results at overflow.
    #[test]
    fn u8_policies_are_the_native_ones() {
        assert_eq!(checked_add_u8(250, 10), None);
        assert_eq!(checked_sub_u8(5, 3), Some(2));
        assert_eq!(checked_mul_u8(16, 16), None);
        assert_eq!(checked_pow_u8(2, 7), Some(128));
        assert_eq!(wrapping_add_u8(250, 10), 4);
        assert_eq!(wrapping_sub_u8(0, 1), 255);
        assert_eq!(wrapping_mul_u8(16, 16), 0);
        assert_eq!(wrapping_pow_u8(2, 8), 0);
        assert_eq!(saturating_add_u8(250, 10), 255);
        assert_eq!(saturating_sub_u8(0, 1), 0);
        assert_eq!(saturating_mul_u8(16, 16), 255);
        assert_eq!(saturating_pow_u8(2, 8), 255);
    }

    /// Decimals format with their written scale but compare by numeric value, so `1.0` equals `1.00`.
    #[test]
    fn decimals_compare_by_value() {
        let one = decimal_from_parts(10, 1);
        let same = decimal_from_parts(100, 2);
        let more = decimal_from_parts(15, 1);
        assert_eq!(format_decimal(one), "1.0");
        assert_eq!(format_decimal(same), "1.00");
        assert!(equal_decimal(one, same) && !unequal_decimal(one, same));
        assert!(less_decimal(one, more) && less_equal_decimal(one, same));
        assert!(greater_decimal(more, one) && greater_equal_decimal(one, same));
    }
}

mod texts {
    use super::{
        FrozenBytesCarrier, FrozenCarrier, concat_bytes, concat_text, contains_bytes, contains_text, copy_frozen_bytes,
        decode_replacement_policy, ends_text, enumerate_bytes, enumerate_slice, enumerate_text, equal_text,
        format_frozen, frozen_bytes_view, greater_equal_text, greater_text, invalid_decoder_options,
        invalid_utf8_error, join_text, length_frozen_bytes, length_text, less_equal_text, less_text, lower_text,
        not_contains_bytes, not_contains_text, panic_message, replace_text, slice_text, slice_text_bounds,
        split_default_text, split_text, split_whitespace_text, starts_text, strip_text, text,
        text_codec_encoding_valid, text_codec_errors_valid, text_items, text_scalar_at, text_scalar_width,
        unequal_text, upper_text, validate_encoder_label,
    };

    /// Strip, case changes, length, slicing (bounds, negative starts and steps), replace and concatenation work on
    /// Unicode scalars and keep the legacy helpers' results.
    #[test]
    fn text_operations_keep_their_legacy_results() {
        let sample = text("  Héllo, World  ");
        assert_eq!(strip_text(&sample), "Héllo, World");
        assert_eq!(upper_text(&sample), "  HÉLLO, WORLD  ");
        assert_eq!(lower_text(&sample), "  héllo, world  ");
        assert_eq!(length_text(&text("héllo")), 5);
        assert_eq!(slice_text(&text("héllo"), true, 1, true, 3, false, 0), "él");
        assert_eq!(slice_text(&text("héllo"), true, -2, false, 0, false, 0), "lo");
        assert_eq!(slice_text(&text("abcdef"), false, 0, false, 0, true, 2), "ace");
        assert_eq!(slice_text_bounds(&text("héllo"), 1, 3), "él");
        assert_eq!(replace_text(&text("abc"), &text("b"), &text("BB")), "aBBc");
        assert_eq!(concat_text(&text("ab"), &text("cd")), "abcd");
    }

    /// Containment, prefix and suffix checks and the ordering and equality comparisons on text give the language's
    /// results.
    #[test]
    fn text_predicates_and_comparisons() {
        assert!(contains_text(&text("hello"), &text("ell")));
        assert!(not_contains_text(&text("hello"), &text("xyz")));
        assert!(starts_text(&text("héllo"), &text("hé")));
        assert!(ends_text(&text("héllo"), &text("lo")));
        assert!(less_text(&text("abc"), &text("abd")));
        assert!(less_equal_text(&text("abc"), &text("abc")));
        assert!(greater_text(&text("b"), &text("a")));
        assert!(greater_equal_text(&text("b"), &text("b")));
        assert!(equal_text(&text("a"), &text("a")) && unequal_text(&text("a"), &text("b")));
    }

    /// A separator split keeps empty pieces, an omitted separator keeps the whole input, whitespace splitting drops
    /// empty pieces at Unicode spaces, and joining puts the separator between items.
    #[test]
    fn splitting_and_joining() {
        assert_eq!(split_text(&text("a,b,,c"), &text(",")), vec!["a", "b", "", "c"]);
        assert_eq!(split_default_text(&text("a b  c")), vec!["a b  c"]);
        assert_eq!(split_whitespace_text(&text(" a b\u{3000}c ")), vec!["a", "b", "c"]);
        assert_eq!(
            join_text(&text(", "), &vec![text("x"), text("y"), text("z")]),
            "x, y, z"
        );
    }

    /// Text iterates and enumerates by Unicode scalar, bytes enumerate as integers, and lists enumerate from index 0.
    #[test]
    fn text_iteration_yields_scalars() {
        assert_eq!(
            [0, 1, 3].map(|offset| text_scalar_at(&text("hé!"), offset)),
            [text("h"), text("é"), text("!")]
        );
        assert_eq!(text_items(&text("hé!")), [text("h"), text("é"), text("!")]);
        assert_eq!(
            [0, 1, 3, 4].map(|offset| text_scalar_width(&text("hé!"), offset)),
            [1, 2, 1, 0]
        );
        assert_eq!(enumerate_text(&text("hé")), vec![(0, text("h")), (1, text("é"))]);
        assert_eq!(enumerate_bytes(&vec![7_u8, 255]), vec![(0, 7), (1, 255)]);
        assert_eq!(
            enumerate_slice(&[text("p"), text("q")]),
            vec![(0, text("p")), (1, text("q"))]
        );
    }

    /// Codecs accept only normalized UTF-8 labels and the `strict` or `replace` policies, and each rejected option
    /// keeps its coded error text.
    #[test]
    fn text_codec_policies_and_errors() {
        assert!(text_codec_encoding_valid(&text(" UTF_8 ")));
        assert!(!text_codec_encoding_valid(&text("latin-1")));
        assert!(text_codec_errors_valid(&text("replace")) && !text_codec_errors_valid(&text("ignore")));
        assert_eq!(
            decode_replacement_policy(&text("utf-8"), &text("replace")),
            (true, true)
        );
        assert_eq!(
            decode_replacement_policy(&text("utf-8"), &text("strict")),
            (true, false)
        );
        assert_eq!(
            decode_replacement_policy(&text("utf-8"), &text("ignore")),
            (false, false)
        );
        assert_eq!(
            decode_replacement_policy(&text("latin-1"), &text("strict")),
            (false, false)
        );
        assert_eq!(
            invalid_decoder_options(&text("Latin_1"), &text("strict")).to_string(),
            "unknown-encoding: bytes.decode() supports only utf-8 in this release, got encoding 'latin-1'"
        );
        assert_eq!(
            invalid_decoder_options(&text("utf-8"), &text("ignore")).to_string(),
            "unknown-errors-policy: bytes.decode() errors must be \"strict\" or \"replace\", got 'ignore'"
        );
        assert_eq!(
            invalid_utf8_error(text("bad byte")).to_string(),
            "invalid-utf8: 'utf-8' codec can't decode bytes: bad byte"
        );
        validate_encoder_label(&text("utf8"));
        assert_eq!(
            panic_message(|| validate_encoder_label(&text("Latin-1"))).as_deref(),
            Some("ValueError: str.encode() supports only utf-8 in this release, got encoding 'latin-1'")
        );
    }

    /// Frozen text formats through its display, and frozen bytes report their length and copy into an owned buffer.
    #[test]
    fn frozen_text_observations() {
        assert_eq!(format_frozen(FrozenCarrier::new("frozen")), "frozen");
        assert_eq!(length_frozen_bytes(FrozenBytesCarrier::new(b"abc")), 3);
        assert_eq!(copy_frozen_bytes(FrozenBytesCarrier::new(b"abc")), b"abc".to_vec());
        assert_eq!(frozen_bytes_view(&FrozenBytesCarrier::new(b"abc")), b"abc");
    }

    /// Two bytes join in order into one buffer of exactly their joined length, empty operands included.
    #[test]
    fn bytes_join_allocates_the_joined_length() {
        let joined = concat_bytes(b"ab", frozen_bytes_view(&FrozenBytesCarrier::new(b"\xffc")));
        assert_eq!(joined, b"ab\xffc".to_vec());
        assert_eq!(joined.capacity(), 4);
        assert_eq!(concat_bytes(b"", b""), Vec::<u8>::new());
    }

    /// A needle occurs in bytes as a contiguous run, at the start, the end or across a repeated first byte; the empty
    /// needle occurs everywhere, a longer needle nowhere, and `not in` is the exact negation.
    #[test]
    fn bytes_membership_finds_contiguous_runs() {
        let frozen = FrozenBytesCarrier::new(b"aab\xff");
        for (haystack, needle, found) in [
            (&b"aab\xff"[..], &b"ab"[..], true),
            (frozen_bytes_view(&frozen), &b"\xff"[..], true),
            (&b"aab"[..], &b"aa"[..], true),
            (&b"aab"[..], &b""[..], true),
            (&b""[..], &b""[..], true),
            (&b"aab"[..], &b"ba"[..], false),
            (&b"ab"[..], &b"abc"[..], false),
        ] {
            assert_eq!(contains_bytes(haystack, needle), found, "{haystack:?} {needle:?}");
            assert_eq!(not_contains_bytes(haystack, needle), !found, "{haystack:?} {needle:?}");
        }
    }
}

mod lists_and_collections {
    use crate::{borrow_mut_dict_with_key_text, get_dict_with_key_text};

    use super::{
        HashMap, HashSet, append_list, borrow_list_mut, borrow_mut_dict, clone_dict, clone_list, clone_set, clone_zip,
        concat_list, contains_dict, contains_list, contains_set, count_list, default_dict, empty_dict, empty_list,
        empty_set, equal_dict, equal_list, equal_set, extend_dict, extend_list, extend_list_set, extend_set, get_dict,
        get_list, index_list, insert_dict, insert_set, items_dict, keys_dict, length_dict, length_list, length_set,
        nth_dict, nth_set, optional_dict, panic_message, poll_zip, pop_list, reborrow_list_mut, remove_list,
        repeat_list, set_list, slice_list, slice_list_view, sorted_float, sorted_list, swap_list, text, unequal_dict,
        unequal_list, unequal_set, values_dict, zip_lists, zip_lists_generator,
    };

    /// List reads and writes accept negative indices as Python does, and sorting, slicing, search, concatenation and
    /// mutation give the legacy results.
    #[test]
    fn list_operations_keep_python_indexing() {
        let mut values = empty_list::<i64>();
        append_list(&mut values, 3);
        append_list(&mut values, 1);
        append_list(&mut values, 2);
        assert_eq!(length_list(&values), 3);
        assert_eq!(get_list(&values, -1), 2);
        assert_eq!(sorted_list(&values), vec![1, 2, 3]);
        assert_eq!(sorted_float(&vec![2.5, -1.0, 0.0]), vec![-1.0, 0.0, 2.5]);
        assert_eq!(slice_list(&values, true, 0, true, 2, false, 0), vec![3, 1]);
        assert_eq!(slice_list_view(&values[1..], true, -1, false, 0, false, 0), vec![2]);
        assert_eq!(count_list(&values, 1), 1);
        assert_eq!(index_list(&values, 2), 2);
        assert!(contains_list(&values, 3) && !contains_list(&values, 9));
        assert_eq!(concat_list(&values, &vec![9]), vec![3, 1, 2, 9]);
        assert_eq!(repeat_list(0, 3), vec![0, 0, 0]);
        assert!(equal_list(&values, &vec![3, 1, 2]) && unequal_list(&values, &vec![3]));
        set_list(&mut values, 0, 7);
        *borrow_list_mut(&mut values, -1) = 8;
        swap_list(&mut values, 0, -1);
        assert_eq!(values, vec![8, 1, 7]);
        extend_list(&mut values, &vec![4]);
        remove_list(&mut values, 1);
        assert_eq!(pop_list(&mut values), 4);
        assert_eq!(clone_list(&values), vec![8, 7]);
    }

    /// Writing through a reborrowed element of a list of exclusive references changes the referenced value, at
    /// negative and positive indices.
    #[test]
    fn stored_exclusive_references_are_reborrowed_to_their_referent() {
        let mut first = String::from("ada");
        let mut second = String::from("grace");
        let mut views: Vec<&mut String> = vec![&mut first, &mut second];
        reborrow_list_mut(&mut views, -1).push('!');
        *reborrow_list_mut(&mut views, 0) = String::from("Leiden");
        assert_eq!((first.as_str(), second.as_str()), ("Leiden", "grace!"));
    }

    /// An out-of-range read, a pop from an empty list and a failed search raise their IndexError and ValueError texts.
    #[test]
    fn list_errors_keep_their_messages() {
        assert_eq!(
            panic_message(|| get_list(&vec![1, 2], 5)).as_deref(),
            Some("IndexError: index 5 out of range for list of length 2")
        );
        assert_eq!(
            panic_message(|| pop_list(&mut Vec::<i64>::new())).as_deref(),
            Some("IndexError: pop from empty list")
        );
        assert_eq!(
            panic_message(|| index_list(&vec![1, 2], 5)).as_deref(),
            Some("ValueError: value not found in list")
        );
    }

    /// Seed lookups and formatter-bearing lookups preserve reads, writable aliases, and quoted KeyError messages.
    #[test]
    fn dictionaries_copy_values_and_report_missing_keys() {
        let mut values = empty_dict::<String, i64>();
        insert_dict(&mut values, text("a"), 1);
        insert_dict(&mut values, text("b"), 2);
        assert_eq!(length_dict(&values), 2);
        assert!(contains_dict(&values, text("a")) && !contains_dict(&values, text("zz")));
        assert_eq!(get_dict(&values, text("a")), 1);
        assert_eq!(default_dict(&values, text("zz"), 7), 7);
        assert_eq!(optional_dict(&values, text("a")), Some(1));
        assert_eq!(optional_dict(&values, text("zz")), None);
        *borrow_mut_dict(&mut values, text("b")) += 10;
        assert_eq!(get_dict_with_key_text(&values, text("b"), String::clone), 12);
        let mut keys = keys_dict(&values);
        keys.sort();
        assert_eq!(keys, vec![text("a"), text("b")]);
        let mut items = values_dict(&values);
        items.sort();
        assert_eq!(items, vec![1, 12]);
        let mut pairs = items_dict(&values);
        pairs.sort();
        assert_eq!(pairs, vec![(text("a"), 1), (text("b"), 12)]);
        assert!(equal_dict(&values, &clone_dict(&values)));
        assert!(unequal_dict(&values, &empty_dict()));
        let first = nth_dict(&values, 0);
        assert_eq!(keys_dict(&values)[0], first);
        assert_eq!(
            panic_message(|| get_dict(&values, text("zz"))).as_deref(),
            Some("KeyError: 'zz' not found in dict")
        );
        let mut target = empty_dict::<String, i64>();
        extend_dict(&mut target, &values);
        assert_eq!(target, values);

        let mut pairs = HashMap::from([((3, false), 1)]);
        let format_pair = |pair: &(i64, bool)| format!("{pair:?}");
        assert_eq!(optional_dict(&pairs, (3, false)), Some(1));
        *borrow_mut_dict_with_key_text(&mut pairs, (3, false), format_pair) += 1;
        assert_eq!(get_dict_with_key_text(&pairs, (3, false), format_pair), 2);
        assert_eq!(
            panic_message(|| get_dict_with_key_text(&pairs, (3, true), format_pair)).as_deref(),
            Some("KeyError: '(3, true)' not found in dict")
        );
    }

    /// Sets deduplicate inserts, a cursor reads in the live iteration order, and an out-of-bounds cursor raises
    /// IndexError.
    #[test]
    fn sets_keep_membership_and_cursors() {
        let mut values = empty_set::<i64>();
        insert_set(&mut values, 1);
        insert_set(&mut values, 2);
        insert_set(&mut values, 2);
        assert_eq!(length_set(&values), 2);
        assert!(contains_set(&values, 2) && !contains_set(&values, 3));
        assert!(equal_set(&values, &clone_set(&values)) && unequal_set(&values, &empty_set()));
        let first = nth_set(&values, 0);
        assert_eq!(values.iter().next().copied(), Some(first));
        assert_eq!(
            panic_message(|| nth_set(&values, 5)).as_deref(),
            Some("IndexError: set cursor outside collection")
        );
        let mut grown = empty_set::<i64>();
        extend_list_set(&mut grown, &vec![3, 3, 4]);
        extend_set(&mut grown, &values);
        assert_eq!(grown, HashSet::from([1, 2, 3, 4]));
    }

    /// Zip polling draws the left item before the right one, so a shorter right list still advances the left cursor,
    /// and a clone resumes at its own cursors.
    #[test]
    fn zip_cursors_poll_left_before_right() {
        let mut zipped = zip_lists(vec![1, 2, 3], vec![text("a"), text("b")]);
        let mut output = Vec::new();
        assert!(poll_zip(&mut zipped, &mut output));
        let copy = clone_zip(&zipped);
        assert!(poll_zip(&mut zipped, &mut output));
        assert!(!poll_zip(&mut zipped, &mut output));
        assert_eq!(output, vec![(1, text("a")), (2, text("b"))]);
        assert_eq!(zipped.left_index, 3);
        assert_eq!(zipped.right_index, 2);
        let rest: Vec<(i64, String)> = zip_lists_generator(copy).collect();
        assert_eq!(rest, vec![(2, text("b"))]);
    }
}

mod statics_and_names {
    use super::{
        HashMap, HashSet, TEST_UNIT, begin_unit_module_initialization, callable_name, end_unit_module_initialization,
        initialize_binding, panic_message, read_static_bool_in_unit, read_static_float_in_unit,
        read_static_int_in_unit, read_static_int_set_in_unit, read_static_text_in_unit,
        read_static_text_int_dict_in_unit, register_callable_name, text, write_static_bool_in_unit,
        write_static_float_in_unit, write_static_int_in_unit, write_static_int_set_in_unit, write_static_text_in_unit,
        write_static_text_int_dict_in_unit,
    };

    /// Each supported carrier keeps its current value between calls on the same unit slot.
    #[test]
    fn static_cells_persist_across_calls() {
        assert_eq!(read_static_int_in_unit(TEST_UNIT, 9001, 5), 5);
        write_static_int_in_unit(TEST_UNIT, 9001, 6);
        assert_eq!(read_static_int_in_unit(TEST_UNIT, 9001, 5), 6);
        write_static_text_in_unit(TEST_UNIT, 9002, text("t"));
        assert_eq!(read_static_text_in_unit(TEST_UNIT, 9002, text("x")), "t");
        assert_eq!(read_static_float_in_unit(TEST_UNIT, 9003, 1.5), 1.5);
        write_static_bool_in_unit(TEST_UNIT, 9004, true);
        assert!(read_static_bool_in_unit(TEST_UNIT, 9004, false));
        write_static_float_in_unit(TEST_UNIT, 9005, 2.5);
        assert_eq!(read_static_float_in_unit(TEST_UNIT, 9005, 0.0), 2.5);
        assert_eq!(
            read_static_int_set_in_unit(TEST_UNIT, 9006, HashSet::from([1])),
            HashSet::from([1])
        );
        write_static_int_set_in_unit(TEST_UNIT, 9006, HashSet::from([2]));
        assert_eq!(
            read_static_int_set_in_unit(TEST_UNIT, 9006, HashSet::new()),
            HashSet::from([2])
        );
        write_static_text_int_dict_in_unit(TEST_UNIT, 9007, HashMap::from([(text("k"), 1)]));
        assert_eq!(
            read_static_text_int_dict_in_unit(TEST_UNIT, 9007, HashMap::new()),
            HashMap::from([(text("k"), 1)])
        );
    }

    /// A repeated module claim fails during initialization and after completion.
    #[test]
    fn module_initialization_is_claimed_once() {
        assert!(begin_unit_module_initialization(TEST_UNIT, 77));
        assert!(!begin_unit_module_initialization(TEST_UNIT, 77));
        end_unit_module_initialization(TEST_UNIT, 77);
        assert!(!begin_unit_module_initialization(TEST_UNIT, 77));
    }

    /// Equal-numbered statics of two units have independent cells for each carrier.
    #[test]
    fn static_slots_are_isolated_by_unit() {
        let (loaf, program) = (0x9f3a_51c2_7e10_44d8, 0);
        write_static_int_in_unit(loaf, 0, 2);
        assert_eq!(read_static_int_in_unit(program, 0, 100), 100);
        assert_eq!(read_static_int_in_unit(loaf, 0, 0), 2);
        write_static_text_in_unit(program, 0, text("program"));
        assert_eq!(read_static_text_in_unit(loaf, 0, text("loaf")), "loaf");
        write_static_int_set_in_unit(loaf, 0, HashSet::from([3]));
        assert_eq!(read_static_int_set_in_unit(program, 0, HashSet::new()), HashSet::new());
    }

    /// Two units can each claim the same local module initialization key.
    #[test]
    fn module_initialization_is_claimed_per_unit() {
        let (loaf, program) = (0x51c2_9f3a_44d8_7e10, 0xe0aa_2b71_1f06_3c95);
        assert!(begin_unit_module_initialization(loaf, 0));
        assert!(!begin_unit_module_initialization(loaf, 0));
        assert!(begin_unit_module_initialization(program, 0));
        end_unit_module_initialization(loaf, 0);
        assert!(!begin_unit_module_initialization(loaf, 0));
    }

    /// A callable name is registered per module and address, a later registration renames it, and an unregistered
    /// pair reads `<callable>`.
    #[test]
    fn callable_names_are_scoped_by_module() {
        assert_eq!(callable_name(text("m"), 41), "<callable>");
        register_callable_name(text("m"), 41, text("first"));
        register_callable_name(text("m"), 41, text("renamed"));
        assert_eq!(callable_name(text("m"), 41), "renamed");
        assert_eq!(callable_name(text("other"), 41), "<callable>");
    }

    /// Repeated entry publishes the decorated binding and invokes its initializer only once.
    #[test]
    fn decorated_bindings_publish_once() {
        /// Count one initialization in the test unit's slot.
        fn publish() {
            write_static_int_in_unit(TEST_UNIT, 9100, read_static_int_in_unit(TEST_UNIT, 9100, 0) + 1);
        }
        let address = (publish as fn() as *const ()).addr();
        initialize_binding(text("m"), text("inst"), publish, address, 1, text("decorated"));
        initialize_binding(text("m"), text("inst"), publish, address, 1, text("decorated"));
        assert_eq!(read_static_int_in_unit(TEST_UNIT, 9100, 0), 1);
        assert_eq!(callable_name(text("m"), 1), "decorated");
    }

    /// An initializer that reenters its own decorated binding raises the recursive-initialization ValueError instead
    /// of deadlocking.
    #[test]
    fn recursive_decorated_binding_is_refused() {
        /// Initialize the `loop` binding with this function as its own publisher, so publishing reenters the claim.
        fn reenter() {
            initialize_binding(
                text("m2"),
                text("loop"),
                reenter,
                (reenter as fn() as *const ()).addr(),
                2,
                text("loop"),
            );
        }
        assert_eq!(
            panic_message(|| {
                initialize_binding(
                    text("m2"),
                    text("loop"),
                    reenter,
                    (reenter as fn() as *const ()).addr(),
                    2,
                    text("loop"),
                )
            })
            .as_deref(),
            Some("ValueError: recursive initialization of decorated callable 'loop'")
        );
    }
}

mod failures {
    use super::{
        add_newtype_sum, assert_raises_value, checked_json_result, checked_newtype_result, checked_sum_result,
        clone_carrier_payload, format_carrier, format_validation_error, make_coded_validation_error,
        make_validation_error, missing_err, missing_ok, missing_some, missing_some_with, panic_message,
        parse_newtype_int, raise_value_error, text, unexpected_some, unwrap_err, unwrap_none,
        validate_newtype_constraint,
    };

    /// Unwrapping None or an Err panics with the standard library's texts, the error formatted through Debug.
    #[test]
    fn unwraps_keep_the_standard_messages() {
        assert_eq!(
            panic_message(unwrap_none).as_deref(),
            Some("called `Option::unwrap()` on a `None` value")
        );
        assert_eq!(
            panic_message(|| unwrap_err(text("boom"))).as_deref(),
            Some("called `Result::unwrap()` on an `Err` value: \"boom\"")
        );
    }

    /// Failed Some, Ok, Err and None pattern assertions panic with the `std.testing` texts, and a custom message
    /// replaces the default text.
    #[test]
    fn pattern_assertions_keep_std_testing_messages() {
        assert_eq!(
            panic_message(missing_some).as_deref(),
            Some("assertion failed: expected Some, got None")
        );
        assert_eq!(
            panic_message(missing_ok).as_deref(),
            Some("assertion failed: expected Ok, got Err")
        );
        assert_eq!(
            panic_message(missing_err).as_deref(),
            Some("assertion failed: expected Err, got Ok")
        );
        assert_eq!(
            panic_message(unexpected_some).as_deref(),
            Some("assertion failed: expected None, got Some")
        );
        assert_eq!(panic_message(|| missing_some_with(text("why"))).as_deref(), Some("why"));
    }

    /// A raises assertion passes on the expected error category and otherwise fails naming what was raised, or with
    /// the custom message when one is given.
    #[test]
    fn raises_assertions_match_the_error_category() {
        /// Raise a ValueError with the message `bad`.
        fn value_error() {
            incan_std_primitives::errors::raise_value_error("bad");
        }
        /// Return without raising anything.
        fn quiet() {}
        assert_raises_value(value_error, text("ValueError"), String::new());
        let captured = text("captured");
        assert_raises_value(
            || -> i64 { incan_std_primitives::errors::raise_value_error(&captured) },
            text("ValueError"),
            String::new(),
        );
        assert_eq!(crate::raises_failure(value_error, text("ValueError")), None);
        let failure = crate::raises_failure(|| 7, text("ValueError"));
        assert_eq!(
            failure.as_deref(),
            Some("AssertionError: expected ValueError to be raised")
        );
        assert_eq!(
            panic_message(|| {
                if let Some(failure) = failure {
                    crate::finish_raises_failure(failure, text("custom"));
                }
            })
            .as_deref(),
            Some("AssertionError: custom")
        );
        assert_eq!(
            panic_message(|| assert_raises_value(quiet, text("ValueError"), String::new())).as_deref(),
            Some("AssertionError: expected ValueError to be raised")
        );
        assert_eq!(
            panic_message(|| assert_raises_value(value_error, text("KeyError"), String::new())).as_deref(),
            Some("AssertionError: expected KeyError to be raised, got ValueError: bad")
        );
        assert_eq!(
            panic_message(|| assert_raises_value(quiet, text("KeyError"), text("custom"))).as_deref(),
            Some("AssertionError: custom")
        );
    }

    /// Newtype parsing keeps the native error text, newtype sums wrap, checked hook results pass or panic with their
    /// context, and validation errors format with their code.
    #[test]
    fn newtype_and_validation_helpers() {
        assert_eq!(parse_newtype_int(text("12")), Ok(12));
        assert_eq!(parse_newtype_int(text("x")), Err(text("invalid digit found in string")));
        assert_eq!(add_newtype_sum(i64::MAX, 1), i64::MIN);
        assert_eq!(checked_newtype_result::<i64, String>(Ok(3), text("T"), text("hook")), 3);
        assert_eq!(checked_sum_result::<i64, String>(Ok(4), text("ctx")), 4);
        assert_eq!(
            panic_message(|| checked_sum_result::<i64, String>(Err(text("cause")), text("ctx"))).as_deref(),
            Some("ctx: cause")
        );
        validate_newtype_constraint(true, text("Port"), text("ge=1"));
        assert_eq!(checked_json_result::<i64, String>(Err(text("bad"))), Err(text("bad")));
        assert_eq!(format_validation_error(&make_validation_error(text("m"))), "m");
        assert_eq!(
            format_validation_error(&make_coded_validation_error(text("m"), text("c"))),
            "c: m"
        );
    }

    /// Carriers format through Debug, payloads clone natively, and `raise_value_error` panics as a ValueError.
    #[test]
    fn carriers_use_their_native_traits() {
        assert_eq!(format_carrier(&Some(3)), "Some(3)");
        assert_eq!(clone_carrier_payload(&text("p")), "p");
        assert_eq!(raise_value_error_message(), Some(text("ValueError: stop")));
    }

    /// Catch the panic text `raise_value_error` produces for the message `stop`.
    fn raise_value_error_message() -> Option<String> {
        panic_message(|| raise_value_error(text("stop")))
    }
}

mod models {
    use super::{
        debug_model, debug_value, deserialize_model, display_type_parameter, display_value, equal_model,
        greater_equal_model, greater_model, less_equal_model, less_model, serialize_bool, serialize_float,
        serialize_int, serialize_model, serialize_string, text, unequal_model,
    };

    #[derive(Debug, Clone, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize)]
    struct Point {
        x: i64,
        label: String,
    }

    /// Models print, compare and round-trip JSON through their derived traits, generic display drops a float's `.0`,
    /// and scalars serialize as JSON.
    #[test]
    fn model_operations_use_the_derived_traits() {
        let left = Point { x: 1, label: text("a") };
        let right = Point { x: 2, label: text("b") };
        assert_eq!(debug_model(&left), "Point { x: 1, label: \"a\" }");
        assert_eq!(debug_value(text("q")), "\"q\"");
        assert_eq!(display_value(2.0_f64), "2");
        assert_eq!(display_type_parameter(5_u8), "5");
        assert!(equal_model(&left, &left.clone()) && unequal_model(&left, &right));
        assert!(less_model(&left, &right) && less_equal_model(&left, &left));
        assert!(greater_model(&right, &left) && greater_equal_model(&right, &right));
        assert_eq!(serialize_model(&left), "{\"x\":1,\"label\":\"a\"}");
        assert_eq!(deserialize_model::<Point>(&text("{\"x\":1,\"label\":\"a\"}")), Ok(left));
        assert!(deserialize_model::<Point>(&text("{")).is_err());
        assert_eq!(serialize_int(3), "3");
        assert_eq!(serialize_float(1.5), "1.5");
        assert_eq!(serialize_bool(true), "true");
        assert_eq!(serialize_string(&text("a\"b")), "\"a\\\"b\"");
    }
}

mod frozen {
    use super::{
        freeze_list, frozen_dict_contains, frozen_dict_get, frozen_dict_keys, frozen_dict_length,
        frozen_dict_length_ref, frozen_dict_text_contains, frozen_dict_text_get, frozen_dict_text_keys,
        frozen_list_byte_items, frozen_list_items, frozen_list_length, frozen_list_length_ref, frozen_list_text_items,
        frozen_set_items, frozen_set_length, frozen_set_length_ref, frozen_set_text_items, own_static_bytes,
        panic_message, text,
    };

    /// Frozen lists and sets report their length and yield items, display texts and owned bytes in baked order.
    #[test]
    fn frozen_lists_and_sets_read_in_baked_order() {
        let list = freeze_list(vec![text("b"), text("a")]);
        assert_eq!(frozen_list_length(list), 2);
        assert_eq!(frozen_list_length_ref(&list), 2);
        assert_eq!(frozen_list_items(list), vec![text("b"), text("a")]);
        assert_eq!(
            frozen_list_text_items(freeze_list(vec![1, 2])),
            vec![text("1"), text("2")]
        );
        let bytes: incan_std_primitives::frozen::FrozenList<&'static [u8]> =
            incan_std_primitives::frozen::FrozenList::new(&[b"ab", b"c"]);
        assert_eq!(frozen_list_byte_items(bytes), vec![b"ab".to_vec(), b"c".to_vec()]);
        assert_eq!(own_static_bytes::<&'static [u8]>(b"xy"), b"xy".to_vec());
        let set = incan_std_primitives::frozen::FrozenSet::new(&[3_i64, 1]);
        assert_eq!(frozen_set_length(set), 2);
        assert_eq!(frozen_set_length_ref(&set), 2);
        assert_eq!(frozen_set_items(set), vec![3, 1]);
        assert_eq!(frozen_set_text_items(set), vec![text("3"), text("1")]);
    }

    /// Frozen dicts keep duplicate keys in baked order, text and scalar lookups take the first matching key, and a
    /// missing key raises the quoted KeyError.
    #[test]
    fn frozen_dicts_find_first_matching_keys() {
        let dict = incan_std_primitives::frozen::FrozenDict::new(&[("a", 1_i64), ("b", 2), ("a", 3)]);
        assert_eq!(frozen_dict_length(dict), 3);
        assert_eq!(frozen_dict_length_ref(&dict), 3);
        assert_eq!(frozen_dict_keys(dict), vec!["a", "b", "a"]);
        assert_eq!(frozen_dict_text_keys(dict), vec![text("a"), text("b"), text("a")]);
        assert_eq!(frozen_dict_text_get(dict, &text("b")), 2);
        assert!(frozen_dict_text_contains(dict, &text("a")) && !frozen_dict_text_contains(dict, &text("z")));
        let numbers = incan_std_primitives::frozen::FrozenDict::new(&NUMBERS);
        assert_eq!(frozen_dict_get(numbers, 2), "two");
        assert!(frozen_dict_contains(numbers, 1) && !frozen_dict_contains(numbers, 3));
        assert_eq!(
            panic_message(|| frozen_dict_get(numbers, 9)).as_deref(),
            Some("KeyError: '9' not found in dict")
        );
        assert_eq!(
            panic_message(|| frozen_dict_text_get(dict, &text("zz"))).as_deref(),
            Some("KeyError: 'zz' not found in dict")
        );
        static PAIRS: [((u8, bool), &str); 2] = [((3, true), "first"), ((3, true), "second")];
        let pairs = incan_std_primitives::frozen::FrozenDict::new(&PAIRS);
        assert_eq!(frozen_dict_get(pairs, (3, true)), "first");
        assert!(frozen_dict_contains(pairs, (3, true)));

        static TEXT_KEYS: [((&str, u8), i64); 2] = [(("first", 3), 10), (("first", 3), 20)];
        let keys = incan_std_primitives::frozen::FrozenDict::new(&TEXT_KEYS);
        let probe = (text("first"), 3);
        let same = |stored: &(&'static str, u8), probe: &(String, u8)| {
            super::super::frozen_key_text_equal(stored.0, &probe.0) && stored.1 == probe.1
        };
        assert_eq!(*super::super::borrow_frozen_dict_by(&keys, &probe, same), 10);
        assert!(super::super::frozen_dict_contains_by(&keys, &probe, same));
    }

    static NUMBERS: [(i64, &str); 2] = [(1, "one"), (2, "two")];
}

mod generator_chains {
    use super::{
        HashSet, TEST_UNIT, all_int_generator, any_int_generator, any_text_callable_generator, batch_generator,
        bool_callable_step_generator, bool_step_generator, chain_generators, count_generator, empty_generator,
        enumerate_generator, filter_bool_generator, filter_float_generator, filter_int_generator, find_int_generator,
        flat_map_int_generator, flat_map_int_generators, flat_map_int_set_generator, flat_map_text_callable_generator,
        float_callable_step_generator, float_step_generator, fold_int_generator, for_each_int_generator,
        int_callable_step_generator, int_step_generator, item_callable_step_generator, list_generator,
        map_bool_generator, map_float_generator, map_int_generator, map_text_callable_generator, once_generator,
        poll_generator, range_generator, read_static_int_in_unit, reduce_int_generator, set_generator, skip_generator,
        skip_while_int_generator, str_callable_step_generator, sum_int_generator, take_generator,
        take_while_int_generator, text, write_static_int_in_unit, zip_generators,
    };
    use incan_std_primitives::iter::Generator;

    /// Wrap an integer list in a lazy list generator.
    fn ints(values: Vec<i64>) -> Generator<i64> {
        list_generator(values)
    }

    /// Drain a generator into a list, in the order it yields.
    fn collect<T>(values: Generator<T>) -> Vec<T> {
        values.collect()
    }

    /// A range source yields one item per poll and then reports exhaustion, and once, empty and set sources yield
    /// their items.
    #[test]
    fn sources_poll_lazily() {
        let mut source = range_generator(0, 3, 1);
        let mut output = Vec::new();
        assert!(poll_generator(&mut source, &mut output));
        assert!(poll_generator(&mut source, &mut output));
        assert!(poll_generator(&mut source, &mut output));
        assert!(!poll_generator(&mut source, &mut output));
        assert_eq!(output, vec![0, 1, 2]);
        assert_eq!(collect(once_generator(5)), vec![5]);
        assert_eq!(collect(empty_generator::<i64>()), Vec::<i64>::new());
        let mut from_set = collect(set_generator(HashSet::from([1, 2])));
        from_set.sort();
        assert_eq!(from_set, vec![1, 2]);
    }

    /// Take, skip, batch, chain, enumerate, zip, while, filter and map adapters keep source order and their limits,
    /// and a negative take yields nothing.
    #[test]
    fn adapters_keep_their_order_and_limits() {
        crate::generator_callback_value_tests::assert_adapters();
        assert_eq!(collect(take_generator(ints(vec![1, 2, 3]), 2)), vec![1, 2]);
        assert_eq!(collect(take_generator(ints(vec![1, 2, 3]), -1)), Vec::<i64>::new());
        assert_eq!(collect(skip_generator(ints(vec![1, 2, 3]), 1)), vec![2, 3]);
        assert_eq!(
            collect(batch_generator(ints(vec![1, 2, 3]), 2)),
            vec![vec![1, 2], vec![3]]
        );
        assert_eq!(collect(chain_generators(ints(vec![1]), ints(vec![2]))), vec![1, 2]);
        assert_eq!(collect(enumerate_generator(ints(vec![7, 8]))), vec![(0, 7), (1, 8)]);
        assert_eq!(
            collect(zip_generators(ints(vec![1, 2, 3]), ints(vec![4, 5]))),
            vec![(1, 4), (2, 5)]
        );
        assert_eq!(
            collect(take_while_int_generator(ints(vec![1, 2, 5, 1]), |v| v < 3)),
            vec![1, 2]
        );
        assert_eq!(
            collect(skip_while_int_generator(ints(vec![1, 2, 5, 1]), |v| v < 3)),
            vec![5, 1]
        );
        assert_eq!(
            collect(filter_int_generator(ints(vec![1, 2, 3, 4]), |v| v % 2 == 0)),
            vec![2, 4]
        );
        assert_eq!(
            collect(filter_float_generator(list_generator(vec![1.0, -1.0]), |v| v > 0.0)),
            vec![1.0]
        );
        assert_eq!(
            collect(filter_bool_generator(list_generator(vec![true, false]), |v| v)),
            vec![true]
        );
        assert_eq!(collect(map_int_generator(ints(vec![1, 2]), |v| v * 10)), vec![10, 20]);
        assert_eq!(
            collect(map_float_generator(list_generator(vec![1.5]), |v| v * 2.0)),
            vec![3.0]
        );
        assert_eq!(
            collect(map_bool_generator(list_generator(vec![true]), |v| !v)),
            vec![false]
        );
    }

    /// Step, flat-map and callable expansions yield each item's expansion in source order, for every carrier they
    /// accept.
    #[test]
    fn expansions_draw_each_step_when_polled() {
        assert_eq!(
            collect(int_step_generator(ints(vec![1, 2]), |v| ints(vec![v, v]))),
            vec![1, 1, 2, 2]
        );
        assert_eq!(
            collect(float_step_generator(list_generator(vec![1.0]), once_generator)),
            vec![1.0]
        );
        assert_eq!(
            collect(bool_step_generator(list_generator(vec![true]), once_generator)),
            vec![true]
        );
        assert_eq!(
            collect(flat_map_int_generator(ints(vec![1, 2]), |v| vec![v; 2])),
            vec![1, 1, 2, 2]
        );
        assert_eq!(
            collect(flat_map_int_generators(ints(vec![2]), |v| ints(vec![v, v + 1]))),
            vec![2, 3]
        );
        assert_eq!(
            collect(flat_map_int_set_generator(ints(vec![4]), |v| HashSet::from([v]))),
            vec![4]
        );
        let step: fn(i64) -> Generator<i64> = |v| ints(vec![v * 2]);
        assert_eq!(collect(int_callable_step_generator(ints(vec![1, 2]), step)), vec![2, 4]);
        let text_step: fn(String) -> Generator<usize> = |v| once_generator(v.len());
        assert_eq!(
            collect(str_callable_step_generator(list_generator(vec![text("ab")]), text_step)),
            vec![2]
        );
        let float_step: fn(f64) -> Generator<f64> = once_generator;
        assert_eq!(
            collect(float_callable_step_generator(list_generator(vec![2.5]), float_step)),
            vec![2.5]
        );
        let bool_step: fn(bool) -> Generator<bool> = once_generator;
        assert_eq!(
            collect(bool_callable_step_generator(list_generator(vec![false]), bool_step)),
            vec![false]
        );
        let item_step: fn((i64, i64)) -> Generator<i64> = |(a, b)| ints(vec![a + b]);
        assert_eq!(
            collect(item_callable_step_generator(list_generator(vec![(1, 2)]), item_step)),
            vec![3]
        );
        let map: fn(String) -> usize = |v| v.len();
        assert_eq!(
            collect(map_text_callable_generator(list_generator(vec![text("abc")]), map)),
            vec![3]
        );
        let expand: fn(String) -> Vec<char> = |v| v.chars().collect();
        assert_eq!(
            collect(flat_map_text_callable_generator(
                list_generator(vec![text("ab")]),
                expand
            )),
            vec!['a', 'b']
        );
    }

    /// Generator consumers preserve their source order and visit each assigned slot.
    #[test]
    fn consumers_drain_in_order() {
        crate::generator_callback_value_tests::assert_consumers();
        assert_eq!(count_generator(ints(vec![1, 2, 3])), 3);
        assert_eq!(sum_int_generator(ints(vec![1, 2, 3])), 6);
        assert_eq!(fold_int_generator(ints(vec![1, 2, 3]), 10, |a, b| a - b), 4);
        assert_eq!(reduce_int_generator(ints(vec![1, 2, 3]), 0, |a, b| a + b), 6);
        assert!(any_int_generator(ints(vec![1, 2]), |v| v == 2));
        assert!(!all_int_generator(ints(vec![1, 2]), |v| v == 2));
        assert_eq!(find_int_generator(ints(vec![1, 2, 3]), |v| v > 1), Some(2));
        assert_eq!(find_int_generator(ints(vec![1]), |v| v > 1), None);
        let check: fn(String) -> bool = |v| v == "b";
        assert!(any_text_callable_generator(
            list_generator(vec![text("a"), text("b")]),
            check
        ));
        for_each_int_generator(ints(vec![9130, 9131]), |slot| {
            write_static_int_in_unit(TEST_UNIT, slot, slot)
        });
        assert_eq!(read_static_int_in_unit(TEST_UNIT, 9131, 0), 9131);
    }
}

mod async_entries {
    use super::{
        TEST_UNIT, race_pair, read_static_int_in_unit, run_async_entry, run_future_entry, run_result_future_entry,
        text, write_static_int_in_unit,
    };

    /// Run successful and failing futures on the canonical executor and observe a unit entry's effect.
    #[test]
    fn future_entries_run_on_the_canonical_executor() {
        run_future_entry(async {});
        assert_eq!(run_result_future_entry::<String, _>(async { Ok(()) }), Ok(()));
        assert_eq!(
            run_result_future_entry(async { Err(text("failed")) }),
            Err(text("failed"))
        );
        /// Mark the unit entry as executed.
        fn entry() {
            write_static_int_in_unit(TEST_UNIT, 9200, 1);
        }
        run_async_entry(entry);
        assert_eq!(read_static_int_in_unit(TEST_UNIT, 9200, 0), 1);
    }

    /// Equally ready race arms select the one written first.
    #[test]
    fn races_return_the_first_arm_in_source_order() {
        let winner = run_result_future_entry::<String, _>(async {
            let first: fn(i64) -> i64 = |v| v + 1;
            let second: fn(i64) -> i64 = |v| v + 100;
            let result = race_pair(async { 1_i64 }, first, async { 2_i64 }, second).await;
            write_static_int_in_unit(TEST_UNIT, 9201, result);
            Ok(())
        });
        assert_eq!(winner, Ok(()));
        assert_eq!(read_static_int_in_unit(TEST_UNIT, 9201, 0), 2);
    }
}
