//! Checked storage identities for local place loans and the call access facts they require.

use incan_semantics_core::SemanticSourceTargetKind;

use super::{Expr, Span, Spanned, TypeCheckInfo, TypeChecker};

mod call_inputs;
pub(in crate::typechecker) use call_inputs::{PendingAccess, PendingSlot};
pub(super) use call_inputs::{required_alias_accesses, settle_builtin_stores};

impl TypeChecker {
    /// Check a computed property that declares a place binding using its implicit receiver.
    pub(in crate::typechecker) fn record_property_place_bindings(
        &mut self,
        body: &[Spanned<super::Statement>],
        span: Span,
    ) {
        let Some(identity) = self.current_body_identity().cloned() else {
            return;
        };
        if self.type_info.place_mode_span(&identity).is_some() {
            let body_span = body.first().zip(body.last()).map(|(first, last)| Span {
                end: last.span.end,
                ..first.span
            });
            if body_span.is_some() {
                super::native::retain_native_input_calls(
                    &mut self.type_info.protocols,
                    &self.type_info.rust,
                    &identity,
                    body_span,
                );
            }
            let mut reports = super::source::GraphReports::default();
            let graph = super::source::build_property(self, body, span, &mut reports);
            let output = self.settled_input_flow(graph, &reports.call_alias_overlaps, false, false, false, span);
            for (site, pairs) in reports.call_alias_overlaps {
                self.retain_overlap_pairs(site, pairs);
            }
            self.remove_prospective_call_headers(&identity);
            self.retain_local_input_flow(&identity, output);
        } else {
            self.drop_ordinary_input_calls(&identity);
        }
    }
}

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
