//! Checked evidence for a closed native trait reference.

use std::collections::HashSet;

use incan_lang::interop::{RustImplementedTrait, RustItemKind, RustTraitBound, RustTypeInfo, rust_auto_trait};
use incan_lang::lang::derives::{self, DeriveId};
use incan_lang::lang::traits::{self, TraitId};

use super::{ResolvedType, TypeChecker};
use crate::resolved_type_subst::{substitute_resolved_type, type_param_subst_map};
use crate::typechecker::derive_requirements::DeriveSupport;

impl TypeChecker {
    /// Resolve a checked closed Rust obligation from its exact owner and admitted implementation facts.
    /// Missing proof stays distinct from a refuted obligation.
    pub(in crate::typechecker) fn native_trait_evidence(&self, ty: &ResolvedType, path: &str) -> Option<bool> {
        TraitEvidence {
            checker: self,
            visiting: HashSet::new(),
        }
        .prove(ty, path)
    }

    /// Compare a checked Rust trait identity with the compiler registry's paths for an operation.
    pub(in crate::typechecker) fn rust_trait_matches(&self, path: &str, trait_id: TraitId) -> bool {
        let identity = self.rust_trait_identity(path);
        traits::rust_paths(trait_id)
            .iter()
            .any(|candidate| self.rust_trait_identity(candidate) == identity)
    }
}

/// A proof is scoped to one query. A repeated unresolved predicate is not positive evidence.
struct TraitEvidence<'checker> {
    checker: &'checker TypeChecker,
    visiting: HashSet<(ResolvedType, String)>,
}

impl TraitEvidence<'_> {
    /// Guard recursive blanket templates while retaining the outcome for the enclosing predicate.
    fn prove(&mut self, ty: &ResolvedType, path: &str) -> Option<bool> {
        let identity = self.checker.rust_trait_identity(path);
        let query = (ty.clone(), identity);
        if !self.visiting.insert(query.clone()) {
            return None;
        }
        let answer = self.prove_type(ty, &query.1, path);
        self.visiting.remove(&query);
        answer
    }

    /// Compiler markers and source carriers have their own checked authorities. A native nominal uses its metadata.
    fn prove_type(&mut self, ty: &ResolvedType, identity: &str, path: &str) -> Option<bool> {
        if let Some(marker) = rust_auto_trait(identity) {
            return self.checker.native_thread_safety(ty, marker);
        }
        match identity {
            "core::marker::Sized" | "std::marker::Sized" => return self.prove_sized(ty),
            "core::marker::PointeeSized"
            | "core::marker::MetaSized"
            | "std::marker::PointeeSized"
            | "std::marker::MetaSized" => {
                return (self.prove_sized(ty) == Some(true)).then_some(true);
            }
            _ => {}
        }
        if let Some(answer) = self.checker.native_array_trait_evidence(ty, path) {
            return Some(answer);
        }
        let Some((owner_path, _, _, _)) = self.checker.rust_identity_for_type(ty) else {
            return self.source_evidence(ty, path);
        };
        let owner_record = self.checker.rust_item_metadata_for_complete_type(&owner_path)?;
        let RustItemKind::Type(info) = &owner_record.kind else {
            return None;
        };
        let owner = self.checker.rust_closed_owner(ty, info, &owner_path);
        self.prove_templates(&owner, identity, path, info)
    }

    /// Read native self templates from both owners of admitted evidence. A disproof needs complete standard
    /// ownership, including every argument, so an implementation supplied by a downstream crate can remain open.
    fn prove_templates(
        &mut self,
        owner: &ResolvedType,
        identity: &str,
        path: &str,
        info: &RustTypeInfo,
    ) -> Option<bool> {
        let trait_record = self.checker.rust_item_metadata_for_path(path);
        let trait_templates = trait_record
            .as_ref()
            .and_then(|record| match &record.kind {
                RustItemKind::Trait(info) => Some(info.implementations.as_slice()),
                _ => None,
            })
            .unwrap_or_default();
        let mut unknown = false;
        for implementation in info.implemented_traits.iter().chain(trait_templates) {
            if self.checker.rust_trait_identity(&implementation.path) != identity
                || !implementation.type_arguments.is_empty()
            {
                continue;
            }
            if let Some(bindings) = self.checker.rust_impl_self_bindings(implementation, owner) {
                match self.prove_bounds(implementation, &bindings) {
                    Some(true) => return Some(true),
                    Some(false) => {}
                    None => unknown = true,
                }
            }
        }
        if unknown
            || !info.metadata_completeness.has_trait_impls()
            || !standard_native_path(identity)
            || !self.closed_standard_owner(owner)
        {
            None
        } else {
            Some(false)
        }
    }

    /// Substitute the selected Self template before solving its predicates. Associated equalities require their own
    /// retained evidence and are deferred at this boundary.
    fn prove_bounds(
        &mut self,
        implementation: &RustImplementedTrait,
        bindings: &std::collections::HashMap<String, ResolvedType>,
    ) -> Option<bool> {
        let mut unknown = false;
        for bound in &implementation.bounds {
            match self.prove_bound(bound, implementation, bindings) {
                Some(true) => {}
                Some(false) => return Some(false),
                None => unknown = true,
            }
        }
        if unknown { None } else { Some(true) }
    }

    /// A predicate keeps its exact Rust identity after the implementation's own binders are substituted.
    fn prove_bound(
        &mut self,
        bound: &RustTraitBound,
        implementation: &RustImplementedTrait,
        bindings: &std::collections::HashMap<String, ResolvedType>,
    ) -> Option<bool> {
        if !bound.type_arguments.is_empty() || !bound.associated_type_bindings.is_empty() {
            return None;
        }
        let subject = self.checker.native_rust_signature_type(&bound.self_type, "");
        let subject = self.checker.rust_inference_type(&subject, &implementation.type_params);
        self.prove(&substitute_resolved_type(&subject, bindings), &bound.path)
    }

    /// A standard-only owner cannot contain a downstream-local type that would authorize an additional impl.
    fn closed_standard_owner(&self, ty: &ResolvedType) -> bool {
        if matches!(
            ty,
            ResolvedType::Int | ResolvedType::Float | ResolvedType::Numeric(_) | ResolvedType::Bool
        ) {
            return true;
        }
        let Some((base, definition, arguments, _)) = self.checker.rust_identity_for_type(ty) else {
            return false;
        };
        let path = definition.as_deref().unwrap_or(&base);
        standard_native_path(path) && arguments.iter().all(|arg| self.closed_standard_owner(arg))
    }

    /// Selected Incan representations supply ordinary derivation facts without consulting a foreign owner's ABI.
    fn source_evidence(&self, ty: &ResolvedType, path: &str) -> Option<bool> {
        let derive = if self.checker.rust_trait_matches(path, TraitId::Clone) {
            DeriveId::Clone
        } else if self.checker.rust_trait_matches(path, TraitId::Eq) {
            DeriveId::Eq
        } else if derives::rust_ownership_trait_paths(DeriveId::Copy)
            .iter()
            .any(|candidate| self.checker.rust_trait_identity(candidate) == self.checker.rust_trait_identity(path))
        {
            return match ty {
                ResolvedType::Int
                | ResolvedType::Float
                | ResolvedType::Numeric(_)
                | ResolvedType::Bool
                | ResolvedType::Unit => Some(true),
                _ => None,
            };
        } else {
            return None;
        };
        // Rust aliases must obtain a native record before a derive can answer their obligation.
        if matches!(ty, ResolvedType::RustPath(_)) {
            return None;
        }
        match self.checker.derive_support(ty, derive) {
            DeriveSupport::Supported => Some(true),
            DeriveSupport::Missing(_) => Some(false),
            DeriveSupport::Unknown => None,
        }
    }

    /// Size evidence follows a recorded native layout's final field after substituting its owning type arguments.
    /// Unknown tails defer to the native compiler.
    fn prove_sized(&mut self, ty: &ResolvedType) -> Option<bool> {
        match ty {
            ResolvedType::Int
            | ResolvedType::Float
            | ResolvedType::Numeric(_)
            | ResolvedType::Bool
            | ResolvedType::Unit
            | ResolvedType::Ref(_)
            | ResolvedType::RefMut(_) => return Some(true),
            ResolvedType::RustPath(display) if display == "str" || display.starts_with("dyn ") => return Some(false),
            ResolvedType::Generic(name, _) if name == "[]" => return Some(false),
            ResolvedType::RustPath(display) if self.checker.rust_array_parts(display).is_some() => return Some(true),
            _ => {}
        }
        let (owner, _, arguments, _) = self.checker.rust_identity_for_type(ty)?;
        let record = self.checker.rust_item_metadata_for_complete_type(&owner)?;
        let RustItemKind::Type(info) = &record.kind else {
            return None;
        };
        if !info.metadata_completeness.has_trait_impls() || info.alias_target.is_some() {
            return None;
        }
        let Some(tail) = info.fields.last() else {
            return Some(true);
        };
        let bindings = type_param_subst_map(&info.type_params, &arguments);
        let ty = self.checker.native_rust_signature_type(&tail.type_display, &owner);
        let ty = self.checker.rust_inference_type(&ty, &info.type_params);
        self.prove(&substitute_resolved_type(&ty, &bindings), "core::marker::Sized")
    }
}

/// Whether Rust's standard crates own the identity in this ABI.
fn standard_native_path(path: &str) -> bool {
    matches!(path.split("::").next(), Some("std" | "core" | "alloc"))
}
