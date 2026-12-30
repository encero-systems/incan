//! Distinguish stored borrow sources and reference-valued matches from value-producing initializers before lowering.

use super::{TypeCheckInfo, builtins};
use crate::ast::{Expr, Span, Spanned};
use crate::ownership_metadata::SourceSlot;
use crate::symbols::ResolvedType;
use incan_lang::lang::types::collections::{self, CollectionTypeId};
use incan_semantics_core::SemanticSourceTargetKind;

/// How a local subscript loan reaches its owner.
pub(in crate::typechecker) enum ElementBorrowSource {
    /// A binding with optional stored-field and element projections.
    Place,
    /// A checked call with a retained result loan, followed by projections.
    ReturnedView,
}

impl TypeCheckInfo {
    /// Classify the source of a local loan that contains a subscript. A computed part returns its exact span.
    /// Non-subscript initializers keep their existing local-reference rules.
    pub(crate) fn local_element_borrow(&self, source: &Spanned<Expr>) -> Option<Result<(), Span>> {
        self.element_borrow_source(source).map(|result| result.map(|_| ()))
    }

    /// Locate a value-producing match that cannot supply storage for an explicit local borrow. A match of existing
    /// references keeps its checked reference carrier; unresolved and diverging expressions keep their own diagnostics.
    pub(crate) fn computed_match_borrow(&self, source: &Spanned<Expr>) -> Option<Span> {
        match &source.node {
            Expr::Paren(inner) => self.computed_match_borrow(inner),
            Expr::Match(..) => self.expr_type(source.span).and_then(|ty| {
                (!matches!(
                    ty,
                    ResolvedType::Ref(_) | ResolvedType::RefMut(_) | ResolvedType::Never | ResolvedType::Unknown
                ))
                .then_some(source.span)
            }),
            _ => None,
        }
    }

    /// The source graph also needs to know whether evaluating the path creates a returned-view loan.
    pub(in crate::typechecker) fn element_borrow_source(
        &self,
        source: &Spanned<Expr>,
    ) -> Option<Result<ElementBorrowSource, Span>> {
        match &source.node {
            Expr::Paren(inner) => self.element_borrow_source(inner),
            Expr::Field(base, _) => self.element_borrow_source(base).map(|path| {
                path.and_then(|owner| {
                    if self.computed_property_access(source.span).is_some() {
                        Err(source.span)
                    } else {
                        Ok(owner)
                    }
                })
            }),
            Expr::Index(..) | Expr::Slice(..) => Some(self.element_borrow_path(source)),
            _ => None,
        }
    }

    /// Follow only source forms that can yield existing storage. The subscript's key can itself be computed.
    fn element_borrow_path(&self, expression: &Spanned<Expr>) -> Result<ElementBorrowSource, Span> {
        let base = match &expression.node {
            Expr::SelfExpr => return Ok(ElementBorrowSource::Place),
            Expr::Ident(_)
                if self.resolved_identity(expression.span).is_some_and(|identity| {
                    matches!(
                        identity.kind,
                        SemanticSourceTargetKind::Local | SemanticSourceTargetKind::Parameter
                    )
                }) =>
            {
                return Ok(ElementBorrowSource::Place);
            }
            Expr::Paren(base) => base,
            Expr::Field(base, _) if self.computed_property_access(expression.span).is_none() => base,
            Expr::Index(base, _) if self.stored_element_index(base, expression.span) => base,
            Expr::MethodCall(..) if let Some(base) = builtins::byte_slice_view(self, expression) => base,
            Expr::Call(..) | Expr::MethodCall(..) => {
                let view = self
                    .selected_returned_view(expression.span)
                    .filter(|view| view.component.is_empty())
                    .ok_or(expression.span)?;
                if view.source.slot == SourceSlot::Receiver
                    && let Expr::MethodCall(receiver, ..) = &expression.node
                {
                    self.element_borrow_path(receiver)?;
                }
                return Ok(ElementBorrowSource::ReturnedView);
            }
            _ => return Err(expression.span),
        };
        self.element_borrow_path(base)
    }

    /// Recognize builtin index operations whose result is stored rather than produced as a new value.
    fn stored_element_index(&self, receiver: &Spanned<Expr>, span: Span) -> bool {
        if self.resolved_operator_call(span).is_some() || self.rust.checked_calls.contains_key(&span) {
            return false;
        }
        let Some(mut ty) = self.expr_type(receiver.span) else {
            return false;
        };
        while let ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) = ty {
            ty = inner;
        }
        match ty {
            ResolvedType::Bytes | ResolvedType::Tuple(_) => true,
            ResolvedType::Generic(name, _) => matches!(
                collections::from_str(name),
                Some(CollectionTypeId::List | CollectionTypeId::Dict | CollectionTypeId::Tuple)
            ),
            _ => builtins::byte_slice_view(self, receiver).is_some(),
        }
    }
}
