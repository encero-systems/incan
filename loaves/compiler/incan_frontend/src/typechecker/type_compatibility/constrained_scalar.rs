//! Static validation of already-known scalar values at checked newtype ingress.

use crate::ast::{Expr, Literal, Span, Spanned, UnaryOp};
use crate::symbols::NewtypePrimitiveConstraint;
use crate::typechecker::{CanonicalSymbolId, ConstValue, TypeChecker, ValidatedNewtypeCoercionInfo, errors};
use incan_semantics_core::{SemanticRegistryValue, SemanticSourceTargetKind};

impl TypeChecker {
    /// A primitive predicate can only be the first step of an implicit conversion chain. Later steps wrap a newtype,
    /// so they never need to look at the original scalar literal.
    pub(super) fn check_known_scalar_ingress(
        &mut self,
        coercion: &ValidatedNewtypeCoercionInfo,
        value: &Spanned<Expr>,
    ) {
        if let Some(step) = coercion.steps.first() {
            self.check_known_scalar_constraints(&step.constraints, step.owner_identity.as_ref(), value);
        }
    }

    /// Refuse a known value using the same ordered predicate as generated construction. Preserve runtime validation
    /// for declarations that use RFC 017's explicit newtype spelling and for values without a checked scalar.
    pub(in crate::typechecker) fn check_known_scalar_constraints(
        &mut self,
        constraints: &[NewtypePrimitiveConstraint],
        owner: Option<&CanonicalSymbolId>,
        value: &Spanned<Expr>,
    ) {
        let Some(owner) = owner.filter(|_| {
            constraints
                .first()
                .is_some_and(|constraint| constraint.check_known_values)
        }) else {
            return;
        };
        let Some(known) = self.known_scalar_input(value, false) else {
            return;
        };
        let Some(failed) = constraints.iter().find(|constraint| match known {
            KnownScalar::Int(number) => !constraint.accepts_ordering(Some(number.cmp(&constraint.value))),
            KnownScalar::Float(number) => !constraint.accepts_ordering(number.partial_cmp(&constraint.float_limit())),
        }) else {
            return;
        };

        let (display, primitive) = match known {
            KnownScalar::Int(number) => (number.to_string(), "int"),
            KnownScalar::Float(number) => (format!("{number:?}"), "float"),
        };
        let name = &owner.declaration_name;
        let requirement = failed.requirement();
        let remedy = constraints
            .iter()
            .map(NewtypePrimitiveConstraint::requirement)
            .collect::<Vec<_>>()
            .join(" and ");
        let (error, label) =
            errors::constrained_scalar_value(name, &display, primitive, &requirement, &remedy, value.span);
        let error = if owner.origin == self.symbols.declaration_origin() {
            let span = owner.declaration_span;
            error.with_related_span(Span::new(span.start, span.end), label)
        } else {
            error.with_related_declaration(owner.clone(), label)
        };
        self.errors.push(error);
    }

    /// Read literals and evaluated constants without trying to run a dynamic expression. The lexical binding must
    /// still name the const, since locals can shadow a module constant with the same spelling.
    fn known_scalar_input(&self, value: &Spanned<Expr>, negate: bool) -> Option<KnownScalar> {
        match &value.node {
            Expr::Paren(inner) => self.known_scalar_input(inner, negate),
            Expr::Unary(UnaryOp::Neg, inner) => self.known_scalar_input(inner, !negate),
            Expr::Literal(Literal::Int(number)) => {
                let number = i64::try_from(number.signed_value(negate)?).ok()?;
                Some(KnownScalar::Int(number))
            }
            Expr::Literal(Literal::Float(number)) => {
                Some(KnownScalar::Float(if negate { -number.value } else { number.value }))
            }
            Expr::Ident(name) if self.active_binding_is_const(name) => {
                match self.type_info.evaluated_const_scalar(name)? {
                    ConstValue::Int(number) => KnownScalar::Int(*number).with_sign(negate),
                    ConstValue::Float(number) => KnownScalar::Float(*number).with_sign(negate),
                    _ => None,
                }
            }
            Expr::Ident(_) | Expr::Field(..) => self.known_dependency_scalar(value.span)?.with_sign(negate),
            _ => None,
        }
    }

    /// Reuse the checked dependency's numeric constant selected by this expression's canonical identity.
    fn known_dependency_scalar(&self, span: Span) -> Option<KnownScalar> {
        let identity = self.type_info.resolved_identity(span)?;
        if identity.kind != SemanticSourceTargetKind::Const {
            return None;
        }
        match self.dependency_registry_consts.get(identity)?.as_ref().ok()?.as_ref() {
            SemanticRegistryValue::Int(number) => Some(KnownScalar::Int(*number)),
            SemanticRegistryValue::Float(number) => number.parse().ok().map(KnownScalar::Float),
            _ => None,
        }
    }
}

/// A primitive value already known while checking a newtype conversion.
enum KnownScalar {
    Int(i64),
    Float(f64),
}

impl KnownScalar {
    /// Apply unary minus in the same primitive carrier, leaving overflow to ordinary expression checking.
    fn with_sign(self, negate: bool) -> Option<Self> {
        match (self, negate) {
            (Self::Int(number), true) => Some(Self::Int(number.checked_neg()?)),
            (Self::Float(number), true) => Some(Self::Float(-number)),
            (number, false) => Some(number),
        }
    }
}
