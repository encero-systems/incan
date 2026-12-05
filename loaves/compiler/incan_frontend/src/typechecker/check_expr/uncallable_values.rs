//! The refusal of a call whose callee cannot be called (#3847).
//!
//! A check that passes has given every call a type. A callee whose checked type is a scalar, text, bytes, `None`, a
//! tuple or a builtin collection, and a callee that names a module, cannot be called: the checker refuses the call
//! where it is written instead of typing it unknown for a later stage to refuse. Every call path that is left with such
//! a callee after its own policies decline refuses it here, so the diagnostic is one for a const, a local, a parameter,
//! a field, a module member and the result of another call alike. A callee the checker cannot classify (one already
//! refused, a Rust item without a description, a type parameter, a call that does not return) stays with the paths that
//! own it.

use crate::ast::{CallArg, Expr, Span, Spanned};
use crate::diagnostics::errors;
use crate::symbols::{ResolvedType, StaticInfo, SymbolKind, VariableInfo};
use crate::typechecker::helpers::collection_type_id;

use super::{IdentKind, TypeChecker};

impl TypeChecker {
    /// Refuse a call of `callee`, whose checked type is `callee_ty`, when the callee is a module or its type cannot be
    /// called. Returns whether the call was refused.
    pub(in crate::typechecker::check_expr) fn refuse_uncallable_callee(
        &mut self,
        callee: &Spanned<Expr>,
        callee_ty: &ResolvedType,
        span: Span,
    ) -> bool {
        let value = callee_spelling(&callee.node);
        if matches!(self.type_info.ident_kind(callee.span), Some(IdentKind::Module))
            && let Some(module) = value.as_deref()
        {
            self.errors.push(errors::module_not_callable(module, span));
            return true;
        }
        self.refuse_uncallable_value(value.as_deref(), callee_ty, span)
    }

    /// Check a call of a module member, spelled `member` (`helpers.LIMIT`), that is not a function, a type or a Rust
    /// item: a child module and a value whose type cannot be called are refused.
    pub(in crate::typechecker::check_expr) fn check_module_member_value_call(
        &mut self,
        member: &str,
        kind: &SymbolKind,
        args: &[CallArg],
        span: Span,
    ) -> ResolvedType {
        let refusal = match kind {
            SymbolKind::Module(_) => Some(errors::module_not_callable(member, span)),
            SymbolKind::Variable(VariableInfo { ty, .. }) | SymbolKind::Static(StaticInfo { ty, .. })
                if cannot_be_called(ty) =>
            {
                Some(errors::value_not_callable(
                    Some(member),
                    &self.diagnostic_source_type(ty),
                    span,
                ))
            }
            _ => None,
        };
        if let Some(refusal) = refusal {
            self.check_call_args(args);
            self.errors.push(refusal);
        }
        ResolvedType::Unknown
    }

    /// Refuse a call of the value the program spells `value`, of checked type `ty`, when that type cannot be called.
    /// Returns whether the call was refused.
    pub(in crate::typechecker::check_expr) fn refuse_uncallable_value(
        &mut self,
        value: Option<&str>,
        ty: &ResolvedType,
        span: Span,
    ) -> bool {
        if !cannot_be_called(ty) {
            return false;
        }
        let type_name = self.diagnostic_source_type(ty);
        self.errors.push(errors::value_not_callable(value, &type_name, span));
        true
    }
}

/// Spell a callee the way the program writes it, for a name, `self` and a field or member path of either.
pub(in crate::typechecker::check_expr) fn callee_spelling(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Ident(name) => Some(name.to_string()),
        Expr::SelfExpr => Some("self".to_string()),
        Expr::Field(base, member) => Some(format!("{}.{member}", callee_spelling(&base.node)?)),
        Expr::Paren(inner) => callee_spelling(&inner.node),
        _ => None,
    }
}

/// Whether a value of this checked type can never be called: it has no call form in the language and no `__call__`.
fn cannot_be_called(ty: &ResolvedType) -> bool {
    match ty {
        ResolvedType::Int
        | ResolvedType::Float
        | ResolvedType::Numeric(_)
        | ResolvedType::Bool
        | ResolvedType::Str
        | ResolvedType::Bytes
        | ResolvedType::FrozenStr
        | ResolvedType::FrozenBytes
        | ResolvedType::FrozenList(_)
        | ResolvedType::FrozenDict(..)
        | ResolvedType::FrozenSet(_)
        | ResolvedType::Unit
        | ResolvedType::Tuple(_) => true,
        ResolvedType::Generic(name, _) => collection_type_id(name).is_some(),
        ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) => cannot_be_called(inner),
        _ => false,
    }
}

#[cfg(test)]
#[path = "uncallable_values_tests.rs"]
mod tests;
