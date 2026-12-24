//! Ownership admission at the inputs and yielded items of deferred generators.

use super::{ResolvedType, Span, TypeChecker};
use crate::diagnostics::CompileError;

impl TypeChecker {
    /// Keep a direct loan out of the native generator's static value storage. The existing shared-list cursor owns
    /// its separate source dependency; a reference-valued item or explicit producer input cannot use that contract.
    /// Only a borrow or a Rust reference is a loan: a callable value or a decimal owns its storage.
    pub(in crate::typechecker) fn refuse_generator_loan(&mut self, ty: &ResolvedType, span: Span, role: &str) -> bool {
        if !self.type_holds_borrow(ty) && !self.type_holds_native_signature_loan(ty) {
            return false;
        }
        self.errors.push(CompileError::type_error(
            format!("A deferred generator's {role} cannot retain the borrowed type '{}'", self.diagnostic_type(ty)),
            span,
        ).with_stable_code("INCAN-T0001")
            .with_hint("Give the generator an owned value or item, for example int(value) for a borrowed int; use an eager list comprehension when the item must remain borrowed."));
        true
    }
}
