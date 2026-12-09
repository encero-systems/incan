//! Admission to callable storage with a shared invocation contract.

use std::borrow::Cow;

use incan_lang::{interop::capabilities::CallableReceiver, lang::callables};

use crate::ast::{Expr, Receiver, Spanned};
use crate::diagnostics::CompileError;
use crate::symbols::ResolvedType;

use super::TypeChecker;
use super::nominal_type_param_bounds::builtin_bound;

impl TypeChecker {
    /// Apply stored-callable admission only to a collection element whose checked annotation selects the view.
    pub(super) fn check_stored_collection_callable(
        &mut self,
        expression: &Spanned<Expr>,
        actual: &ResolvedType,
        expected: &ResolvedType,
        slot: &str,
    ) -> bool {
        expected
            .stored_callable_signature()
            .is_some_and(|signature| self.check_stored_callable(expression, actual, signature, slot))
    }

    /// Check the signature and receiver independently: a matching signature does not grant shared invocation.
    /// Returns true when this boundary has handled the argument, including a receiver refusal.
    pub(super) fn check_stored_callable(
        &mut self,
        expression: &Spanned<Expr>,
        actual: &ResolvedType,
        expected: &ResolvedType,
        slot: impl std::fmt::Display,
    ) -> bool {
        let ResolvedType::Function(inputs, output) = expected else {
            return false;
        };
        let Some((signature, receiver)) = self.stored_callable_carrier(expression, actual) else {
            return false;
        };
        let ResolvedType::Function(parameters, result) = signature.as_ref() else {
            return false;
        };
        if !self.callable_signature_covers(parameters, result, inputs, output) {
            return false;
        }
        if receiver != CallableReceiver::Shared {
            let access = match receiver {
                CallableReceiver::Mutable => "mutable",
                CallableReceiver::Consuming => "consuming",
                CallableReceiver::Shared => "shared",
            };
            self.errors.push(
                CompileError::type_error(
                    format!("Callable {slot} requires a read-only receiver, but this carrier has a {access} receiver"),
                    expression.span,
                )
                .with_hint(format!(
                    "Use a generic owner such as 'model Holder[F with Callable[{}]]' to retain the carrier's receiver",
                    self.diagnostic_type(expected),
                )),
            );
        }
        self.capturing_callables.checked_storage_inputs.insert(expression.span);
        true
    }

    /// Recover the invocation mode from a checked closure environment or a canonical callable adoption.
    fn stored_callable_carrier<'a>(
        &self,
        expression: &Spanned<Expr>,
        actual: &'a ResolvedType,
    ) -> Option<(Cow<'a, ResolvedType>, CallableReceiver)> {
        if let Some(signature) = actual.stored_callable_signature() {
            return Some((Cow::Borrowed(signature), CallableReceiver::Shared));
        }
        let (name, arguments) = match actual {
            ResolvedType::Function(..) => {
                let receiver = self
                    .native_closure_origin(expression)
                    .map_or(CallableReceiver::Shared, |origin| {
                        if self.type_info.closure_transfers(origin).next().is_some() {
                            CallableReceiver::Consuming
                        } else if self
                            .closure_captures(origin)
                            .is_some_and(|captures| captures.iter().any(|capture| capture.writes))
                        {
                            CallableReceiver::Mutable
                        } else {
                            CallableReceiver::Shared
                        }
                    });
                return Some((Cow::Borrowed(actual), receiver));
            }
            ResolvedType::Named(name) => (name, &[][..]),
            ResolvedType::Generic(name, arguments) => (name, arguments.as_slice()),
            _ => return None,
        };
        let mut bound = builtin_bound(callables::NAME);
        bound.module_path = Some(callables::MODULE_PATH.iter().map(|name| (*name).to_owned()).collect());
        let [signature] = self
            .unique_nominal_trait_arguments(name, arguments, &bound)?
            .try_into()
            .ok()?;
        let (receivers, _) = self.declared_method_receivers_and_adoptions(name, callables::METHOD_NAME)?;
        let receiver = if receivers.contains(&Some(Receiver::Mutable)) {
            CallableReceiver::Mutable
        } else if !receivers.is_empty() && receivers.iter().all(|receiver| *receiver == Some(Receiver::Immutable)) {
            CallableReceiver::Shared
        } else {
            return None;
        };
        Some((Cow::Owned(signature), receiver))
    }
}
