//! Read a receiver's obligation from its already authenticated Body IR.

use std::collections::BTreeMap;

use incan_frontend::ast::Span;
use incan_frontend::checker_records::{NamespaceReceiverCall, NamespaceReceiverDemand};
use incan_semantics_core::body_ir::{Body, BodyIrModule, LocalOrigin, SharedIdentities};
use incan_semantics_core::{CanonicalSymbolId, IncanType, canonical_module_identity};

use super::ReceiverDeclaration;
use crate::diagnostics::CliDiagnosticFailure;

/// The linked receiver sections and the checked source namespaces that a request can borrow by exact identity.
pub(super) struct RetainedReceiverFrames<'a, 'sources, N, R> {
    published: BTreeMap<&'a str, &'a BodyIrModule>,
    authored: &'sources BTreeMap<String, usize>,
    namespace: N,
    receiver_calls: R,
}

impl<'a, 'sources, N, R> RetainedReceiverFrames<'a, 'sources, N, R>
where
    N: Fn(usize, NamespaceReceiverDemand<'_>) -> Result<Option<ReceiverDeclaration<'a>>, CliDiagnosticFailure>,
    R: Fn(usize) -> Result<Option<&'a [NamespaceReceiverCall]>, CliDiagnosticFailure>,
{
    /// Index reached Loaf frames without opening any additional provider or copying executable bodies.
    pub(super) fn new(
        published: &'a [BodyIrModule],
        authored: &'sources BTreeMap<String, usize>,
        namespace: N,
        receiver_calls: R,
    ) -> Self {
        Self {
            published: published
                .iter()
                .map(|module| (module.module_id.path(), module))
                .collect(),
            authored,
            namespace,
            receiver_calls,
        }
    }

    /// Find a selected method's receiver contract using the same published frame native planning instantiates.
    pub(super) fn requirement(
        &self,
        method: &CanonicalSymbolId,
    ) -> Result<Option<(CanonicalSymbolId, Span)>, CliDiagnosticFailure> {
        let Some(module) = self.module(method, NamespaceReceiverDemand::Method(method))? else {
            return Ok(None);
        };
        let body = module.body(method, true);
        let Some(body) = body else { return Ok(None) };
        let Some(receiver) = body
            .locals
            .first()
            .filter(|local| matches!(local.origin, LocalOrigin::Receiver { .. }))
        else {
            return Ok(None);
        };
        let Some(owner) = nominal_owner(&receiver.ty, &body.named_type_identities) else {
            return Ok(None);
        };
        let call = self.call(method, body, owner)?;
        Ok(call.map(|call| (owner.clone(), call)))
    }

    /// Apply checked argument-slot facts from the exact authored namespace or its linked Loaf frame.
    fn call(
        &self,
        method: &CanonicalSymbolId,
        body: &Body,
        owner: &CanonicalSymbolId,
    ) -> Result<Option<Span>, CliDiagnosticFailure> {
        let authored = canonical_module_identity(method).and_then(|module| self.authored.get(&module).copied());
        if let Some(index) = authored
            && let Some(calls) = (self.receiver_calls)(index)?
        {
            for call in calls.iter().filter(|call| &call.method == method) {
                if self.requires_owner(&call.target, call.slot, owner, body)? {
                    return Ok(Some(call.span));
                }
            }
            return Ok(None);
        }
        incan_frontend::body_ir::retained_receiver_argument_call(body, |target, slot| {
            self.requires_owner(target, slot, owner, body)
        })
    }

    /// At the checked slot, compare the callee's declared nominal identity against the receiver's declaring class.
    fn requires_owner(
        &self,
        target: &CanonicalSymbolId,
        slot: usize,
        owner: &CanonicalSymbolId,
        caller: &Body,
    ) -> Result<bool, CliDiagnosticFailure> {
        let Some(module) = self.module(target, NamespaceReceiverDemand::Parameter(target, slot))? else {
            return Ok(false);
        };
        if let Some(frame) = module.body(target, false) {
            return Ok(frame
                .params
                .get(slot)
                .and_then(|param| nominal_owner(&param.ty, &frame.named_type_identities))
                == Some(owner));
        }
        let Some(callable) = module.callable(target) else {
            return Ok(false);
        };
        let Some(ty) = callable.parameters.get(slot) else {
            return Ok(false);
        };
        let identities = callable
            .declaration_frame()
            .map_or(&caller.named_type_identities, |frame| &frame.named_type_identities);
        Ok(nominal_owner(ty, identities) == Some(owner))
    }

    /// Borrow the module that owns this declaration. Restored source modules open just their admitted namespace.
    fn module(
        &self,
        identity: &CanonicalSymbolId,
        demand: NamespaceReceiverDemand<'_>,
    ) -> Result<Option<ReceiverDeclaration<'a>>, CliDiagnosticFailure> {
        let Some(key) = canonical_module_identity(identity) else {
            return Ok(None);
        };
        if let Some(module) = self.published.get(key.as_str()) {
            return Ok(Some(ReceiverDeclaration::Resident(module)));
        }
        self.authored
            .get(&key)
            .map_or(Ok(None), |&index| (self.namespace)(index, demand))
    }
}

/// Follow a retained type carrier through references to the original nominal declaration.
fn nominal_owner<'a>(ty: &IncanType, identities: &'a SharedIdentities) -> Option<&'a CanonicalSymbolId> {
    match ty {
        IncanType::Named(name) | IncanType::Generic { base: name, .. } => identities.get(name),
        IncanType::Ref(inner) | IncanType::RefMut(inner) => nominal_owner(inner, identities),
        _ => None,
    }
}
