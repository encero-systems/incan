//! Checked primitive predicates and their fail-fast newtype construction boundary.

use super::args::fixed_elements;
use super::{BodyBuilder, HirSourceSpan, IncanPrimitiveType, IncanType, bir};
use crate::ast::TypeConstraintKey;
use crate::symbols::NewtypePrimitiveConstraint;

/// Normalize an ingress predicate once into its checked operator, exact carrier limit, and failure label.
pub(super) fn checked_predicate(constraint: &NewtypePrimitiveConstraint, float: bool) -> bir::NewtypePredicate {
    let (operation, key) = match constraint.key {
        TypeConstraintKey::Gt => (bir::BinOp::Gt, "gt"),
        TypeConstraintKey::Ge => (bir::BinOp::Ge, "ge"),
        TypeConstraintKey::Lt => (bir::BinOp::Lt, "lt"),
        TypeConstraintKey::Le => (bir::BinOp::Le, "le"),
    };
    let limit = if float {
        bir::Constant::TypedNumeric(bir::TypedNumericConstant::F64 {
            bits: constraint.float_limit().to_bits(),
        })
    } else {
        bir::Constant::Int(constraint.value)
    };
    bir::NewtypePredicate {
        operation,
        limit,
        description: format!("{key}={}", constraint.repr),
    }
}

impl BodyBuilder<'_, '_> {
    /// Test the saved input once per ordered predicate and format the rejected value only on failure.
    #[allow(clippy::too_many_arguments)]
    fn validate_newtype_constraints(
        &mut self,
        name: &str,
        constraints: &[NewtypePrimitiveConstraint],
        value: &bir::Operand,
        float: bool,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) {
        let mut condition = bir::Operand::Constant(bir::Constant::Bool(true));
        let mut descriptions = Vec::with_capacity(constraints.len());
        for constraint in constraints {
            let bir::NewtypePredicate {
                operation,
                limit,
                description,
            } = checked_predicate(constraint, float);
            let comparison = self.push_assign_temp(
                bir::Rvalue::BinaryOp(operation, value.clone(), bir::Operand::Constant(limit)),
                IncanType::Primitive(IncanPrimitiveType::Bool),
                scope,
                span,
                out,
            );
            condition = self.push_assign_temp(
                bir::Rvalue::BinaryOp(bir::BinOp::And, condition, comparison),
                IncanType::Primitive(IncanPrimitiveType::Bool),
                scope,
                span,
                out,
            );
            descriptions.push(description);
        }
        let mut failure = Vec::new();
        let explanation = self.push_assign_temp(
            bir::Rvalue::Format(vec![
                bir::FormatPart::Literal(format!("{} (value ", descriptions.join(", "))),
                bir::FormatPart::Expr {
                    operand: Box::new(value.clone()),
                    style: bir::FormatStyle::Display,
                },
                bir::FormatPart::Literal(")".into()),
            ]),
            IncanType::Primitive(IncanPrimitiveType::Str),
            scope,
            span,
            &mut failure,
        );
        self.push_call_temp(
            bir::Callee::Helper(bir::HelperOp::NewtypeConstraintValidate),
            fixed_elements(vec![
                bir::Operand::Constant(bir::Constant::Bool(false)),
                bir::Operand::Constant(bir::Constant::Str(name.to_owned())),
                explanation,
            ]),
            IncanType::Primitive(IncanPrimitiveType::Unit),
            scope,
            span,
            true,
            &mut failure,
        );
        out.push(bir::Statement {
            kind: bir::StatementKind::If {
                cond: condition,
                then_block: bir::Block {
                    scope,
                    stmts: Vec::new(),
                },
                else_block: Some(bir::Block { scope, stmts: failure }),
            },
            span,
        });
    }

    /// Save a constrained input once and compare it with limits in its checked integer or float carrier.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn constrained_newtype_input(
        &mut self,
        name: &str,
        value: bir::Operand,
        constraints: &[NewtypePrimitiveConstraint],
        underlying: IncanType,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let float = underlying == IncanType::Primitive(IncanPrimitiveType::Float);
        let saved = self.push_assign_temp(bir::Rvalue::Use(value), underlying, scope, span, out);
        self.validate_newtype_constraints(name, constraints, &saved, float, scope, span, out);
        saved
    }

    /// Validate explicit constrained-newtype constructions outside the owning implementation; other nominal calls
    /// retain their original operands. Canonical owner equality, not a matching spelling, authorizes the raw
    /// bypass.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn constrain_nominal_arguments(
        &mut self,
        name: &str,
        canonical: Option<&super::CanonicalSymbolId>,
        operands: Vec<bir::Operand>,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) -> Vec<bir::Operand> {
        let Some(identity) = canonical.filter(|identity| identity.kind == super::SemanticSourceTargetKind::Newtype)
        else {
            return operands;
        };
        if self.newtype_implementation.as_ref() == Some(identity) {
            return operands;
        }
        let type_info = self.type_info;
        let Some(facts) = type_info.declarations.newtype_construction.get(identity) else {
            return operands;
        };
        if facts.constraints.is_empty() || facts.checked_constructor.is_some() || operands.len() != 1 {
            return operands;
        }
        let underlying = super::parameter_types::checked_semantic_type(&facts.underlying, type_info);
        operands
            .into_iter()
            .map(|value| {
                self.constrained_newtype_input(name, value, &facts.constraints, underlying.clone(), scope, span, out)
            })
            .collect()
    }

    /// Record only the checked source-local newtype owner; another module's same-named declaration grants no bypass.
    pub(super) fn retain_newtype_implementation(&mut self, owner: &str) {
        self.newtype_implementation = self
            .type_info
            .declarations
            .declaration_identities
            .values()
            .find(|identity| {
                identity.kind == super::SemanticSourceTargetKind::Newtype
                    && identity.declaration_name == owner
                    && incan_semantics_core::canonical_module_identity(identity).as_deref()
                        == Some(self.module_identity)
            })
            .cloned();
    }
}
