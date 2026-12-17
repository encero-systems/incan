//! Eligibility checks for owned, dynamically dispatched source trait values.

use std::collections::BTreeSet;

use incan_lang::lang::types::collections::{CollectionTypeId, from_str as collection_type_id};

use super::{MethodInfo, ResolvedType, Span, TypeChecker, errors};

impl TypeChecker {
    /// Check direct trait storage or the elements of a list that owns trait values.
    pub(super) fn check_stored_trait_annotation(&mut self, ty: &ResolvedType, span: Span) -> bool {
        self.check_stored_trait_leaf(ty, span) || self.check_stored_trait_list_annotation(ty, span)
    }

    /// Lists admit trait elements at a value boundary, including in callable signatures.
    pub(super) fn check_stored_trait_list_annotation(&mut self, ty: &ResolvedType, span: Span) -> bool {
        let ResolvedType::Generic(name, arguments) = ty else {
            return false;
        };
        if let (Some(CollectionTypeId::List), [element]) = (collection_type_id(name), arguments.as_slice()) {
            return self.check_stored_trait_annotation(element, span);
        }
        false
    }

    /// Whether a checked value destination directly names a source trait.
    pub(super) fn is_source_trait_destination(&self, ty: &ResolvedType) -> bool {
        match ty {
            ResolvedType::Named(name) | ResolvedType::Generic(name, _) => {
                self.lookup_semantic_trait_info(name).is_some()
            }
            _ => false,
        }
    }

    /// Record a checked conversion only at a storage boundary. Ordinary trait-bound calls keep their own ABI.
    pub(super) fn record_trait_storage_destination(
        &mut self,
        actual: &ResolvedType,
        target: &ResolvedType,
        span: Span,
    ) {
        if actual != target
            && self.is_source_trait_destination(target)
            && self.types_compatible(actual, target)
            && !self.refuse_borrowed_value_without_clone(actual, target, span)
        {
            self.type_info
                .expressions
                .value_destination_types
                .insert(span, target.clone());
        }
    }

    /// Check the nominal trait or let the caller handle a type with some other storage shape.
    fn check_stored_trait_leaf(&mut self, ty: &ResolvedType, span: Span) -> bool {
        let (ResolvedType::Named(name) | ResolvedType::Generic(name, _)) = ty else {
            return false;
        };
        if self.lookup_semantic_trait_info(name).is_none() {
            return false;
        }
        if let Some(identity) = self.trait_identity_named(name) {
            self.type_info
                .declarations
                .named_type_identities
                .entry(name.clone())
                .or_insert(identity);
        }
        if let Some((method, reason)) = self.trait_dispatch_blocker(name, &mut BTreeSet::new()) {
            self.errors.push(errors::trait_method_prevents_storage(
                &self.diagnostic_type(ty),
                &method,
                reason,
                span,
            ));
        } else {
            self.retain_stored_interface(name, ty);
        }
        true
    }

    /// Keep the checked slot signatures even in a unit that creates no concrete adopter.
    fn retain_stored_interface(&mut self, name: &str, ty: &ResolvedType) {
        if self.type_info.traits.stored_interfaces.contains_key(ty) {
            return;
        }
        let Some(info) = self.lookup_semantic_trait_info(name) else {
            return;
        };
        let args = match ty {
            ResolvedType::Generic(_, args) => args.as_slice(),
            _ => &[],
        };
        let info = self.instantiate_trait_info(info, args);
        let mut methods = Vec::new();
        self.collect_instantiated_trait_method_entries(
            name,
            &info,
            args,
            None,
            &mut std::collections::HashSet::new(),
            &mut methods,
        );
        self.type_info.traits.stored_interfaces.insert(
            ty.clone(),
            methods
                .into_iter()
                .map(|method| (method.origin_type_args, method.info))
                .collect(),
        );
    }

    /// The complete interface includes inherited methods. Declaration-name order gives a stable diagnostic.
    fn trait_dispatch_blocker(&self, name: &str, checked: &mut BTreeSet<String>) -> Option<(String, &'static str)> {
        if !checked.insert(name.to_owned()) {
            return None;
        }
        let info = self.lookup_semantic_trait_info(name)?;
        info.methods
            .iter()
            .filter_map(|(name, method)| Some((name.as_str(), dispatch_blocker(method)?)))
            .min_by_key(|(name, _)| *name)
            .map(|(name, reason)| (name.to_owned(), reason))
            .or_else(|| {
                info.supertraits
                    .iter()
                    .find_map(|(name, _)| self.trait_dispatch_blocker(name, checked))
            })
    }
}

/// A dynamic slot needs a receiver and one signature that every adopter implements.
fn dispatch_blocker(method: &MethodInfo) -> Option<&'static str> {
    if !method.type_params.is_empty() {
        Some("has type parameters")
    } else if method.receiver.is_none() {
        Some("has no receiver")
    } else if mentions_self(&method.return_type) || method.params.iter().any(|param| mentions_self(&param.ty)) {
        Some("uses Self in its signature")
    } else {
        None
    }
}

/// Inspect the entire signature for types that depend on the receiver's hidden concrete type.
fn mentions_self(ty: &ResolvedType) -> bool {
    match ty {
        ResolvedType::SelfType => true,
        ResolvedType::Generic(_, items) | ResolvedType::Tuple(items) => items.iter().any(mentions_self),
        ResolvedType::FrozenList(inner)
        | ResolvedType::FrozenSet(inner)
        | ResolvedType::TypeToken(inner)
        | ResolvedType::Ref(inner)
        | ResolvedType::RefMut(inner) => mentions_self(inner),
        ResolvedType::FrozenDict(key, value) => mentions_self(key) || mentions_self(value),
        ResolvedType::Function(params, output) => {
            params.iter().any(|param| mentions_self(&param.ty)) || mentions_self(output)
        }
        _ => false,
    }
}
