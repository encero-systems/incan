//! Retain consumer method selection after a provider's private alias return, without changing legacy checker facts.

use super::{BodyBuilder, CanonicalSymbolId, IncanType, SemanticSourceTargetKind, ast, bir};
use incan_semantics_core::SymbolNamespace;

/// One checked, provider-owned immutable method taking only its receiver.
#[derive(Clone, PartialEq)]
pub(super) struct PublishedMethod {
    /// Exact declared owner, including its module and declaration anchor.
    pub(super) owner: CanonicalSymbolId,
    /// Exact checked method declaration; consumers never reconstruct this from an encoded name.
    pub(super) canonical: CanonicalSymbolId,
    /// Declared result carrier retained by the providing body; unresolved storage still refuses at admission.
    pub(super) return_type: IncanType,
}

/// One provider method indexed without copying its canonical owner or return type.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct BorrowedMethod<'a> {
    owner: &'a CanonicalSymbolId,
    canonical: &'a CanonicalSymbolId,
    return_type: &'a IncanType,
}

impl BorrowedMethod<'_> {
    /// Transfer the one selected method to the call site that needs to own those facts.
    fn own(self) -> PublishedMethod {
        PublishedMethod {
            owner: self.owner.clone(),
            canonical: self.canonical.clone(),
            return_type: self.return_type.clone(),
        }
    }
}

/// Visit the immutable method frames that take only their receiver, each with its exact retained owner.
/// An accepted frame must agree with the declaration anchor, origin and checked receiver type.
pub(super) fn collect_module<'a>(
    module: &'a bir::BodyIrModule,
    mut add: impl FnMut(&'a CanonicalSymbolId, BorrowedMethod<'a>),
) {
    let owners: std::collections::HashSet<_> = module.nominal_declarations.iter().map(|item| &item.canonical).collect();
    for body in module.callable_declaration_frames() {
        let Some(identity) = &body.canonical else { continue };
        if identity.kind != SemanticSourceTargetKind::Method
            || identity.namespace != SymbolNamespace::Member
            || !body.type_parameters.is_empty()
        {
            continue;
        }
        let [receiver] = body.params.as_slice() else { continue };
        let IncanType::Named(receiver_name) = &receiver.ty else {
            continue;
        };
        let Some(owner) = body.named_type_identities.get(receiver_name) else {
            continue;
        };
        if receiver.name != "self"
            || receiver.mutable
            || !owners.contains(owner)
            || identity.origin != owner.origin
            || identity.declaration_span.start < owner.declaration_span.start
            || identity.declaration_span.end > owner.declaration_span.end
        {
            continue;
        }
        add(
            owner,
            BorrowedMethod {
                owner,
                canonical: identity,
                return_type: &body.return_type,
            },
        );
    }
}

impl BodyBuilder<'_, '_> {
    /// Select one exact provider method only when a checked owner survives the private alias return.
    ///
    /// Existing checker selections are never replaced. An absent owner, missing body, competing method or unsupported
    /// argument/receiver contract leaves the call unresolved; a same-spelled owner in another module grants nothing.
    pub(super) fn retained_alias_method(
        &self,
        receiver: &ast::Spanned<ast::Expr>,
        name: &str,
        type_args: &[ast::Spanned<ast::Type>],
        args: &[ast::CallArg],
        span: ast::Span,
    ) -> Option<PublishedMethod> {
        if !type_args.is_empty()
            || !args.is_empty()
            || self.type_info.resolved_identity(span).is_some()
            || self.type_info.traits.self_method_identities.contains_key(&span)
        {
            return None;
        }
        let IncanType::Named(carrier) = self
            .published_expression_type(receiver)
            .unwrap_or_else(|| self.resolve_ty(receiver.span))
        else {
            return None;
        };
        let owner = super::parameter_types::retained_nominal_identity(&carrier, self.type_info)?;
        let mut candidates = self
            .declarations
            .receiver_methods(owner)
            .filter(|method| method.canonical.declaration_name == name);
        let selected = candidates.next()?;
        if candidates.any(|candidate| candidate != selected) {
            return None;
        }
        Some(selected.own())
    }
}
