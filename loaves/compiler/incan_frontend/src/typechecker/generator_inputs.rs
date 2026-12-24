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

    /// A predicate taking an item by value needs one item snapshot when the iterator must retain that item.
    pub(in crate::typechecker) fn check_retained_predicate_item(&mut self, item: &ResolvedType, span: Span) {
        if self.is_clone_type(item) {
            return;
        }
        self.errors.push(CompileError::type_error(
            format!("An iterator predicate that retains its item requires Clone for '{}'", self.diagnostic_type(item)), span,
        ).with_stable_code("INCAN-T0001")
            .with_hint("Map the items to owned cloneable values before filtering or finding, or consume each item in a for loop."));
    }

    /// Fold's source definition clones its initial accumulator even when the iterator is empty.
    pub(in crate::typechecker) fn check_fold_accumulator(&mut self, ty: &ResolvedType, span: Span) {
        if self.is_clone_type(ty) {
            return;
        }
        self.errors.push(
            CompileError::type_error(
                format!(
                    "An iterator fold accumulator requires Clone for '{}'",
                    self.diagnostic_type(ty)
                ),
                span,
            )
            .with_stable_code("INCAN-T0001")
            .with_hint("Use an owned cloneable accumulator, or update your accumulator explicitly in a for loop."),
        );
    }
}
