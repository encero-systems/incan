//! Checked storage identities for local place loans and the call access facts they require.

use incan_semantics_core::SemanticSourceTargetKind;

use super::{Expr, Span, Spanned, TypeCheckInfo};

mod call_inputs;
pub(in crate::typechecker) use call_inputs::{PendingAccess, PendingSlot};
pub(super) use call_inputs::{required_alias_accesses, settle_builtin_stores};

/// Follow checked storage identities. A field selected as a property or an index selected as a value-producing
/// operation does not name storage, even if the expression underneath it does.
pub(in crate::typechecker) fn checked_place(facts: &TypeCheckInfo, value: &Spanned<Expr>) -> bool {
    use crate::symbols::ResolvedType;
    use incan_lang::lang::types::collections::{self, CollectionTypeId};
    match &value.node {
        Expr::Ident(_) | Expr::SelfExpr => facts.resolved_identity(value.span).is_some_and(|identity| {
            matches!(
                identity.kind,
                SemanticSourceTargetKind::Local
                    | SemanticSourceTargetKind::Parameter
                    | SemanticSourceTargetKind::Receiver
                    | SemanticSourceTargetKind::Static
            )
        }),
        Expr::Paren(inner) => checked_place(facts, inner),
        Expr::Field(base, _) => {
            facts
                .resolved_identity(value.span)
                .is_some_and(|identity| identity.kind == SemanticSourceTargetKind::Static)
                || ((super::source::call_results::stored_projection_identity(facts, value).is_some()
                    || super::source::call_results::stored_tuple_field(facts, value).is_some())
                    && !guarded_static_projection(facts, base)
                    && checked_place(facts, base))
        }
        Expr::Index(base, _) => {
            let mut ty = facts.expr_type(base.span);
            while let Some(ResolvedType::Ref(inner) | ResolvedType::RefMut(inner)) = ty {
                ty = Some(inner);
            }
            let stored = match ty {
                Some(ResolvedType::Generic(name, _)) => matches!(
                    collections::from_str(name),
                    Some(CollectionTypeId::List | CollectionTypeId::Dict | CollectionTypeId::Tuple)
                ),
                Some(ResolvedType::Tuple(_) | ResolvedType::FrozenList(_) | ResolvedType::FrozenDict(..)) => true,
                _ => false,
            };
            stored && !guarded_static_projection(facts, base) && checked_place(facts, base)
        }
        _ => false,
    }
}

/// A guarded static access can name the cell itself, but a field or index read leaves its guard with a value.
/// Follow checked static identities through groups and qualified names.
fn guarded_static_projection(facts: &TypeCheckInfo, value: &Spanned<Expr>) -> bool {
    if facts
        .resolved_identity(value.span)
        .is_some_and(|identity| identity.kind == SemanticSourceTargetKind::Static)
    {
        return true;
    }
    match &value.node {
        Expr::Paren(inner) => guarded_static_projection(facts, inner),
        _ => false,
    }
}
