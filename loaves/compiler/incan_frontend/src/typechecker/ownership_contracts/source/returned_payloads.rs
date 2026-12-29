//! Proof of a returned reference stored in an Option or Result payload.

use super::{
    Builder, Expr, Path, Place, ResolvedType, SemanticSourceTargetKind, Span, Spanned, Unavailable, ViewRelation,
};
use crate::ast::Literal;
use crate::ownership_metadata::{
    CheckedOwnershipContract, ReturnedView, builtin_carrier_payload, result_expression_type,
};
use crate::typechecker::ownership_contracts::builtins::{carrier_construction, variant_carries_view};

impl Builder<'_> {
    /// Identify the builtin payload of a selected stored result. Non-builtin aggregates keep their complete path.
    pub(super) fn stored_carrier_payload(&self, value: &Spanned<Expr>, relation: &ViewRelation) -> Option<usize> {
        if relation.carried.is_some() {
            return None;
        }
        builtin_carrier_payload(self.checker.type_info.expr_type(value.span)?, &relation.component)
    }

    /// Extract a reference on the success edge of `?`, retaining the loan while the extracted value is used.
    /// A borrowed error would escape this frame and needs its own declared proof.
    pub(super) fn try_payload_reference(
        &mut self,
        value: &Spanned<Expr>,
        incoming: &[usize],
    ) -> Result<Option<(Vec<usize>, Path)>, Unavailable> {
        let inner = match &value.node {
            Expr::Paren(inner) => return self.try_payload_reference(inner, incoming),
            Expr::Try(inner) => inner,
            _ => return Ok(None),
        };
        let relation = self.call_relation(inner)?;
        let direct = relation.and_then(|relation| {
            self.stored_carrier_payload(inner, &relation)
                .map(|payload| (relation, payload))
        });
        let bound = self
            .bound_carrier(inner)
            .filter(|(_, carrier)| carrier.stores_reference);
        let payload = direct
            .as_ref()
            .map(|(_, payload)| *payload)
            .or_else(|| bound.as_ref().map(|(_, carrier)| carrier.payload));
        if payload == Some(1)
            || self
                .returned_payload_type
                .as_ref()
                .is_some_and(|ty| builtin_carrier_payload(ty, &self.view_component) == Some(1))
        {
            return Err(super::error_view_try(value.span));
        }
        if let Some((relation, _)) = direct {
            return self.evaluate_view_call(inner, relation, incoming.to_vec()).map(Some);
        }
        if let Some((identity, _)) = bound {
            return self.take_bound_view(inner, identity, incoming.to_vec()).map(Some);
        }
        Ok(None)
    }

    /// Read the declaration's projected carrier from its checked binding. A nominal aggregate uses its own
    /// component proof, while a builtin stored reference needs a selected returned carrier of the same type.
    pub(super) fn declared_payload_type(
        &self,
        span: Span,
        kind: SemanticSourceTargetKind,
        contract: Option<&CheckedOwnershipContract>,
        view: &ReturnedView<'_>,
    ) -> Option<ResolvedType> {
        if !view.source.aggregate {
            return None;
        }
        let declarations = &self.checker.type_info.declarations;
        let binding = match kind {
            SemanticSourceTargetKind::Method => declarations.method_bindings_by_span.get(&span),
            SemanticSourceTargetKind::Property => declarations
                .body_ir_property_bindings
                .get(&span)
                .map(|property| &property.callable),
            _ => declarations.function_bindings_by_span.get(&span),
        }?;
        builtin_carrier_payload(&binding.return_type, view.component)?;
        result_expression_type(contract, &binding.return_type).ok()
    }

    /// Prove that the value returned at this site carries the named source. A native signature must give the
    /// payload its exact reference type and every retained owner must be that source.
    pub(super) fn return_payload_reference(
        &mut self,
        value: &Spanned<Expr>,
        expected: &ResolvedType,
        source: &Place,
        incoming: Vec<usize>,
    ) -> Result<(), Unavailable> {
        let mut value = value;
        while let Expr::Paren(inner) = &value.node {
            value = inner;
        }
        let Some(payload) = self.view_component.first().copied() else {
            return Err(Unavailable {
                span: value.span,
                reason: "stored reference has no checked payload component".into(),
            });
        };
        if matches!(value.node, Expr::Literal(Literal::None))
            || carrier_construction(&self.checker.type_info, value)
                .is_some_and(|(variant, _)| !variant_carries_view(variant, payload))
        {
            self.expression(value, incoming, true)?;
            return Ok(());
        }
        if let Some(native) = self.checker.type_info.rust.checked_calls.get(&value.span) {
            if !self.checker.rust_trait_carriers_match(&native.return_type, expected) {
                let expected = self.checker.diagnostic_type(expected);
                let actual = self.checker.diagnostic_type(&native.return_type);
                self.view_errors.push(super::view_error(
                    &format!("Returned reference requires '{expected}', but the Rust call returns '{actual}'"),
                    value.span,
                ));
                return Ok(());
            }
            let relation = self
                .checker
                .native_carrier_result_dependencies(value.span)
                .map_err(|reason| Unavailable {
                    span: value.span,
                    reason,
                })?;
            if let Some(relation) = relation
                && relation.carried_payload() == Some(payload)
                && !relation.sources.is_empty()
            {
                let (_, loans) = self.evaluate_native_result(value, &relation, incoming)?;
                if !loans.is_empty()
                    && loans.iter().all(|id| {
                        self.graph
                            .loans
                            .get(id.0)
                            .is_some_and(|loan| source.contains(&loan.source))
                    })
                {
                    return Ok(());
                }
            }
        } else if let Some(relation) = self.call_relation(value)?
            && relation.carried.is_none()
            && relation.component == self.view_component
            && self
                .checker
                .type_info
                .expr_type(value.span)
                .is_some_and(|actual| self.checker.rust_trait_carriers_match(actual, expected))
        {
            let (_, path) = self.evaluate_view_call(value, relation, incoming)?;
            if source.contains(&path.place) {
                return Ok(());
            }
        }
        self.view_errors.push(super::view_error(
            "A returned reference payload must borrow from its declared source according to the selected signature",
            value.span,
        ));
        Ok(())
    }
}
