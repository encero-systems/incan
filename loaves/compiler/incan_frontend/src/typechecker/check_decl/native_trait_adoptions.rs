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
    /// model or class can implement a concrete Rust trait that declares only methods.
    pub(super) fn check_native_trait_adoption(
        &mut self,
        owner: NativeTraitOwner<'_>,
        bound: &TraitBound,
        span: Span,
        path: &str,
        metadata: Option<&RustItemMetadata>,
    ) -> Option<type_info::BodyIrCheckedTraitAdoption> {
        let concrete = match metadata.map(|metadata| &metadata.kind) {
            Some(RustItemKind::Trait(info)) => (!owner.generic
                && bound.type_args.is_empty()
                && info.type_params.is_empty()
                && info
                    .items
                    .iter()
                    .all(|item| matches!(item, RustTraitAssoc::Function { .. })))
            .then_some(info),
            _ => None,
        };
        let identity = |name: &str| {
            self.symbols
                .lookup(name)
                .and_then(|id| self.symbols.identity_of(id))
                .cloned()
        };
        let (Some(info), Some(mut trait_identity), Some(identity)) =
            (concrete, identity(&bound.name), identity(owner.name))
        else {
            self.errors.push(errors::nominal_rust_trait_adoption_unsupported(
                owner.kind, owner.name, path, span,
            ));
            return None;
        };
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
    /// A method aimed at another trait does not fill it; an unfilled slot keeps the trait's default.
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
            let implementation = self
                .type_info
                .declarations
                .member_declaration_identities
                .get(&method.span)
                .cloned();
            let Some(implementation) = implementation.filter(|_| {
                method.node.type_params.is_empty() && method.node.receiver.is_some() && method.node.body.is_some()
            }) else {
                self.errors.push(errors::nominal_rust_trait_method_unsupported(
                    owner.kind,
                    owner.name,
                    &method.node.name,
                    path,
                    method.span,
                ));
                return None;
            };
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
