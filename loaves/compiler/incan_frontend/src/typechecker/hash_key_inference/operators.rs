//! Same-type operator requirements travel along the generic type binding that supplies their operands.

use std::collections::HashSet;

use incan_lang::NumericOp;
use incan_lang::lang::derives::{self, DeriveId};
use incan_lang::lang::operators::{self, OperatorId};
use incan_lang::lang::types::collections::CollectionTypeId;

use crate::ast::{BinaryOp, Span, TypeParam};
use crate::diagnostics::CompileError;
use crate::symbols::{ResolvedType, TypeBoundInfo};
use crate::typechecker::check_expr::binary_operator_dunder;
use crate::typechecker::derive_requirements::DeriveSupport;
use crate::typechecker::{TypeChecker, helpers::collection_type_id, numeric_type_id_for_compat};

/// Translate the same-type operations tracked by callable signature inference.
pub(super) fn scanned_operator(operator: BinaryOp) -> Option<OperatorId> {
    Some(match operator {
        BinaryOp::Add => OperatorId::Plus,
        BinaryOp::Sub => OperatorId::Minus,
        BinaryOp::Mul => OperatorId::Star,
        BinaryOp::Eq => OperatorId::EqEq,
        BinaryOp::NotEq => OperatorId::NotEq,
        BinaryOp::Lt => OperatorId::Lt,
        BinaryOp::LtEq => OperatorId::LtEq,
        BinaryOp::Gt => OperatorId::Gt,
        BinaryOp::GtEq => OperatorId::GtEq,
        _ => return None,
    })
}

/// Return the builtin capability that supplies this comparison.
pub(in crate::typechecker) fn comparison_requirement(operator: OperatorId) -> Option<DeriveId> {
    match operator {
        OperatorId::EqEq | OperatorId::NotEq | OperatorId::In => Some(DeriveId::PartialEq),
        OperatorId::Lt | OperatorId::LtEq | OperatorId::Gt | OperatorId::GtEq => Some(DeriveId::PartialOrd),
        _ => None,
    }
}

/// Use an inferred signature bound with a registry key disjoint from declared trait names.
pub(super) fn operator_requirement_bound(name: &str) -> TypeBoundInfo {
    TypeBoundInfo {
        name: name.to_owned(),
        source_name: None,
        type_args: Vec::new(),
        module_path: None,
        implementation_type_params: Vec::new(),
        inferred: true,
    }
}

/// Read the concrete same-type operation retained by a checked callable signature.
pub(in crate::typechecker) fn inferred_operator(bound: &TypeBoundInfo) -> Option<OperatorId> {
    bound.inferred.then(|| operators::from_str(&bound.name)).flatten()
}

/// Name the failed concrete operation at the call without rendering it as a source trait.
pub(in crate::typechecker) fn operator_requirement_refusal(
    callee: &str,
    parameter: &str,
    argument: &str,
    operator: OperatorId,
    span: Span,
) -> CompileError {
    if operator == OperatorId::In {
        return CompileError::type_error(
            format!(
                "Call to `{callee}` requires type argument {argument} to provide `PartialEq` for list membership on `{parameter}`"
            ),
            span,
        );
    }
    CompileError::type_error(
        format!(
            "Call to `{callee}` requires type argument {argument} to support `{}` for `{parameter}`",
            operators::info_for(operator).spellings[0],
        ),
        span,
    )
}

impl TypeChecker {
    /// A declaration that supplies dispatch owns the operation and its call-site bound.
    pub(super) fn operator_has_declared_bound(
        &self,
        parameter: &TypeParam,
        expression: BinaryOp,
        operator: OperatorId,
    ) -> bool {
        if let Some(required) = comparison_requirement(operator)
            && parameter
                .bounds
                .iter()
                .filter_map(|bound| self.builtin_derive_bound(&bound.name))
                .any(|declared| declared == required || derives::implied_derives(declared).contains(&required))
        {
            return true;
        }
        let Some(method) = binary_operator_dunder(expression) else {
            return false;
        };
        let mut pending = parameter
            .bounds
            .iter()
            .map(|bound| bound.name.clone())
            .collect::<Vec<_>>();
        let mut seen = HashSet::new();
        while let Some(bound) = pending.pop() {
            if let Some(info) = self.lookup_semantic_trait_info(&bound)
                && seen.insert(bound)
            {
                if info.methods.contains_key(method) {
                    return true;
                }
                pending.extend(
                    info.supertraits
                        .iter()
                        .map(|supertrait| self.bound_name_here(supertrait)),
                );
            }
        }
        false
    }

    /// The implicit operation requires the same operand and result carrier for arithmetic.
    pub(in crate::typechecker) fn supports_inferred_operator(&self, ty: &ResolvedType, operator: OperatorId) -> bool {
        if matches!(ty, ResolvedType::Unknown | ResolvedType::CallSiteInfer) {
            return true;
        }
        if let Some(required) = comparison_requirement(operator) {
            if operator == OperatorId::In && matches!(ty, ResolvedType::Function(..)) {
                return false;
            }
            return !matches!(self.derive_support(ty, required), DeriveSupport::Missing(_));
        }
        match operator {
            OperatorId::Plus => {
                Self::numeric_operator_returns(ty, NumericOp::Add, ty, ty)
                    || match ty {
                        ResolvedType::Str => true,
                        ResolvedType::Generic(name, args)
                            if collection_type_id(name) == Some(CollectionTypeId::List) =>
                        {
                            args.first()
                                .is_some_and(|item| self.is_copy_type(item) || self.is_clone_type(item))
                        }
                        _ => false,
                    }
            }
            OperatorId::Minus => Self::numeric_operator_returns(ty, NumericOp::Sub, ty, ty),
            OperatorId::Star => Self::numeric_operator_returns(ty, NumericOp::Mul, ty, ty),
            _ => false,
        }
    }

    /// Compare the scalar expression's checked arithmetic result with the expected carrier.
    pub(in crate::typechecker) fn numeric_operator_returns(
        lhs: &ResolvedType,
        op: NumericOp,
        rhs: &ResolvedType,
        expected: &ResolvedType,
    ) -> bool {
        Self::typed_numeric_arithmetic_result(lhs, op, rhs, None)
            .and_then(|result| numeric_type_id_for_compat(&result))
            .is_some_and(|result| numeric_type_id_for_compat(expected) == Some(result))
    }
}
