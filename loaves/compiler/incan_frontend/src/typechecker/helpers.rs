//! Provide shared helpers for the typechecker.
//!
//! This module centralizes small, reusable predicates and utilities used across typechecking submodules, to avoid code
//! duplication and keep semantics consistent.

mod consts;
mod strings;
mod symbols;
mod types;

use crate::ast::{Expr, Literal, Spanned, Statement};

pub use consts::{freeze_const_type, is_intlike_for_index, is_mutable_collection_const_annotation};
pub use strings::{
    frozen_bytes_ty, frozen_str_ty, is_bytes_like, is_frozen_bytes, is_frozen_str, is_str_like,
    runtime_string_method_identity_and_return, string_method_identity_and_return,
};
pub(crate) use types::borrowed_value_type;
pub use types::{
    collection_name, collection_type_id, decimal_shape, decimal_types_compatible, dict_ty, generator_ty, list_ty,
    option_ty, render_resolved_type_as_rust_arg, result_ty, set_ty, stringlike_type_id, tuple_generic_ty,
};

/// Return whether the written expression is the `None` literal, looking through parentheses.
pub(crate) fn is_none_literal(expr: &Expr) -> bool {
    match expr {
        Expr::Paren(inner) => is_none_literal(&inner.node),
        Expr::Literal(Literal::None) => true,
        _ => false,
    }
}

/// A checked builtin tuple's dot-position names a slot only when the ordinal is in its structural layout.
pub(in crate::typechecker) fn tuple_field_slot(member: &str, arity: usize) -> Option<usize> {
    member.parse::<usize>().ok().filter(|&slot| slot < arity)
}

/// Return whether a function body contains only an optional docstring followed by `pass` placeholders.
///
/// Rusttype declaration validation uses this source-level predicate independently of RFC 171's retired extern
/// surface, so it remains part of the typechecker's shared declaration vocabulary.
pub(crate) fn is_trivial_body(body: &[Spanned<Statement>]) -> bool {
    let first_non_docstring = body
        .iter()
        .position(|statement| {
            !matches!(
                &statement.node,
                Statement::Expr(expression) if matches!(&expression.node, Expr::Literal(Literal::String(_)))
            )
        })
        .unwrap_or(body.len());
    body[first_non_docstring..]
        .iter()
        .all(|statement| matches!(statement.node, Statement::Pass))
}
