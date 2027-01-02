//! Type-system and semantic errors.
//!
//! Diagnostics raised during type checking: mismatches, missing implementations, trait conformance, field/alias
//! validation, mutability, and pattern matching.

use crate::ast::Span;
use incan_lang::lang::builtins::{self, BuiltinFnId};
use incan_lang::lang::conventions;
use incan_lang::lang::derives::{self, DeriveId};
use incan_lang::lang::types::collections::{self, CollectionTypeId};

use crate::diagnostics::CompileError;

mod constructors_and_collections;
mod display_and_capabilities;
mod fields_and_aliases;
mod mismatches_and_functions;
mod mutability;
mod symbols_and_decorators;
mod trait_errors;

pub use trait_errors::{
    bare_callable_signature, duplicate_callable_adoption, invalid_callable_signature, removed_callable_trait,
};

pub use constructors_and_collections::{
    TakenListReuse, UntakeableIterable, collection_annotation_requires_type_arguments,
    collection_literal_has_no_one_member, duplicate_constructor_field, duplicate_field_in_call,
    duplicate_pattern_field, generic_literal_argument_leaves_type_param_open, index_type_mismatch,
    index_value_type_mismatch, json_value_index_type_mismatch, list_append_requires_clone, list_clone_requires_clone,
    list_concat_requires_clone, list_extend_requires_clone, list_repeat_requires_clone, loop_cannot_take_items,
    missing_required_constructor_field, named_pattern_not_supported, newtype_constructor_shape, not_indexable,
    pattern_alternation_binding_mismatch, pattern_alternation_binding_mutability_mismatch,
    pattern_alternation_binding_type_mismatch, positional_constructor_args_not_supported,
    positional_pattern_not_supported, private_class_constructor_field, string_index_assignment_not_allowed,
    taken_list_used_again, tuple_annotation_requires_element_types, tuple_index_out_of_bounds,
    tuple_index_requires_int_literal, unknown_match_constructor_pattern, value_clone_requires_clone,
};
pub use display_and_capabilities::capability_reserved_namespace;
pub use display_and_capabilities::{
    DisplayPosition, UndebuggableValue, UnprintableValue, capability_description_must_be_text,
    capability_description_required, capability_requirement_not_a_capability, capability_requirement_not_a_reference,
    capability_requirement_unresolved, conflicting_type_argument_bindings, element_has_no_printed_form,
    for_pattern_expects_tuple_item, for_pattern_rust_shape_unverified, hash_method_through_hash_bound,
    iterator_method_on_an_iterable, tuple_field_assignment, tuple_unpack_count_mismatch,
    tuple_unpack_expects_tuple_value, tuple_unpack_rust_shape_unverified, type_param_not_determined,
    type_parameter_method_not_declared, value_has_no_debug_form, value_has_no_printed_form,
};
pub use fields_and_aliases::unsliceable_type;
pub use fields_and_aliases::{
    NativeCalleeGap, alias_collides_with_builtin, alias_collides_with_canonical, alias_collides_with_method,
    alias_not_supported_on_class, ambiguous_interop_adapter_short_name, awaitable_future_bridge_blocked,
    bare_generic_parent_arity, canonical_not_supported_on_class, conflicting_interop_edge,
    description_not_supported_on_class, direct_recursive_class_field, duplicate_alias, duplicate_interop_edge,
    empty_alias, empty_field_rename, field_rename_claimed_twice, field_rename_still_declared,
    inherited_field_redeclaration, inherited_receiver_requires_parent, interop_adapter_arity_mismatch,
    interop_adapter_input_mismatch, interop_adapter_output_mismatch, interop_adapter_ref_must_be_name_or_member,
    interop_adapter_wrong_owner, interop_block_requires_rusttype, interop_from_adapter_requires_associated_callable,
    interop_try_adapter_requires_result_or_option, interop_via_adapter_must_be_infallible, invalid_earlier_field_name,
    invalid_made_private_annotation, missing_field, missing_method, module_private_method,
    nominal_rust_trait_adoption_unsupported, nominal_rust_trait_method_unsupported, private_field, private_method,
    private_property, property_called_as_method, renamed_from_not_supported_on_class,
    rust_associated_item_metadata_unavailable, rust_borrow_without_lifetime_contract, rust_callee_not_selected,
    rust_constructor_metadata_unavailable, rust_item_shape_not_supported, rust_owner_type_args_not_inferred,
    rust_receiver_const_generics_not_supported, rust_thread_safety_evidence_missing, rust_trait_method_not_declared,
    rust_trait_receiver_mode_unavailable, rust_unsafe_call_not_supported, rusttype_foreign_trait_impl_orphan,
    rusttype_forwarding_generic_trait_blocked, rusttype_forwarding_requires_metadata,
    rusttype_forwarding_trait_not_implemented, rusttype_requires_rust_backing,
};
pub use mismatches_and_functions::module_used_as_value;
pub use mismatches_and_functions::{
    CallableDefaultRemedy, absent_payload_needs_context, binding_without_type, expression_type_not_inferred,
    expression_without_type, local_type_not_inferred, trait_used_as_type_argument, with_callable_default_remedy,
};
pub use mismatches_and_functions::{
    assignment_type_mismatch, async_call_without_await, async_fixture_invalid_yield_shape,
    async_fixture_requires_yield, async_fixture_yield_requires_value, await_outside_async,
    borrowed_value_needs_explicit_clone, borrowed_value_without_clone, break_outside_loop,
    break_value_requires_loop_expression, bytes_and_text_operands, call_argument_type_mismatch,
    constrained_scalar_value, continue_outside_loop, derive_module_missing_derives, derive_wrong_kind,
    duplicate_type_token_overload, field_type_mismatch, fixture_timeout_config_not_supported, generator_requires_yield,
    generator_return_value_not_supported, generator_yield_requires_value, generic_function_reference,
    incomparable_integer_types, incompatible_error_type, local_partial_type_param_unfixed,
    loop_expression_requires_break, missing_return_type, mixed_width_integer_arithmetic, module_not_callable,
    result_wrapped_fallible_iterator_requires_local, return_type_mismatch, rust_argument_type_mismatch,
    testing_marker_runtime_call_not_supported, try_on_non_result, try_without_result_return, type_mismatch,
    type_name_used_as_value, type_token_operation_not_supported, unknown_derive, value_not_callable,
    yield_outside_generator,
};
pub use mutability::{
    HookUse, ImmutableBinding, MutArgumentPlace, MutParameterChange, MutParameterCopy, MutParameterLabel,
    ReadOnlyScrutinee, SelfMutation, caller_visible_mut_parameter_held, caller_visible_mut_parameter_rebinding,
    capturing_callable_in_function_slot, change_through_binding_of_read_only_place, change_through_closure_capture,
    change_through_immutable_binding, const_reassignment_suggests_static, immutable_argument_to_mut_parameter,
    imported_static_reassignment_not_allowed, local_partial_method_target_refused, mutable_c_borrow_requires_mut,
    mutable_callable_lent_shared, mutable_rust_borrow_requires_mut, mutation_without_mut, non_exhaustive_match,
    reassignment_without_mut, rust_callback_capture_missing_auto_trait, self_mutation_requires_mut_self,
    self_mutation_without_mut, shared_collection_index_assignment, shared_native_field_to_mut_parameter,
    static_dependency_cycle, static_initializer_requires_earlier_static, static_initializer_static_write_not_allowed,
    stored_callable_capture_not_thread_safe, uncopyable_argument_to_mut_parameter, writable_binding_of_copied_element,
    writable_binding_of_read_only_place,
};
pub use symbols_and_decorators::{
    StoredTypeParamOwner, ambiguous_import_binding, call_unpack_without_rest, decorator_factory_not_callable,
    decorator_not_callable, decorator_result_not_callable, decorator_type_argument_not_supported,
    dependency_default_unavailable, duplicate_binding, duplicate_call_argument, duplicate_definition,
    duplicate_rest_parameter, immutable_builtin_redefinition, implicit_newtype_coercion_disabled,
    invalid_newtype_validation_hook, invalid_rest_parameter_order, invalid_testing_marker_annotation,
    method_decorator_receiver_mut_mismatch, method_decorator_receiver_not_planned, method_decorator_receiver_spelling,
    missing_required_argument, mut_marker_on_copied_scalar, native_attribute_argument_not_scalar,
    native_attribute_argument_unsupported, newtype_coercion_cycle, protected_builtin_binding,
    record_member_identity_collision, regular_enum_variant_value_not_allowed, reserved_compiler_name,
    reserved_root_namespace, rest_parameter_default_not_allowed, route_handler_parameter_unbound,
    route_handler_return_not_response, route_payload_without_json_form, rust_borrow_spelling,
    store_reserved_model_field, type_param_not_stored, unknown_decorator, unknown_keyword_argument, unknown_symbol,
    unknown_type_parameter_candidate, unsafe_top_level_partial_preset, unsupported_decode_errors_policy,
    unsupported_text_encoding, user_defined_decorator_unsupported_target, validation_error_constructor_shape,
    value_enum_duplicate_value, value_enum_literal_type_mismatch, value_enum_reserved_generated_name,
    value_enum_type_params_not_supported, value_enum_variant_missing_value, value_enum_variant_payload_not_allowed,
};
pub use trait_errors::{
    AmbiguousMethodBound, AmbiguousMethodFixes, GenericBoundTarget, TypeArgumentOrigin, ambiguous_trait_method_call,
    awaitable_adoption_not_realized, callable_marker_not_supported, cannot_compare, cannot_instantiate_trait,
    cannot_order, concrete_method_requires_body, conflicting_method_overload, cross_trait_method_collision,
    duplicate_trait_instantiation, duplicate_trait_requires_field, generic_bound_names_another_declaration,
    generic_bound_not_satisfied, kept_dict_lookup_value_cannot_be_copied, missing_rust_associated_type,
    missing_trait_method, missing_trait_property, no_overload_accepts_call, not_hashable,
    operator_has_no_type_parameter_bound, pub_modifier_not_allowed_on_language_hook,
    pub_modifier_not_allowed_on_trait_implementation, rust_derive_conflicts_with_trait_adoption,
    rust_derive_invalid_arg, rust_derive_rejects_named_args, rust_derive_requires_positional_arg,
    rust_derive_unresolved, rust_derive_unsupported_attachment, rust_derive_unsupported_rusttype,
    rust_trait_evidence_missing, static_type_cannot_be_shared, static_value_cannot_be_copied,
    supertrait_bound_arity_mismatch, supertrait_bound_invalid, supertrait_bound_not_trait, supertrait_cycle,
    supertrait_method_ambiguity, supertrait_property_ambiguity, supertrait_requires_conflict,
    trait_adoption_bound_arity_mismatch, trait_conflict, trait_default_requires_clone, trait_method_signature_mismatch,
    trait_not_implemented, trait_property_body_not_supported, trait_property_conflict,
    trait_property_signature_mismatch, trait_required_field_type_mismatch, trait_requires_missing_field,
    trait_type_nested_in_annotation_unsupported, trait_typed_field_annotation_unsupported,
    trait_typed_local_annotation_unsupported, type_constructor_unavailable, validate_derive_disallows_raw_construction,
    validate_derive_invalid_validate_signature, validate_derive_missing_validate_method,
};
