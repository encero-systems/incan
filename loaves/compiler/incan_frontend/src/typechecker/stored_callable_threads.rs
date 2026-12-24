//! A stored callable crosses threads with the value that holds it.

use incan_lang::interop::capabilities::CallableReceiver;

use crate::ast::{Expr, Spanned};
use crate::diagnostics::errors;
use crate::symbols::ResolvedType;

use super::TypeChecker;
use super::capturing_callables::Capture;

/// The auto traits that the values inside a stored view need: a shared view is also read from several threads.
fn stored_view_markers(receiver: CallableReceiver) -> &'static [&'static str] {
    if receiver == CallableReceiver::Shared {
        &["Send", "Sync"]
    } else {
        &["Send"]
    }
}

impl TypeChecker {
    /// Refuse a callable that becomes a stored view while what it owns is proven not to cross threads.
    ///
    /// A stored view sits in a field, a container or a `static`, so its environment must be `Send`, and `Sync` when the
    /// view is shared. A closure owns its captures, a bound method its receiver and an adopting nominal its fields.
    /// The same callable can still be called directly or passed through a generic bound: only the flow into a stored
    /// view is refused, so the refusal names the owned value here instead of the native build's trait error.
    pub(super) fn refuse_unshareable_stored_callable(
        &mut self,
        expression: &Spanned<Expr>,
        actual: &ResolvedType,
        receiver: CallableReceiver,
    ) {
        let markers = stored_view_markers(receiver);
        for (name, ty) in self.stored_callable_owned_values(expression, actual) {
            for marker in markers {
                if self.native_thread_safety(&ty, marker) == Some(false) {
                    let shown = self.diagnostic_type(&ty);
                    self.errors.push(errors::stored_callable_capture_not_thread_safe(
                        &name,
                        &shown,
                        marker,
                        expression.span,
                    ));
                    return;
                }
            }
        }
    }

    /// Whether the closure at `origin` owns a value that a stored view of it could not hold.
    ///
    /// [`Self::refuse_unshareable_stored_callable`] refuses every flow of such a closure into a stored view. It can
    /// still be called, so its environment must not be lowered as a stored view either.
    pub(super) fn closure_stays_in_its_thread(&self, origin: crate::ast::Span) -> bool {
        let markers = stored_view_markers(self.closure_receiver(origin));
        self.owned_captures(origin).any(|capture| {
            markers
                .iter()
                .any(|marker| self.native_thread_safety(&capture.ty, marker) == Some(false))
        })
    }

    /// The locals the closure at `origin` holds as its own values rather than through a loan.
    fn owned_captures(&self, origin: crate::ast::Span) -> impl Iterator<Item = &Capture> {
        self.closure_captures(origin)
            .unwrap_or_default()
            .iter()
            .filter(|capture| !matches!(capture.ty, ResolvedType::Ref(_) | ResolvedType::RefMut(_)))
    }

    /// The values a stored callable keeps alive: captured locals, the receiver of a bound method, or the adopter.
    fn stored_callable_owned_values(
        &self,
        expression: &Spanned<Expr>,
        actual: &ResolvedType,
    ) -> Vec<(String, ResolvedType)> {
        if let Some(origin) = self.native_closure_origin(expression) {
            return self
                .owned_captures(origin)
                .map(|capture| (capture.name.clone(), capture.ty.clone()))
                .collect();
        }
        if let Expr::Field(base, member) = &expression.node
            && self
                .type_info
                .expressions
                .bound_method_values
                .contains_key(&expression.span)
            && let Some(receiver) = self.type_info.expr_type(base.span)
        {
            return vec![(member.clone(), receiver.clone())];
        }
        if actual.stored_callable_signature().is_none()
            && matches!(actual, ResolvedType::Named(_) | ResolvedType::Generic(..))
        {
            return vec![("callable".to_owned(), actual.clone())];
        }
        Vec::new()
    }
}
