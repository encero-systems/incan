//! Provide shared helpers for the typechecker.
//!
//! This module centralizes small, reusable predicates and utilities used across typechecking submodules, to avoid code
//! duplication and keep semantics consistent.

mod consts;
mod strings;
mod symbols;
mod types;

pub use consts::{
    ensure_bool_condition, freeze_const_type, is_intlike_for_index, is_mutable_collection_const_annotation,
};
pub use strings::{
    frozen_bytes_ty, frozen_str_ty, is_frozen_bytes, is_frozen_str, is_str_like,
    runtime_string_method_identity_and_return, string_method_identity_and_return,
};
pub(crate) use types::borrowed_value_type;
pub use types::{
    collection_name, collection_type_id, decimal_shape, decimal_types_compatible, dict_ty, generator_ty, list_ty,
    option_ty, render_resolved_type_as_rust_arg, result_ty, set_ty, stringlike_type_id, tuple_generic_ty,
};
