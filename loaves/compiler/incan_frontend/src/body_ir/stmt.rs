//! Lowering for statements and every assignment form: field, index, compound, tuple, and chained.

use super::refusals::{
    tuple_element_types, tuple_type_elements, unsupported_stmt_label, unsupported_tuple_destructure,
};
use super::{
    AbiV0RuntimeRequirement, BodyBuilder, CollectionTypeId, CompilerNodeId, HashMap, HirSourceSpan, IncanPrimitiveType,
    IncanType, ResolvedOperatorKind, SemanticSourceTargetKind, ast, bir, conditional_inputs, hir_span,
    runtime_nominals, rust_values,
};

mod assignments;
mod blocks_and_control;
mod compound_and_multi_target;

/// Record a numeric target's type for an integer literal, negated or parenthesized or not, as the legacy backend's
/// `retype_chained_integer_literals` rewrites one evaluation of a chained value: `n = f = 1` writes `1` to the `int`
/// and `1.0` to the `float`. Any other node, and any non-numeric target, keeps the checker's recorded type.
fn chained_integer_literal_types(
    value: &ast::Spanned<ast::Expr>,
    target: &IncanType,
    overrides: &mut HashMap<crate::ast::Span, IncanType>,
) {
    if !matches!(
        target,
        IncanType::Primitive(IncanPrimitiveType::Int | IncanPrimitiveType::Float | IncanPrimitiveType::Numeric(_))
    ) {
        return;
    }
    match &value.node {
        ast::Expr::Paren(inner) => chained_integer_literal_types(inner, target, overrides),
        ast::Expr::Literal(ast::Literal::Int(_)) => {
            overrides.insert(value.span, target.clone());
        }
        ast::Expr::Unary(ast::UnaryOp::Neg, operand)
            if matches!(operand.node, ast::Expr::Literal(ast::Literal::Int(_))) =>
        {
            overrides.insert(value.span, target.clone());
            overrides.insert(operand.span, target.clone());
        }
        _ => {}
    }
}

/// Return whether two types are the same kind of container: both `Option`, `List`, `Set` or `Dict`, or tuples of one
/// length, the only nodes a chained value's per-target evaluation retypes wholesale.
fn same_container_kind(left: &IncanType, right: &IncanType) -> bool {
    if let (IncanType::Tuple(left), IncanType::Tuple(right)) = (left, right) {
        return left.len() == right.len();
    }
    match (left.collection(), right.collection()) {
        (Some((left, _)), Some((right, _))) => {
            left == right
                && matches!(
                    left,
                    CollectionTypeId::Option | CollectionTypeId::List | CollectionTypeId::Set | CollectionTypeId::Dict
                )
        }
        _ => false,
    }
}
