//! Check the written Incan bodies that fill inspected Rust trait slots.

use super::{
    CanonicalSymbolId, MethodDecl, RustItemKind, RustItemMetadata, RustTraitAssoc, SemanticSourceTargetKind, Span,
    Spanned, TraitBound, TypeChecker, errors, type_info,
};

/// Written nominal members eligible to implement a Rust trait.
pub(super) struct NativeTraitOwner<'a> {
    pub(super) kind: &'static str,
    pub(super) name: &'a str,
    pub(super) generic: bool,
    pub(super) methods: &'a [Spanned<MethodDecl>],
}

impl TypeChecker {
    /// Record a concrete owner's request to implement an inspected Rust trait, with every trait method slot it fills.
    ///
    /// The native compiler checks the trait's signatures, required methods, defaults and supertraits. A concrete
    /// model or class can implement a concrete Rust trait that declares only methods. Missing metadata or checked
    /// declaration identities remain refusals, identified separately from unsupported declaration shapes.
    pub(super) fn check_native_trait_adoption(
        &mut self,
        owner: NativeTraitOwner<'_>,
        bound: &TraitBound,
        span: Span,
        path: &str,
        metadata: Option<&RustItemMetadata>,
    ) -> Option<type_info::BodyIrCheckedTraitAdoption> {
        // ---- Trait declaration shape ----
        let concrete = match metadata.map(|metadata| &metadata.kind) {
            None => Err("missing admitted trait metadata"),
            Some(RustItemKind::Trait(_)) if owner.generic => Err("the adopting type has type parameters"),
            Some(RustItemKind::Trait(_)) if !bound.type_args.is_empty() => Err("the adoption has type arguments"),
            Some(RustItemKind::Trait(info)) if !info.type_params.is_empty() => Err("the trait has type parameters"),
            Some(RustItemKind::Trait(info))
                if info
                    .items
                    .iter()
                    .any(|item| !matches!(item, RustTraitAssoc::Function { .. })) =>
            {
                Err("the trait declares associated types or constants")
            }
            Some(RustItemKind::Trait(info)) => Ok(info),
            Some(_) => Err("the admitted item is not a trait"),
        };
        // ---- Checked declaration identities ----
        let identity = |name: &str| {
            self.symbols
                .lookup(name)
                .and_then(|id| self.symbols.identity_of(id))
                .cloned()
        };
        let admitted = concrete.and_then(|info| {
            let trait_identity = identity(&bound.name).ok_or("missing checked trait symbol identity")?;
            let owner_identity = identity(owner.name).ok_or("missing checked adopter symbol identity")?;
            Ok((info, trait_identity, owner_identity))
        });
        let (info, mut trait_identity, identity) = match admitted {
            Ok(inputs) => inputs,
            Err(reason) => {
                self.errors.push(
                    errors::nominal_rust_trait_adoption_unsupported(owner.kind, owner.name, path, span)
                        .with_hint(reason),
                );
                return None;
            }
        };

        // ---- Native trait slots ----
        // The inspected metadata establishes a trait; the imported path still names it.
        trait_identity.kind = SemanticSourceTargetKind::Trait;
        trait_identity.namespace = incan_semantics_core::SymbolNamespace::OrdinaryLexical;
        trait_identity.scope_discriminant = None;
        let mut slots = Vec::new();
        for item in &info.items {
            let RustTraitAssoc::Function { name, .. } = item else {
                continue;
            };
            let slot = Self::synthetic_member_identity(&trait_identity, name, SemanticSourceTargetKind::Method);
            self.bind_native_trait_methods(&owner, bound, path, &identity, &slot)?;
            slots.push(slot);
        }
        Some(type_info::BodyIrCheckedTraitAdoption {
            trait_identity,
            arguments: Vec::new(),
            methods: Some(slots),
            fields: Vec::new(),
            span,
        })
    }

    /// Fill one Rust trait method slot with the canonical identity of the owner's corresponding method.
    /// A method aimed at another trait does not fill it; an unfilled slot keeps the trait's default. A selected
    /// method needs a checked identity, an instance receiver and a body, without method type parameters; refusals
    /// identify the missing or unsupported member input.
    fn bind_native_trait_methods(
        &mut self,
        owner: &NativeTraitOwner<'_>,
        bound: &TraitBound,
        path: &str,
        identity: &CanonicalSymbolId,
        slot: &CanonicalSymbolId,
    ) -> Option<()> {
        for method in owner.methods {
            if method.node.name != slot.declaration_name
                || method
                    .node
                    .trait_target
                    .as_ref()
                    .is_some_and(|target| target.node.name != bound.name)
            {
                continue;
            }

            // ---- Written method requirements ----
            let implementation = self
                .type_info
                .declarations
                .member_declaration_identities
                .get(&method.span)
                .cloned();
            let Some(implementation) = implementation.filter(|_| {
                method.node.type_params.is_empty() && method.node.receiver.is_some() && method.node.body.is_some()
            }) else {
                let reason = if !method.node.type_params.is_empty() {
                    "the implementing method has type parameters"
                } else if method.node.receiver.is_none() {
                    "the implementing method has no instance receiver"
                } else if method.node.body.is_none() {
                    "the implementing method has no body"
                } else {
                    "missing checked implementation method identity"
                };
                self.errors.push(
                    errors::nominal_rust_trait_method_unsupported(
                        owner.kind,
                        owner.name,
                        &method.node.name,
                        path,
                        method.span,
                    )
                    .with_hint(reason),
                );
                return None;
            };

            // ---- Retained native implementation ----
            self.type_info.declarations.native_trait_implementations.push(
                incan_semantics_core::body_ir::TraitImplementation {
                    owner: identity.clone(),
                    method: slot.clone(),
                    implementation,
                    slot_arguments: Vec::new(),
                    type_arguments: Vec::new(),
                },
            );
            self.publish_rust_trait_method(owner.name, &method.node.name);
        }
        Some(())
    }

    /// Append the inspected Rust trait headers alongside source trait adoptions for this owner.
    pub(super) fn record_native_trait_adoptions(
        &mut self,
        owner: &str,
        adoptions: Vec<type_info::BodyIrCheckedTraitAdoption>,
    ) {
        if !adoptions.is_empty() {
            self.type_info
                .declarations
                .body_ir_trait_adoptions
                .entry(owner.to_owned())
                .or_default()
                .extend(adoptions);
        }
    }
}

#[cfg(test)]
mod tests;
