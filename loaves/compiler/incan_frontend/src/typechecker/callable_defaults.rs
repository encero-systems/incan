//! The remedy for a Callable value refused because the expected Callable type promises a parameter default, which a
//! caller may then omit, that the value does not declare.

use super::TypeChecker;
use crate::ast::{Expr, Spanned};
use crate::diagnostics::CompileError;
use crate::diagnostics::errors::{self, CallableDefaultRemedy};
use crate::symbols::{CallableParam, ResolvedType, SymbolKind};

impl TypeChecker {
    /// The defaults `expected` promises that `actual` lacks, each named as `expected` names it, and what `value` (the
    /// written value, when known) can do ([`Self::callable_default_value_remedy`]). `None` when either type is not a
    /// Callable shape or every promised default is declared.
    ///
    /// A promised default is matched to the value's parameter of the same keyword name, or else at the same position.
    pub(in crate::typechecker) fn callable_default_remedy(
        &self,
        expected: &ResolvedType,
        actual: &ResolvedType,
        value: Option<&Spanned<Expr>>,
    ) -> Option<(Vec<String>, CallableDefaultRemedy)> {
        let ResolvedType::Function(promised, _) = expected.stored_callable_signature().unwrap_or(expected) else {
            return None;
        };
        let ResolvedType::Function(declared, _) = actual.stored_callable_signature().unwrap_or(actual) else {
            return None;
        };
        let matching = |position: usize, slot: &CallableParam| {
            slot.name()
                .and_then(|name| declared.iter().find(|parameter| parameter.name() == Some(name)))
                .or_else(|| declared.get(position))
        };
        let omitted = promised
            .iter()
            .enumerate()
            .filter(|(position, slot)| {
                slot.has_default && !matching(*position, slot).is_some_and(|parameter| parameter.has_default)
            })
            .map(|(position, slot)| {
                slot.name()
                    .map_or_else(|| format!("parameter {}", position + 1), str::to_owned)
            })
            .collect::<Vec<_>>();
        if omitted.is_empty() {
            return None;
        }
        Some((omitted, self.callable_default_value_remedy(value)))
    }

    /// What the written value can do about a default it does not declare: a closure, written in place or held by a
    /// local it was assigned to, cannot declare one; a function, named directly or held by a local, can; any other
    /// value, such as a forwarded parameter, declares it where it is defined.
    fn callable_default_value_remedy(&self, value: Option<&Spanned<Expr>>) -> CallableDefaultRemedy {
        let mut written = value;
        while let Some(Spanned {
            node: Expr::Paren(inner),
            ..
        }) = written
        {
            written = Some(inner);
        }
        let Some(written) = written else {
            return CallableDefaultRemedy::Value;
        };
        match &written.node {
            Expr::Closure(..) => CallableDefaultRemedy::Closure,
            Expr::Ident(name) => {
                let Some(symbol) = self.symbols.lookup(name).and_then(|id| self.symbols.get(id)) else {
                    return CallableDefaultRemedy::Value;
                };
                if matches!(symbol.kind, SymbolKind::Function(_) | SymbolKind::FunctionOverloads(_))
                    || self.mutation.holds_function_value(symbol.span)
                {
                    CallableDefaultRemedy::Function
                } else if self.closure_bindings.contains(&symbol.span) {
                    CallableDefaultRemedy::Closure
                } else {
                    CallableDefaultRemedy::Value
                }
            }
            _ => CallableDefaultRemedy::Value,
        }
    }

    /// Add the remedy of [`Self::callable_default_remedy`] to a refusal of `actual` where `expected` is wanted.
    pub(in crate::typechecker) fn explain_callable_default(
        &self,
        error: CompileError,
        expected: &ResolvedType,
        actual: &ResolvedType,
        value: Option<&Spanned<Expr>>,
    ) -> CompileError {
        match self.callable_default_remedy(expected, actual, value) {
            Some((omitted, remedy)) => errors::with_callable_default_remedy(error, &omitted, remedy),
            None => error,
        }
    }
}
