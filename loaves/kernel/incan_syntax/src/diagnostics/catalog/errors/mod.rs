//! Named constructors for every hard error the Incan compiler can emit.
//!
//! Each function returns a fully-formed [`crate::diagnostics::CompileError`] with an appropriate severity,
//! human-readable message, and — where helpful — contextual notes and actionable hints.
//!
//! # Submodules
//!
//! | Module        | Scope                                                    |
//! |---------------|----------------------------------------------------------|
//! | `types`       | Type-system and semantic errors (traits, derives…)       |
//! | `syntax`      | Parser and lexer diagnostics                             |
//! | `modules`     | Module/import resolution errors                          |
//! | `const_eval`  | Const-expression evaluation & builtin calls              |
//! | `rust_module` | Retired Rust interop surface diagnostics (RFC 171)      |
//! | `assignments` | Assignment compatibility and borrowed collection replacement |
//! | `bound_static_calls` | Unsupported static lookup through native trait bounds |
//! | `c_abi`       | Checked C ABI diagnostics (RFC 116)                      |
//! | `capability_requirements` | Types lacking a derive or task capability a program needs of them |
//! | `derive_contract` | Derive requirements and conflicts, dunder signatures, receivers of static methods |
//! | `patterns_and_bounds` | Match-pattern literals, list-method forms, bounds owed to bounded nominals |

mod assignments;
mod bound_static_calls;
mod c_abi;
mod capability_requirements;
mod const_eval;
mod derive_contract;
mod modules;
mod patterns_and_bounds;
mod rust_module;
mod syntax;
mod types;

pub use types::capability_reserved_namespace;
pub use types::{
    bare_callable_signature, duplicate_callable_adoption, invalid_callable_signature, removed_callable_trait,
};

pub use assignments::{chained_assignment_value_has_no_one_type, iterated_place_replacement};
pub use bound_static_calls::rust_bound_static_call;
pub use c_abi::{public_checked_c_call_requires_private_bridge, scoped_c_string_view_escapes};
pub use capability_requirements::{
    AUTOMATIC_DERIVE_FIELD_CODE, DerivedMember, ENTRY_ERROR_REPORT_CODE, EqualityOwner, HASHED_COLLECTION_MEMBER_CODE,
    HashRemedy, HashedCollectionRole, TASK_ARGUMENT_CODE, TaskArgument, UnhashedUnionMember, argument_is_not_a_task,
    collection_member_lacks_hash_derives, entry_error_lacks_debug, json_stringify_value_lacks_serialize,
    member_type_has_no_json_form, member_type_lacks_automatic_derives, member_type_lacks_json_protocol,
    native_field_clone_not_retained, native_tuple_field_copy_not_retained, type_argument_lacks_hash_derives,
    union_key_member_not_hashed_yet,
};
pub use const_eval::{
    builtin_arity, builtin_bool_type_not_supported, builtin_expects_iterable, builtin_expects_list,
    builtin_list_element_type_not_supported, builtin_max_arity, builtin_zip_argument_not_supported,
    call_site_const_inference_unresolved, call_site_type_inference_unresolved, const_binary_op_not_supported,
    const_compare_incompatible, const_dependency_cycle, const_empty_dict_type_inference,
    const_empty_list_type_inference, const_empty_set_type_inference, const_expression_not_allowed,
    const_indexing_requires_string, const_logical_op_requires_bool, const_missing_type_annotation,
    const_mutable_collection_annotation, const_newtype_integer_not_known, const_newtype_integer_out_of_range,
    const_newtype_requires_validation, const_non_const_name, const_none_requires_option, const_none_type_inference,
    const_operator_not_allowed, const_rust_item_not_constant, const_rust_metadata_unavailable, const_self_not_allowed,
    const_slice_component_requires_int, const_slice_step_zero, const_slicing_requires_string,
    const_string_index_out_of_range, const_string_index_requires_int, const_unary_op_not_supported, const_zero_divisor,
    constructor_single_arg_required, empty_collection_source_has_no_type, explicit_call_site_type_args_not_supported,
    explicit_type_arg_arity, frozen_collection_has_no_constructor,
};
pub use derive_contract::{
    derive_member_lacks_derive, derive_not_applicable, derive_requires_derive, dunder_conflicts_with_derive,
    dunder_signature_mismatch, operator_not_provided, receiver_on_static_method, sorted_element_not_ordered,
};
pub use modules::source_module_outside_root;
pub use modules::{
    cannot_read_file, circular_import, duplicate_library_export, import_link_loop, import_made_private,
    import_not_exported, import_not_exported_by_module, import_not_reexported_by_namespace,
    invalid_std_testing_marker_metadata, library_pub_reexport_requires_from, library_reexport_unknown_module,
    namespace_member_not_found, project_library_lists_no_program_entries, pub_library_import_name_collision,
    pub_library_module_member_ambiguous, pub_library_module_not_found, pub_library_symbol_not_exported,
    pub_library_symbol_requires_features, python_import_unsupported, qualified_name_head_not_namespace,
    qualified_type_names_surface_type, qualified_type_not_declared, qualified_type_root_not_a_module,
    retired_rust_import_path, rust_crate_not_declared, rust_crate_root_used_as_type, rust_item_not_in_crate,
    rust_item_not_public, rust_item_without_admitted_facts, soft_keyword_requires_import, source_module_not_found,
    std_root_member_not_exported, stdlib_import_not_exported, unknown_pub_library, unknown_stdlib_module,
    unsupported_rust_core_alloc,
};
pub use patterns_and_bounds::{
    comprehension_element_copy_missing_clone_bound, list_method_argument_count, nominal_type_argument_missing_bound,
    pattern_arity_mismatch, pattern_literal_not_matchable, pattern_literal_type_mismatch,
};
pub use rust_module::{retired_rust_allow, retired_rust_extern, retired_rust_module};
pub(crate) use syntax::applies_in_embedded_fragments;
pub use syntax::{
    BidirectionalControlContext, PubImportForm, RustImportForm, annotated_chained_assignment,
    bidirectional_control_in_source, closure_params_must_be_identifiers,
    conditional_expression_in_fstring_interpolation, control_character_in_code, declaration_without_value,
    decorator_path_expected, decorators_on_fields_not_supported, decorators_on_properties_not_supported,
    duplicate_field_metadata_key, empty_fstring_interpolation, empty_index_not_allowed, enum_variant_assigned_values,
    enum_variant_contains_dots, enum_variant_mapped_values, enum_variant_type_annotations, expected_declaration,
    expected_expression, expected_identifier, expected_pattern, expected_string_literal, expected_token,
    expected_token_message, expected_variant_name_after_dot, field_alias_as_conflict,
    fstring_format_spec_trailing_text, fstring_interpolation_trailing_token, import_list_empty,
    import_path_expected_separator_after_super, inconsistent_indentation, invalid_assignment_target,
    invalid_compound_assignment_target, invalid_decimal_literal, invalid_dict_spread_marker,
    invalid_field_metadata_value, invalid_float_literal, invalid_hex_escape, invalid_integer_literal,
    invalid_list_spread_marker, invalid_receiver, invalid_tuple_assignment_target, malformed_unicode_scalar_escape,
    method_decl_expected_body, method_trait_target_after_return_type, non_ascii_in_byte_string,
    property_decl_expected_body, property_modifiers_not_supported, property_parameters_not_supported,
    pub_import_expected_namespace_separator, pub_modifier_not_allowed_on_import,
    pub_modifier_not_allowed_on_trait_method, pub_reexport_only_allowed_in_src_modules, reserved_keyword_name,
    retired_source_import_root, rust_import_dot_notation, rust_import_features_require_version,
    set_literal_spread_not_supported, static_missing_initializer, static_missing_type_annotation,
    static_only_allowed_at_module_scope, stray_carriage_return, unexpected_bang, unexpected_character,
    unexpected_token, unknown_field_metadata_key, unmatched_closing_bracket, unmatched_right_brace_in_fstring,
    unsupported_fstring_format_specifier, unterminated_byte_string, unterminated_byte_string_newline,
    unterminated_escape_sequence, unterminated_fstring, unterminated_fstring_escape, unterminated_string,
    unterminated_string_newline,
};
pub use types::module_used_as_value;
pub use types::unsliceable_type;
pub use types::{
    AmbiguousMethodBound, AmbiguousMethodFixes, DisplayPosition, GenericBoundTarget, MutArgumentPlace,
    MutParameterChange, MutParameterCopy, MutParameterLabel, NativeCalleeGap, ReadOnlyScrutinee, SelfMutation,
    StoredTypeParamOwner, TakenListReuse, TypeArgumentOrigin, UndebuggableValue, UnprintableValue, UntakeableIterable,
    alias_collides_with_builtin, alias_collides_with_canonical, alias_collides_with_method,
    alias_not_supported_on_class, ambiguous_import_binding, ambiguous_interop_adapter_short_name,
    ambiguous_trait_method_call, assignment_type_mismatch, async_call_without_await, async_fixture_invalid_yield_shape,
    async_fixture_requires_yield, async_fixture_yield_requires_value, await_outside_async,
    awaitable_adoption_not_realized, awaitable_future_bridge_blocked, borrowed_value_needs_explicit_clone,
    borrowed_value_without_clone, break_outside_loop, break_value_requires_loop_expression, bytes_and_text_operands,
    call_argument_type_mismatch, call_unpack_without_rest, callable_marker_not_supported,
    caller_visible_mut_parameter_held, caller_visible_mut_parameter_rebinding, cannot_compare,
    cannot_instantiate_trait, cannot_order, canonical_not_supported_on_class, capability_description_must_be_text,
    capability_description_required, capability_requirement_not_a_capability, capability_requirement_not_a_reference,
    capability_requirement_unresolved, capturing_callable_in_function_slot, change_through_binding_of_read_only_place,
    change_through_closure_capture, collection_annotation_requires_type_arguments,
    collection_literal_has_no_one_member, concrete_method_requires_body, conflicting_interop_edge,
    conflicting_method_overload, conflicting_type_argument_bindings, const_reassignment_suggests_static,
    constrained_scalar_value, continue_outside_loop, cross_trait_method_collision, decorator_factory_not_callable,
    decorator_not_callable, decorator_result_not_callable, decorator_type_argument_not_supported,
    dependency_default_unavailable, derive_module_missing_derives, derive_wrong_kind,
    description_not_supported_on_class, direct_recursive_class_field, duplicate_alias, duplicate_binding,
    duplicate_call_argument, duplicate_constructor_field, duplicate_definition, duplicate_field_in_call,
    duplicate_interop_edge, duplicate_pattern_field, duplicate_rest_parameter, duplicate_trait_instantiation,
    duplicate_trait_requires_field, duplicate_type_token_overload, element_has_no_printed_form, empty_alias,
    empty_field_rename, field_rename_claimed_twice, field_rename_still_declared, field_type_mismatch,
    fixture_timeout_config_not_supported, for_pattern_expects_tuple_item, for_pattern_rust_shape_unverified,
    generator_requires_yield, generator_return_value_not_supported, generator_yield_requires_value,
    generic_bound_names_another_declaration, generic_bound_not_satisfied, generic_function_reference,
    generic_literal_argument_leaves_type_param_open, hash_method_through_hash_bound,
    immutable_argument_to_mut_parameter, immutable_builtin_redefinition, implicit_newtype_coercion_disabled,
    imported_static_reassignment_not_allowed, incomparable_integer_types, incompatible_error_type, index_type_mismatch,
    index_value_type_mismatch, interop_adapter_arity_mismatch, interop_adapter_input_mismatch,
    interop_adapter_output_mismatch, interop_adapter_ref_must_be_name_or_member, interop_adapter_wrong_owner,
    interop_block_requires_rusttype, interop_from_adapter_requires_associated_callable,
    interop_try_adapter_requires_result_or_option, interop_via_adapter_must_be_infallible, invalid_earlier_field_name,
    invalid_made_private_annotation, invalid_newtype_validation_hook, invalid_rest_parameter_order,
    invalid_testing_marker_annotation, iterator_method_on_an_iterable, json_value_index_type_mismatch,
    kept_dict_lookup_value_cannot_be_copied, list_append_requires_clone, list_clone_requires_clone,
    list_concat_requires_clone, list_extend_requires_clone, list_repeat_requires_clone,
    local_partial_method_target_refused, local_partial_type_param_unfixed, loop_cannot_take_items,
    loop_expression_requires_break, method_decorator_receiver_mut_mismatch, method_decorator_receiver_not_planned,
    method_decorator_receiver_spelling, missing_field, missing_method, missing_required_argument,
    missing_required_constructor_field, missing_return_type, missing_rust_associated_type, missing_trait_method,
    missing_trait_property, mixed_width_integer_arithmetic, module_not_callable, module_private_method,
    mut_marker_on_copied_scalar, mutable_c_borrow_requires_mut, mutable_callable_lent_shared,
    mutable_rust_borrow_requires_mut, mutation_without_mut, named_pattern_not_supported,
    native_attribute_argument_not_scalar, native_attribute_argument_unsupported, newtype_coercion_cycle,
    newtype_constructor_shape, no_overload_accepts_call, nominal_rust_trait_adoption_unsupported,
    nominal_rust_trait_method_unsupported, non_exhaustive_match, not_hashable, not_indexable,
    operator_has_no_type_parameter_bound, pattern_alternation_binding_mismatch,
    pattern_alternation_binding_mutability_mismatch, pattern_alternation_binding_type_mismatch,
    positional_constructor_args_not_supported, positional_pattern_not_supported, private_class_constructor_field,
    private_field, private_method, private_property, property_called_as_method, protected_builtin_binding,
    pub_modifier_not_allowed_on_language_hook, pub_modifier_not_allowed_on_trait_implementation,
    reassignment_without_mut, record_member_identity_collision, regular_enum_variant_value_not_allowed,
    renamed_from_not_supported_on_class, reserved_compiler_name, reserved_root_namespace,
    rest_parameter_default_not_allowed, result_wrapped_fallible_iterator_requires_local, return_type_mismatch,
    route_handler_parameter_unbound, route_handler_return_not_response, route_payload_without_json_form,
    rust_argument_type_mismatch, rust_associated_item_metadata_unavailable, rust_borrow_spelling,
    rust_borrow_without_lifetime_contract, rust_callback_capture_missing_auto_trait, rust_callee_not_selected,
    rust_constructor_metadata_unavailable, rust_derive_conflicts_with_trait_adoption, rust_derive_invalid_arg,
    rust_derive_rejects_named_args, rust_derive_requires_positional_arg, rust_derive_unresolved,
    rust_derive_unsupported_attachment, rust_derive_unsupported_rusttype, rust_item_shape_not_supported,
    rust_owner_type_args_not_inferred, rust_receiver_const_generics_not_supported, rust_thread_safety_evidence_missing,
    rust_trait_evidence_missing, rust_trait_method_not_declared, rust_trait_receiver_mode_unavailable,
    rust_unsafe_call_not_supported, rusttype_foreign_trait_impl_orphan, rusttype_forwarding_generic_trait_blocked,
    rusttype_forwarding_requires_metadata, rusttype_forwarding_trait_not_implemented, rusttype_requires_rust_backing,
    self_mutation_requires_mut_self, self_mutation_without_mut, shared_collection_index_assignment,
    shared_native_field_to_mut_parameter, static_dependency_cycle, static_initializer_requires_earlier_static,
    static_initializer_static_write_not_allowed, static_type_cannot_be_shared, static_value_cannot_be_copied,
    store_reserved_model_field, stored_callable_capture_not_thread_safe, string_index_assignment_not_allowed,
    supertrait_bound_arity_mismatch, supertrait_bound_invalid, supertrait_bound_not_trait, supertrait_cycle,
    supertrait_method_ambiguity, supertrait_property_ambiguity, supertrait_requires_conflict, taken_list_used_again,
    testing_marker_runtime_call_not_supported, trait_adoption_bound_arity_mismatch, trait_conflict,
    trait_default_requires_clone, trait_method_signature_mismatch, trait_not_implemented,
    trait_property_body_not_supported, trait_property_conflict, trait_property_signature_mismatch,
    trait_required_field_type_mismatch, trait_requires_missing_field, trait_type_nested_in_annotation_unsupported,
    trait_typed_field_annotation_unsupported, trait_typed_local_annotation_unsupported, try_on_non_result,
    try_without_result_return, tuple_annotation_requires_element_types, tuple_field_assignment,
    tuple_index_out_of_bounds, tuple_index_requires_int_literal, tuple_unpack_count_mismatch,
    tuple_unpack_expects_tuple_value, tuple_unpack_rust_shape_unverified, type_constructor_unavailable, type_mismatch,
    type_name_used_as_value, type_param_not_determined, type_param_not_stored, type_parameter_method_not_declared,
    type_token_operation_not_supported, uncopyable_argument_to_mut_parameter, unknown_decorator, unknown_derive,
    unknown_keyword_argument, unknown_match_constructor_pattern, unknown_symbol, unknown_type_parameter_candidate,
    unsafe_top_level_partial_preset, unsupported_decode_errors_policy, unsupported_text_encoding,
    user_defined_decorator_unsupported_target, validate_derive_disallows_raw_construction,
    validate_derive_invalid_validate_signature, validate_derive_missing_validate_method,
    validation_error_constructor_shape, value_clone_requires_clone, value_enum_duplicate_value,
    value_enum_literal_type_mismatch, value_enum_reserved_generated_name, value_enum_type_params_not_supported,
    value_enum_variant_missing_value, value_enum_variant_payload_not_allowed, value_has_no_debug_form,
    value_has_no_printed_form, value_not_callable, writable_binding_of_copied_element,
    writable_binding_of_read_only_place, yield_outside_generator,
};
pub use types::{CallableDefaultRemedy, with_callable_default_remedy};
pub use types::{HookUse, ImmutableBinding, change_through_immutable_binding};
pub use types::{
    absent_payload_needs_context, binding_without_type, expression_type_not_inferred, expression_without_type,
    local_type_not_inferred, trait_used_as_type_argument,
};
pub use types::{bare_generic_parent_arity, inherited_field_redeclaration, inherited_receiver_requires_parent};
