//! The type of an expression that evaluates an operand of type `Never` before its operation (#3862).

use super::{ResolvedType, TypeChecker};

impl TypeChecker {
    /// Return `Never` when one of `operands`, the types of the operands an expression evaluates on every path before
    /// its own operation, is `Never`; otherwise `None`, and the caller checks the operation.
    ///
    /// An operand of type `Never` does not return, so the operation that needs it is never performed and the
    /// expression does not return either: `exit(3)(1)`, `exit(3).name`, `items[exit(3)]` and `1 + exit(3)` are of
    /// type `Never`, as `exit(3)` is, and the program is valid. The caller still checks every operand, so a mistake
    /// inside one is reported, but not the operation: it has no value to check. An operand evaluated only on some
    /// paths (the right side of `and` and `or`, a branch or an arm) is not one of `operands`; the rules that join
    /// branch types decide those.
    pub(in crate::typechecker) fn never_after_operands<'a>(
        operands: impl IntoIterator<Item = &'a ResolvedType>,
    ) -> Option<ResolvedType> {
        operands
            .into_iter()
            .any(|operand| matches!(operand, ResolvedType::Never))
            .then_some(ResolvedType::Never)
    }
}

#[cfg(test)]
#[path = "never_operands_tests.rs"]
mod tests;
