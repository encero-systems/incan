//! Checked evidence for a closed native trait reference.

use std::collections::{HashMap, HashSet};

use incan_lang::interop::{RustImplementedTrait, RustItemKind, RustTraitBound, RustTypeInfo, rust_auto_trait};
use incan_lang::lang::derives::{self, DeriveId};
use incan_lang::lang::traits::{self, TraitId};

use super::{ResolvedType, TypeChecker};
use crate::ast::{Expr, Span, Spanned};
use crate::diagnostics::errors::{self, GenericBoundTarget, TypeArgumentOrigin};
use crate::resolved_type_subst::{substitute_resolved_type, type_param_subst_map};
use crate::typechecker::derive_requirements::DeriveSupport;

impl TypeChecker {
    /// Resolve a checked closed Rust obligation from its exact owner and admitted implementation facts.
    /// Missing proof stays distinct from a refuted obligation.
    pub(in crate::typechecker) fn native_trait_evidence(&self, ty: &ResolvedType, path: &str) -> Option<bool> {
        self.native_trait_reference_evidence(ty, path, &[])
    }

    /// Compare the type arguments of an explicit imported bound in their declared native order.
    pub(in crate::typechecker) fn native_trait_reference_evidence(
        &self,
        ty: &ResolvedType,
        path: &str,
        arguments: &[ResolvedType],
    ) -> Option<bool> {
        self.native_trait_value_evidence(ty, path, arguments, None)
    }

    /// Use the checked value's carrier when the same function signature can hold different environments.
    pub(in crate::typechecker) fn native_trait_value_evidence(
        &self,
        ty: &ResolvedType,
        path: &str,
        arguments: &[ResolvedType],
        value: Option<&Spanned<Expr>>,
    ) -> Option<bool> {
        if matches!(ty, ResolvedType::Function(..))
            && arguments.is_empty()
            && (self.rust_copy_trait(path) || self.rust_trait_matches(path, TraitId::Clone))
            && let Some(value) = value
        {
            return Some(!self.callable_has_environment(value));
        }
        TraitEvidence {
            checker: self,
            visiting: HashSet::new(),
        }
        .prove_reference(ty, path, arguments, &[])
    }

    /// Compare a checked Rust trait identity with the compiler registry's paths for an operation.
    pub(in crate::typechecker) fn rust_trait_matches(&self, path: &str, trait_id: TraitId) -> bool {
        let identity = self.rust_trait_identity(path);
        traits::rust_paths(trait_id)
            .iter()
            .any(|candidate| self.rust_trait_identity(candidate) == identity)
    }

    /// Identify native Copy before applying ownership rules to a concrete carrier.
    pub(super) fn rust_copy_trait(&self, path: &str) -> bool {
        let wanted = self.rust_trait_identity(path);
        derives::rust_ownership_trait_paths(DeriveId::Copy)
            .iter()
            .any(|candidate| self.rust_trait_identity(candidate) == wanted)
    }

    /// Apply the same proof at an explicit trait call. A missing proof remains the native compiler's obligation.
    pub(in crate::typechecker) fn refuse_disproved_native_trait(
        &mut self,
        ty: &ResolvedType,
        path: &str,
        arguments: &[ResolvedType],
        value: Option<&Spanned<Expr>>,
        callee: &str,
        span: Span,
    ) -> bool {
        if self.native_trait_value_evidence(ty, path, arguments, value) != Some(false) {
            return false;
        }
        self.errors.push(errors::generic_bound_not_satisfied(
            callee,
            "Self",
            path,
            GenericBoundTarget::Trait,
            &self.diagnostic_source_type(ty),
            TypeArgumentOrigin::Inferred,
            span,
        ));
        true
    }
}

/// A proof is scoped to one query. A repeated unresolved predicate is not positive evidence.
struct TraitEvidence<'checker> {
    checker: &'checker TypeChecker,
    visiting: HashSet<TraitQuery>,
}

/// An exact obligation, with its requested arguments and associated equalities.
#[derive(Clone, PartialEq, Eq, Hash)]
struct TraitQuery {
    subject: ResolvedType,
    identity: String,
    arguments: Vec<ResolvedType>,
    equalities: Vec<(String, ResolvedType)>,
}

impl TraitEvidence<'_> {
    /// Solve a marker or trait reference with no explicit arguments.
    fn prove(&mut self, ty: &ResolvedType, path: &str) -> Option<bool> {
        self.prove_reference(ty, path, &[], &[])
    }

    /// Guard recursive blanket templates while retaining the outcome for the enclosing predicate.
    fn prove_reference(
        &mut self,
        ty: &ResolvedType,
        path: &str,
        arguments: &[ResolvedType],
        equalities: &[(String, ResolvedType)],
    ) -> Option<bool> {
        let query = TraitQuery {
            subject: ty.clone(),
            identity: self.checker.rust_trait_identity(path),
            arguments: arguments.to_vec(),
            equalities: equalities.to_vec(),
        };
        if !self.visiting.insert(query.clone()) {
            return None;
        }
        let answer = self.prove_type(&query, path);
        self.visiting.remove(&query);
        answer
    }

    /// Compiler markers and source carriers have their own checked authorities. A native nominal uses its metadata.
    fn prove_type(&mut self, query: &TraitQuery, path: &str) -> Option<bool> {
        let ty = &query.subject;
        let unparameterized = query.arguments.is_empty() && query.equalities.is_empty();
        if unparameterized {
            if let Some(marker) = rust_auto_trait(&query.identity) {
                return self.checker.native_thread_safety(ty, marker);
            }
            match query.identity.as_str() {
                "core::marker::Sized" | "std::marker::Sized" => return self.prove_sized(ty),
                "core::marker::PointeeSized"
                | "core::marker::MetaSized"
                | "std::marker::PointeeSized"
                | "std::marker::MetaSized" => return (self.prove_sized(ty) == Some(true)).then_some(true),
                _ => {}
            }
            if let Some(answer) = self.checker.native_array_trait_evidence(ty, path) {
                return Some(answer);
            }
            if let Some(proved) = self.builtin_ownership(ty, path) {
                return Some(proved);
            }
        }
        let Some((owner_path, _, _, _)) = self.checker.rust_identity_for_type(ty) else {
            if unparameterized && let Some(proved) = self.source_evidence(ty, path) {
                return Some(proved);
            }
            return self.prove_templates(ty, query, path, None);
        };
        let Some(owner_record) = self.checker.rust_item_metadata_for_complete_type(&owner_path) else {
            return self.prove_templates(ty, query, path, None);
        };
        let RustItemKind::Type(info) = &owner_record.kind else {
            return None;
        };
        let owner = self.checker.rust_closed_owner(ty, info, &owner_path);
        self.prove_templates(&owner, query, path, Some(info))
    }

    /// Both nominal and trait records can supply templates. Disproof requires closed standard ownership so a
    /// downstream crate's implementation, absent from the provider ABI, remains possible wherever coherence allows it.
    fn prove_templates(
        &mut self,
        owner: &ResolvedType,
        query: &TraitQuery,
        path: &str,
        info: Option<&RustTypeInfo>,
    ) -> Option<bool> {
        let trait_record = self.checker.rust_item_metadata_for_path(path);
        let mut trait_templates = &[][..];
        let mut templates_complete = false;
        if let Some(record) = trait_record.as_ref()
            && let RustItemKind::Trait(info) = &record.kind
        {
            if info.is_auto_trait == Some(true) {
                return None;
            }
            templates_complete = info.implementation_templates_complete
                || standard_native_path(&query.identity)
                    && (self.checker.rust_copy_trait(path)
                        || self.checker.rust_trait_matches(path, TraitId::Clone)
                        || self.checker.rust_trait_matches(path, TraitId::Eq));
            trait_templates = info.implementations.as_slice();
        }
        let owner_templates = info.map_or(&[][..], |info| info.implemented_traits.as_slice());
        let mut unknown = false;
        for implementation in owner_templates.iter().chain(trait_templates) {
            if self.checker.rust_trait_identity(&implementation.path) != query.identity {
                continue;
            }
            let Some(bindings) = self.checker.rust_impl_self_bindings(implementation, owner) else {
                // Incomplete projections can normalize to this owner. An exact native item may also have
                // a qualified spelling, as with a struct declared inside a trait method.
                unknown |= implementation
                    .predicate_evidence
                    .as_ref()
                    .is_some_and(|evidence| !evidence.complete && implementation.self_type.contains(" as "));
                continue;
            };
            match self.prove_implementation(implementation, bindings, query) {
                Some(true) => return Some(true),
                Some(false) => {}
                None => unknown = true,
            }
        }
        if unknown
            || !templates_complete
            || !info.map_or_else(
                || {
                    matches!(
                        owner,
                        ResolvedType::Int | ResolvedType::Float | ResolvedType::Numeric(_) | ResolvedType::Bool
                    )
                },
                |info| info.metadata_completeness.has_trait_impls(),
            )
            || !self.closed_standard_owner(owner)
            || !query.arguments.iter().all(closed_scalar)
            || !query.equalities.is_empty()
        {
            None
        } else {
            Some(false)
        }
    }

    /// Complete a matched Self template from requested trait arguments and associated type equalities.
    fn prove_implementation(
        &mut self,
        implementation: &RustImplementedTrait,
        mut bindings: HashMap<String, ResolvedType>,
        query: &TraitQuery,
    ) -> Option<bool> {
        if implementation.type_arguments.len() != query.arguments.len() {
            return None;
        }
        for (template, actual) in implementation.type_arguments.iter().zip(&query.arguments) {
            let template = self.impl_type(template, implementation);
            let known = substitute_resolved_type(&template, &bindings);
            if self.checker.rust_trait_carriers_match(&known, actual) {
                continue;
            }
            if self.disjoint_scalar_argument(&known, actual) {
                return Some(false);
            }
            self.checker.infer_type_param_bindings(&template, actual, &mut bindings);
            let expected = substitute_resolved_type(&template, &bindings);
            if !self.checker.rust_trait_carriers_match(&expected, actual) {
                return None;
            }
        }
        for (name, expected) in &query.equalities {
            let binding = implementation
                .associated_type_bindings
                .iter()
                .find(|binding| &binding.name == name)?;
            let actual = self.impl_type(&binding.value_path, implementation);
            if !self
                .checker
                .rust_trait_carriers_match(&substitute_resolved_type(&actual, &bindings), expected)
            {
                return None;
            }
        }
        self.prove_bounds(implementation, &bindings)
    }

    /// A native nominal constructor cannot become a scalar by substituting its payload. Aliases, projections,
    /// and unclassified names need normalization before their shapes can disprove a match.
    fn disjoint_scalar_argument(&self, left: &ResolvedType, right: &ResolvedType) -> bool {
        let native_nominal = |ty: &ResolvedType| {
            self.checker
                .rust_identity_for_type(ty)
                .and_then(|(owner, _, _, _)| self.checker.rust_item_metadata_for_path(&owner))
                .is_some_and(|item| matches!(&item.kind, RustItemKind::Type(info) if info.alias_target.is_none()))
        };
        (closed_scalar(left) && (closed_scalar(right) || native_nominal(right)))
            || (closed_scalar(right) && native_nominal(left))
    }

    /// Substitute the selected template before solving predicates and retained static outlives requirements.
    fn prove_bounds(
        &mut self,
        implementation: &RustImplementedTrait,
        bindings: &HashMap<String, ResolvedType>,
    ) -> Option<bool> {
        let evidence = implementation.predicate_evidence.as_ref();
        let mut unknown = evidence.is_some_and(|evidence| !evidence.complete);
        if evidence.is_none()
            && (implementation.self_type.contains('\'')
                || !implementation.type_arguments.is_empty()
                || !implementation.bounds.is_empty())
        {
            unknown = true;
        }
        if let Some(evidence) = evidence {
            for predicate in &evidence.native_predicates {
                match predicate.satisfied {
                    Some(true) => {}
                    Some(false) => return Some(false),
                    None => unknown = true,
                }
            }
            for subject in &evidence.static_types {
                let subject = self.impl_type(subject, implementation);
                unknown |= self.prove_static(&substitute_resolved_type(&subject, bindings)) != Some(true);
            }
        }
        for bound in &implementation.bounds {
            match self.prove_bound(bound, implementation, bindings) {
                Some(true) => {}
                Some(false) => return Some(false),
                None => unknown = true,
            }
        }
        if unknown { None } else { Some(true) }
    }

    /// Function pointers and references have compiler-provided ownership implementations independent of their inputs.
    /// Source callable types share a signature across distinct closure environments, so their Copy and Clone
    /// obligations still need the native closure which owns the captures.
    fn builtin_ownership(&self, ty: &ResolvedType, path: &str) -> Option<bool> {
        if !self.checker.rust_copy_trait(path) && !self.checker.rust_trait_matches(path, TraitId::Clone) {
            return None;
        }
        match ty {
            ResolvedType::Ref(_) => Some(true),
            ResolvedType::RefMut(_) => Some(false),
            ResolvedType::RustPath(display) if display.starts_with('&') || display.contains("fn") => {
                match syn::parse_str::<syn::Type>(display).ok()? {
                    syn::Type::BareFn(_) => Some(true),
                    syn::Type::Reference(reference) => Some(reference.mutability.is_none()),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// A predicate keeps its exact Rust identity after the implementation's own binders are substituted.
    fn prove_bound(
        &mut self,
        bound: &RustTraitBound,
        implementation: &RustImplementedTrait,
        bindings: &HashMap<String, ResolvedType>,
    ) -> Option<bool> {
        let substitute = |display: &str| substitute_resolved_type(&self.impl_type(display, implementation), bindings);
        let subject = substitute(&bound.self_type);
        let arguments = bound
            .type_arguments
            .iter()
            .map(|arg| substitute(arg))
            .collect::<Vec<_>>();
        let equalities = bound
            .associated_type_bindings
            .iter()
            .map(|item| (item.name.clone(), substitute(&item.value_path)))
            .collect::<Vec<_>>();
        self.prove_reference(&subject, &bound.path, &arguments, &equalities)
    }

    /// Resolve a recorded type with the template's own binders in scope.
    fn impl_type(&self, display: &str, implementation: &RustImplementedTrait) -> ResolvedType {
        let ty = self.checker.native_rust_signature_type(display, "");
        self.checker.rust_inference_type(&ty, &implementation.type_params)
    }

    /// Prove a static lifetime only when the checked type has no erased borrow region.
    fn prove_static(&self, ty: &ResolvedType) -> Option<bool> {
        match ty {
            ResolvedType::Int
            | ResolvedType::Float
            | ResolvedType::Numeric(_)
            | ResolvedType::Bool
            | ResolvedType::Unit
            | ResolvedType::Str
            | ResolvedType::Bytes => return Some(true),
            ResolvedType::Tuple(items) if items.iter().all(|item| self.prove_static(item) == Some(true)) => {
                return Some(true);
            }
            _ => {}
        }
        let (owner, _, arguments, _) = self.checker.rust_identity_for_type(ty)?;
        let metadata = self.checker.rust_item_metadata_for_complete_type(&owner)?;
        let RustItemKind::Type(info) = &metadata.kind else {
            return None;
        };
        (!info.has_lifetime_params
            && info.alias_target.is_none()
            && arguments
                .iter()
                .all(|argument| self.prove_static(argument) == Some(true)))
        .then_some(true)
    }

    /// A standard-only owner cannot contain a downstream-local type that would authorize an additional impl.
    /// A nested source argument can retain the local spelling of an imported native owner.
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
        let standard = standard_native_path(path)
            || !path.contains("::")
                && self
                    .checker
                    .rust_canonical_path_for_nominal_receiver(path, None)
                    .is_some_and(|path| standard_native_path(&path));
        standard && arguments.iter().all(|arg| self.closed_standard_owner(arg))
    }

    /// Selected Incan representations supply ordinary derivation facts without consulting a foreign owner's ABI.
    fn source_evidence(&mut self, ty: &ResolvedType, path: &str) -> Option<bool> {
        if matches!(ty, ResolvedType::Function(_, _)) {
            return None;
        }
        let derive = if self.checker.rust_trait_matches(path, TraitId::Clone) {
            match ty {
                ResolvedType::Ref(_) => return Some(true),
                ResolvedType::RefMut(_) => return Some(false),
                _ => {}
            }
            DeriveId::Clone
        } else if self.checker.rust_trait_matches(path, TraitId::Eq) {
            DeriveId::Eq
        } else if self.checker.rust_copy_trait(path) {
            return self.prove_copy_carrier(ty, path);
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

    /// Rust copies a shared reference independently of its referent. A mutable source borrow does not thereby
    /// acquire permission to duplicate its owner. Tuples compose their element obligations.
    fn prove_copy_carrier(&mut self, ty: &ResolvedType, path: &str) -> Option<bool> {
        match ty {
            ResolvedType::Int
            | ResolvedType::Float
            | ResolvedType::Numeric(_)
            | ResolvedType::Bool
            | ResolvedType::Unit
            | ResolvedType::Never
            | ResolvedType::Ref(_) => Some(true),
            ResolvedType::RefMut(_) | ResolvedType::Str | ResolvedType::Bytes => Some(false),
            ResolvedType::Tuple(items) => {
                let mut unknown = false;
                for item in items {
                    match self.prove(item, path) {
                        Some(false) => return Some(false),
                        Some(true) => {}
                        None => unknown = true,
                    }
                }
                (!unknown).then_some(true)
            }
            _ => None,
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
            | ResolvedType::Str
            | ResolvedType::Bytes
            | ResolvedType::Never
            | ResolvedType::Ref(_)
            | ResolvedType::RefMut(_)
            | ResolvedType::Function(_, _) => return Some(true),
            ResolvedType::RustPath(display) if display == "str" || display.starts_with("dyn ") => return Some(false),
            ResolvedType::Tuple(items) => {
                let mut unavailable = false;
                for item in items {
                    match self.prove(item, "core::marker::Sized") {
                        Some(false) => return Some(false),
                        Some(true) => {}
                        None => unavailable = true,
                    }
                }
                return (!unavailable).then_some(true);
            }
            ResolvedType::RustPath(display) if display.starts_with(['&', '*', '[']) || display.contains("fn") => {
                match syn::parse_str::<syn::Type>(display) {
                    Ok(syn::Type::BareFn(_) | syn::Type::Reference(_) | syn::Type::Ptr(_) | syn::Type::Array(_)) => {
                        return Some(true);
                    }
                    Ok(syn::Type::Slice(_)) => return Some(false),
                    _ => {}
                }
            }
            ResolvedType::Generic(name, _) if name == "[]" => return Some(false),
            ResolvedType::RustPath(display) if self.checker.rust_array_parts(display).is_some() => return Some(true),
            _ => {}
        }
        // A transparent alias can erase the path that carries its closed Rust layout proof.
        if let ResolvedType::RustPath(display) = ty
            && display.contains("::")
            && !display.contains('<')
            && let Some(alias) = self
                .checker
                .known_rust_type_alias_for_path(display)
                .and_then(|lookup| lookup.into_alias())
            && let Some(sized) = alias.native_sized
        {
            return Some(sized);
        }
        let (owner, _, mut arguments, _) = self.checker.rust_identity_for_type(ty)?;
        let record = self.checker.rust_item_metadata_for_complete_type(&owner)?;
        let RustItemKind::Type(info) = &record.kind else {
            return None;
        };
        if let Some(sized) = info.native_sized {
            return Some(sized);
        }
        if !info.metadata_completeness.is_complete()
            || info.alias_target.is_some()
            || !self.checker.complete_rust_owner_arguments(info, &mut arguments)
        {
            return None;
        }
        let Some(tail) = info.fields.last() else {
            return info.metadata_completeness.has_constructible_layout().then_some(true);
        };
        let bindings = type_param_subst_map(&info.type_params, &arguments);
        let ty = self.checker.native_rust_signature_type(&tail.type_display, &owner);
        let ty = self.checker.rust_inference_type(&ty, &info.type_params);
        self.prove(&substitute_resolved_type(&ty, &bindings), "core::marker::Sized")
    }
}

/// An exact scalar cannot normalize through a projection or name an owner local to a downstream crate.
fn closed_scalar(ty: &ResolvedType) -> bool {
    matches!(
        ty,
        ResolvedType::Int | ResolvedType::Float | ResolvedType::Numeric(_) | ResolvedType::Bool
    )
}

/// Whether Rust's standard crates own the identity in this ABI.
fn standard_native_path(path: &str) -> bool {
    matches!(path.split("::").next(), Some("std" | "core" | "alloc"))
}
