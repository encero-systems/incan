//! Retain the checked arguments that may need independent storage at a call.

use incan_semantics_core::{CanonicalSymbolId, IncanInputAccess, SemanticSourceTargetKind, SymbolOrigin};

use crate::ast::{CallArg, Expr, Span, Spanned};
use crate::diagnostics::{CompileError, errors};
use crate::symbols::ResolvedType;
use crate::typechecker::{TypeCheckInfo, TypeChecker};

use super::{InputCallKind, source::call_results::stored_projection_identity};

/// One checked projection and an overlapping owner supplied to the same callable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CallInputOverlap {
    /// Full declaration slot of the projected argument, including any receiver.
    pub(crate) projected_slot: usize,
    /// Full declaration slot of the owning argument, including any receiver.
    pub(crate) owner_slot: usize,
    /// The projected argument's checked place, used for the primary diagnostic.
    pub(crate) projected_span: Span,
    /// The argument that may transfer the owner.
    pub(crate) owner_span: Span,
    /// Diagnostic spelling when the checker has proved that the projection cannot supply an independent value.
    pub(crate) uncloneable: Option<String>,
}

/// One selected call and its exact pairs of potentially conflicting source arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CallInputOverlaps {
    /// Full declaration selected by the source checker.
    pub(crate) target: CanonicalSymbolId,
    /// Pairs retained in source order.
    pub(crate) pairs: Vec<CallInputOverlap>,
}

impl CallInputOverlap {
    /// Report the projected use and the transfer that prevents lending it from its original storage.
    pub(crate) fn refusal(&self) -> Option<CompileError> {
        let value = self.uncloneable.as_ref()?;
        Some(
            errors::borrowed_value_without_clone(&format!("Borrowed[{value}]"), value, self.projected_span)
                .with_stable_code("INCAN-T0123")
                .with_related_span(self.owner_span, "this argument gives away the owner"),
        )
    }
}

impl TypeChecker {
    /// After binding a selected source call, retain only the overlaps whose owner cannot supply its own copy.
    /// Settlement decides whether the owner actually transfers. A call whose owner can already be retained
    /// independently keeps the existing lowering decision.
    pub(in crate::typechecker) fn record_call_input_overlaps(&mut self, arguments: &[CallArg], span: Span) {
        if arguments.len() < 2
            || !arguments.iter().any(|argument| match argument {
                CallArg::Positional(value) | CallArg::Named(_, value) => is_field_expression(value),
                _ => false,
            })
        {
            return;
        }
        let Some(call) = self.type_info.protocols.explicit_input_calls.get(&span) else {
            return;
        };
        if !matches!(call.kind, InputCallKind::Ordinary | InputCallKind::Explicit)
            || !matches!(
                call.callee.origin,
                SymbolOrigin::Module(_) | SymbolOrigin::Package { .. }
            )
        {
            return;
        }
        let Some(contract) = self.type_info.selected_prospective_input_contract(call).ok() else {
            return;
        };
        let bound = Self::arguments_with_parameter_slots(&call.parameters, arguments);
        if bound.len() != arguments.len() {
            return;
        }
        let offset = usize::from(call.receiver.is_some());
        let mut overlaps = Vec::new();
        for (owner, owner_slot) in bound.iter().filter_map(|&(owner, slot)| Some((owner, slot?))) {
            let Some(root) = whole_storage(&self.type_info, owner) else {
                continue;
            };
            let access = self.type_info.selected_input_access(call, contract, owner_slot);
            if !matches!(access, Ok(IncanInputAccess::Inferred | IncanInputAccess::Owned))
                || call.parameters[owner_slot].is_mut
                || !self
                    .type_info
                    .expr_type(owner.span)
                    .is_some_and(|ty| self.value_type_cannot_be_copied(ty))
            {
                continue;
            }
            overlaps.extend(bound.iter().filter_map(|&(projected, projected_slot)| {
                let projected_slot = projected_slot?;
                let ty = self.type_info.expr_type(projected.span)?;
                if projected_slot == owner_slot
                    || self.input_copy_value(ty)
                    || projected_root(&self.type_info, projected) != Some(root)
                    || matches!(ty, ResolvedType::Ref(_) | ResolvedType::RefMut(_))
                {
                    return None;
                }
                let uncloneable = if self.value_type_cannot_be_copied(ty) {
                    Some(self.diagnostic_type(ty))
                } else if self.argument_has_checked_copy(ty) {
                    None
                } else {
                    return None;
                };
                Some(CallInputOverlap {
                    projected_slot: projected_slot + offset,
                    owner_slot: owner_slot + offset,
                    projected_span: projected.span,
                    owner_span: owner.span,
                    uncloneable,
                })
            }));
        }
        if !overlaps.is_empty() {
            self.type_info.protocols.call_input_overlaps.insert(
                span,
                CallInputOverlaps {
                    target: call.callee.clone(),
                    pairs: overlaps,
                },
            );
        }
    }
}

impl TypeCheckInfo {
    /// Return the checked pairs whose arguments can overlap at this exact selected call.
    pub(crate) fn call_input_overlaps(&self, span: Span) -> Option<&CallInputOverlaps> {
        self.protocols.call_input_overlaps.get(&span)
    }

    /// The declarations whose published passing modes can change an overlapping source call.
    pub fn call_overlap_targets(&self) -> impl Iterator<Item = &CanonicalSymbolId> {
        self.protocols.call_input_overlaps.values().map(|call| &call.target)
    }
}

/// Skip call binding and Clone resolution when no written argument can project another argument's storage.
fn is_field_expression(value: &Spanned<Expr>) -> bool {
    match &value.node {
        Expr::Paren(inner) => is_field_expression(inner),
        Expr::Field(..) => true,
        _ => false,
    }
}

/// Obtain the checked local identity rather than comparing argument spellings.
fn whole_storage<'a>(facts: &'a TypeCheckInfo, value: &Spanned<Expr>) -> Option<&'a CanonicalSymbolId> {
    match &value.node {
        Expr::Paren(inner) => whole_storage(facts, inner),
        Expr::Ident(_) | Expr::SelfExpr => facts.resolved_identity(value.span).filter(|identity| {
            matches!(
                identity.kind,
                SemanticSourceTargetKind::Local
                    | SemanticSourceTargetKind::Parameter
                    | SemanticSourceTargetKind::Receiver
            )
        }),
        _ => None,
    }
}

/// Follow checked stored fields to their owner. Computed properties and indexing calls are separate values.
fn projected_root<'a>(facts: &'a TypeCheckInfo, value: &Spanned<Expr>) -> Option<&'a CanonicalSymbolId> {
    match &value.node {
        Expr::Paren(inner) => projected_root(facts, inner),
        Expr::Field(base, name) => {
            if stored_projection_identity(facts, value).is_none() {
                let elements = facts.expr_type(base.span)?.tuple_elements()?;
                elements.get(name.parse::<usize>().ok()?)?;
            }
            whole_storage(facts, base).or_else(|| projected_root(facts, base))
        }
        _ => None,
    }
}
