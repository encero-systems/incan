//! Checked evidence for a closed native trait reference.

use std::collections::{HashMap, HashSet};

use incan_lang::interop::capabilities::{RustSizeTrait, rust_size_trait};
use incan_lang::interop::metadata::{RustNativePredicate, RustNativePredicateRequirement, RustSizeEvidence};
use incan_lang::interop::{RustImplementedTrait, RustItemKind, RustTraitBound, RustTypeInfo, rust_auto_trait};
use incan_lang::lang::derives::{self, DeriveId};
use incan_lang::lang::traits::{self, TraitId};

use super::{ResolvedType, TypeChecker, native_trait_regions::regions_in_native_type};
use crate::ast::{Expr, Span, Spanned};
use crate::diagnostics::errors::{self, GenericBoundTarget, TypeArgumentOrigin};
use crate::resolved_type_subst::{substitute_resolved_type, type_param_subst_map};
use crate::typechecker::{derive_requirements::DeriveSupport, helpers::render_resolved_type_as_rust_arg};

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
        self.native_trait_value_proof(ty, path, arguments, value).ok().flatten()
    }

    /// Return missing evidence separately from disproof and from obligations that remain open by construction.
    pub(in crate::typechecker) fn native_trait_value_proof(
        &self,
        ty: &ResolvedType,
        path: &str,
        arguments: &[ResolvedType],
        value: Option<&Spanned<Expr>>,
    ) -> Result<Option<bool>, String> {
        if matches!(ty, ResolvedType::Function(..))
            && arguments.is_empty()
            && (self.rust_copy_trait(path) || self.rust_trait_matches(path, TraitId::Clone))
        {
            if let Some(value) = value {
                return Ok(Some(!self.callable_has_environment(value)));
            }
            return Err("the callable's checked storage environment".into());
        }
        let mut evidence = TraitEvidence {
            checker: self,
            value,
            visiting: HashSet::new(),
            settled: HashMap::new(),
            cycle_cuts: 0,
            missing: None,
        };
        let proof = evidence.prove_reference(ty, path, arguments, &[]);
        if proof.is_none()
            && let Some(missing) = evidence.missing
            && !self.native_trait_type_is_open(ty)
            && !arguments.iter().any(|arg| self.native_trait_type_is_open(arg))
        {
            return Err(missing);
        }
        Ok(proof)
    }

    /// Include nested source placeholders and the binders retained inside a native type display when deciding
    /// whether a call requests proof for a concrete carrier.
    fn native_trait_type_is_open(&self, ty: &ResolvedType) -> bool {
        matches!(ty, ResolvedType::Unknown | ResolvedType::CallSiteInfer)
            || Self::mentions_foreign_type_variable(&self.rust_inference_type(ty, &[]), &[])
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

    /// Apply the same proof at an explicit trait call and name missing evidence for a closed obligation.
    pub(in crate::typechecker) fn refuse_disproved_native_trait(
        &mut self,
        ty: &ResolvedType,
        path: &str,
        arguments: &[ResolvedType],
        value: Option<&Spanned<Expr>>,
        callee: &str,
        span: Span,
    ) -> bool {
        match self.native_trait_value_proof(ty, path, arguments, value) {
            Err(missing) => {
                self.errors.push(errors::rust_trait_evidence_missing(
                    &self.diagnostic_source_type(ty),
                    path,
                    &missing,
                    span,
                ));
                return true;
            }
            Ok(Some(false)) => {}
            Ok(_) => return false,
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
    value: Option<&'checker Spanned<Expr>>,
    visiting: HashSet<TraitQuery>,
    settled: HashMap<TraitQuery, Option<bool>>,
    cycle_cuts: usize,
    missing: Option<String>,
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
    /// Keep a missing input of the requested reference. An opaque subgoal of a conditional implementation is
    /// still checked by the linked Rust compiler, which can resolve facts beyond the selected declaration set.
    fn record_requested_missing(&mut self, reason: impl FnOnce() -> String) {
        if self.visiting.len() == 1 {
            self.missing.get_or_insert_with(reason);
        }
    }

    /// Solve a marker or trait reference with no explicit arguments.
    fn prove(&mut self, ty: &ResolvedType, path: &str) -> Option<bool> {
        self.prove_reference(ty, path, &[], &[])
    }

    /// Share settled subgoals across templates in this proof. A cycle-dependent unknown may be resolved when
    /// approached from another branch, so only conclusive answers and cycle-free unknowns can be reused.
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
        if let Some(answer) = self.settled.get(&query) {
            return *answer;
        }
        if !self.visiting.insert(query.clone()) {
            self.cycle_cuts += 1;
            return None;
        }
        let cycle_cuts = self.cycle_cuts;
        let answer = self.prove_type(&query, path);
        self.visiting.remove(&query);
        if !self.visiting.is_empty() && (answer.is_some() || self.cycle_cuts == cycle_cuts) {
            self.settled.insert(query, answer);
        }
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
            if let Some(size) = rust_size_trait(&query.identity) {
                let result = self.prove_size(ty, size);
                if result.is_none() && self.checker.rust_canonical_path_for_receiver_type(ty).is_some() {
                    self.record_requested_missing(|| format!("the Rust layout required by `{}`", size.path()));
                }
                return result;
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
        let definition = owner_record.definition_path.as_deref().unwrap_or(&owner_path);
        let native = NativeOwner {
            info,
            names: [
                nominal_name(&owner_path),
                nominal_name(definition),
                nominal_name(info.alias_target.as_deref().unwrap_or(definition)),
            ],
        };
        self.prove_templates(&owner, query, path, Some(native))
    }

    /// Both nominal and trait records can supply templates. Disproof requires complete template evidence and
    /// closed standard types for Self and the trait arguments, since a downstream crate could otherwise supply an
    /// implementation.
    fn prove_templates(
        &mut self,
        owner: &ResolvedType,
        query: &TraitQuery,
        path: &str,
        native: Option<NativeOwner<'_>>,
    ) -> Option<bool> {
        let trait_record = self.checker.rust_item_metadata_for_path(path);
        let mut trait_templates = &[][..];
        let mut templates_complete = false;
        let mut compiler_provided = false;
        if let Some(record) = trait_record.as_ref()
            && let RustItemKind::Trait(info) = &record.kind
        {
            compiler_provided = info.compiler_provided;
            templates_complete = info.implementation_templates_complete
                || standard_native_path(&query.identity)
                    && (self.checker.rust_copy_trait(path)
                        || self.checker.rust_trait_matches(path, TraitId::Clone)
                        || self.checker.rust_trait_matches(path, TraitId::Eq));
            trait_templates = info.implementations.as_slice();
        }
        let owner_templates = native.map_or(&[][..], |native| native.info.implemented_traits.as_slice());
        // A type's own implementation settles most proofs, so the templates that name the type come first. Only a proof
        // ends the search, so the order can't change an answer. A template that names another declared type can't match
        // a type with a native record, nor a primitive, and one that names another primitive can't match a type whose
        // names are known. A trait such as Clone has thousands of those, so the name is compared before the type is.
        // Any other type can stand for a native type under another name, so it is compared with all of them.
        let names = match (native, owner) {
            (Some(native), _) => Some(native.names),
            (None, ResolvedType::RustPath(path)) if is_primitive_display(path) => Some([path.as_str(); 3]),
            (None, _) => None,
        };
        let skips_declared = names.is_some() || is_primitive(owner);
        let names_owner = |implementation: &&RustImplementedTrait| {
            names.is_some_and(|names| names.contains(&nominal_name(&implementation.self_type)))
        };
        let names_other = |display: &str| {
            (skips_declared && names_nominal(display)) || (names.is_some() && is_primitive_display(display))
        };
        let templates = || owner_templates.iter().chain(trait_templates);
        let own = templates().filter(names_owner);
        let others = templates()
            .filter(|implementation| !names_owner(implementation) && !names_other(&implementation.self_type));
        let mut unknown = false;
        for implementation in own.chain(others) {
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
            || !native.map_or_else(
                || {
                    matches!(
                        owner,
                        ResolvedType::Int | ResolvedType::Float | ResolvedType::Numeric(_) | ResolvedType::Bool
                    )
                },
                |native| native.info.metadata_completeness.has_trait_impls(),
            )
            || !self.closed_standard_type(owner)
            || !query
                .arguments
                .iter()
                .all(|argument| self.closed_standard_type(argument))
            || !query.equalities.is_empty()
        {
            if compiler_provided && !templates_complete {
                self.record_requested_missing(|| format!("compiler-provided Rust evidence for `{path}`"));
            }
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
        let arguments = implementation.type_arguments.iter().zip(&query.arguments);
        for (template, actual) in arguments
            .clone()
            .filter(|(template, _)| !template.contains(" as "))
            .chain(arguments.filter(|(template, _)| template.contains(" as ")))
        {
            if template.contains(" as ") {
                let normalized =
                    self.instantiate_requested_argument(template, &implementation.type_params, &bindings)?;
                if self.checker.rust_trait_carriers_match(&normalized, actual) {
                    continue;
                }
                return self.disjoint_scalar_argument(&normalized, actual).then_some(false);
            }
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
            let actual =
                self.instantiate_requested_argument(&binding.value_path, &implementation.type_params, &bindings)?;
            if !self.checker.rust_trait_carriers_match(&actual, expected) {
                return self.disjoint_scalar_argument(&actual, expected).then_some(false);
            }
        }
        self.prove_bounds(implementation, &bindings, &query.subject)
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
        subject: &ResolvedType,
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
            let regions = evidence
                .self_regions
                .as_ref()
                .and_then(|template| self.region_bindings(template, subject));
            if evidence.self_regions.is_some() && regions.is_none() {
                self.record_requested_missing(|| "the Rust Self carrier's native region arguments".into());
                unknown = true;
            }
            for predicate in &evidence.native_predicates {
                match native_predicate_proof(predicate, regions.as_ref()) {
                    Some(true) => {}
                    Some(false) => return Some(false),
                    None => {
                        if predicate.requirement.is_some() {
                            self.record_requested_missing(|| format!("the Rust predicate `{}`", predicate.clause));
                        }
                        unknown = true;
                    }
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
        let subject = self.instantiate_impl_display(&bound.self_type, &implementation.type_params, bindings)?;
        let arguments = bound
            .type_arguments
            .iter()
            .map(|arg| self.instantiate_impl_display(arg, &implementation.type_params, bindings))
            .collect::<Option<Vec<_>>>()?;
        let equalities = bound
            .associated_type_bindings
            .iter()
            .map(|item| {
                self.instantiate_impl_display(&item.value_path, &implementation.type_params, bindings)
                    .map(|value| (item.name.clone(), value))
            })
            .collect::<Option<Vec<_>>>()?;
        self.prove_reference(&subject, &bound.path, &arguments, &equalities)
    }

    /// Resolve a recorded type with the template's own binders in scope.
    fn impl_type(&self, display: &str, implementation: &RustImplementedTrait) -> ResolvedType {
        let ty = self.checker.native_rust_signature_type(display, "");
        self.checker.rust_inference_type(&ty, &implementation.type_params)
    }

    /// Preserve the projected type needed to compare an argument or equality in the requested reference.
    fn instantiate_requested_argument(
        &mut self,
        display: &str,
        parameters: &[String],
        bindings: &HashMap<String, ResolvedType>,
    ) -> Option<ResolvedType> {
        let resolved = self.instantiate_impl_display(display, parameters, bindings);
        if resolved.is_none() {
            self.record_requested_missing(|| format!("the associated type `{display}`"));
        }
        resolved
    }

    /// Normalize a projection only after the template's Rust binders are closed. Ordinary types use structural
    /// substitution, so a rendered source name never replaces an already resolved native argument.
    fn instantiate_impl_display(
        &self,
        display: &str,
        parameters: &[String],
        bindings: &HashMap<String, ResolvedType>,
    ) -> Option<ResolvedType> {
        if !display.contains(" as ") {
            let ty = self.checker.native_rust_signature_type(display, "");
            let ty = self.checker.rust_inference_type(&ty, parameters);
            return Some(substitute_resolved_type(&ty, bindings));
        }
        let displays = bindings
            .iter()
            .map(|(name, ty)| (name.as_str(), render_resolved_type_as_rust_arg(ty)))
            .collect::<HashMap<_, _>>();
        let closed = TypeChecker::substitute_rust_binders(display, |name| displays.get(name).map(String::as_str), None);
        self.checker.rust_projected_type(&closed, 0)
    }

    /// Bind the native lifetime slots of a selected impl. A recursive predicate can use only its own retained
    /// regions, since the originating source expression describes the outermost obligation.
    fn region_bindings(&self, template: &[String], subject: &ResolvedType) -> Option<HashMap<String, String>> {
        let regions = if self.visiting.len() == 1 {
            self.value.and_then(|value| self.checker.native_value_regions(value))
        } else {
            None
        };
        let regions = regions.or_else(|| regions_in_native_type(subject).map(std::borrow::Cow::Owned))?;
        if regions.len() != template.len() {
            return None;
        }
        let mut bindings = HashMap::new();
        for (parameter, actual) in template.iter().zip(regions.iter()) {
            if parameter == "'static" && actual != "'static"
                || bindings
                    .get(parameter)
                    .is_some_and(|earlier| earlier != actual || actual == "'_")
            {
                return None;
            }
            bindings.insert(parameter.clone(), actual.clone());
        }
        Some(bindings)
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

    /// A closed standard type cannot contain a downstream-local type that would authorize an additional impl.
    /// A nested source argument can retain the local spelling of an imported native owner.
    fn closed_standard_type(&self, ty: &ResolvedType) -> bool {
        if closed_scalar(ty) {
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
        standard && arguments.iter().all(|argument| self.closed_standard_type(argument))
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

    /// Solve builtin layouts directly and follow rustc's recorded size constituent for a native nominal.
    fn prove_size(&mut self, ty: &ResolvedType, size: RustSizeTrait) -> Option<bool> {
        if size == RustSizeTrait::PointeeSized {
            return Some(true);
        }
        let accepts_dynamic = size == RustSizeTrait::MetaSized;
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
            ResolvedType::RustPath(display) if display == "str" || display.starts_with("dyn ") => {
                return Some(accepts_dynamic);
            }
            ResolvedType::Tuple(items) => {
                let mut unavailable = false;
                for item in items {
                    match self.prove(item, size.path()) {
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
                    Ok(syn::Type::Slice(_)) => return Some(accepts_dynamic),
                    _ => {}
                }
            }
            ResolvedType::Generic(name, _) if name == "[]" => return Some(accepts_dynamic),
            ResolvedType::RustPath(display) if self.checker.rust_array_parts(display).is_some() => return Some(true),
            _ => {}
        }
        // A transparent alias can erase the declaration that records the opaque target's layout.
        if let ResolvedType::RustPath(display) = ty
            && display.contains("::")
            && !display.contains('<')
            && let Some(alias) = self
                .checker
                .known_rust_type_alias_for_path(display)
                .and_then(|lookup| lookup.into_alias())
            && let Some(RustSizeEvidence::Known(sized)) = match size {
                RustSizeTrait::MetaSized => alias.native_meta_sized,
                _ => alias.native_sized,
            }
        {
            return Some(sized);
        }
        let (owner, mut arguments) = self.size_owner(ty)?;
        let record = self.checker.rust_item_metadata_for_complete_type(&owner)?;
        let RustItemKind::Type(info) = &record.kind else {
            return None;
        };
        let evidence = if accepts_dynamic {
            &info.native_meta_sized
        } else {
            &info.native_sized
        };
        match evidence.as_ref()? {
            RustSizeEvidence::Known(sized) => Some(*sized),
            RustSizeEvidence::Requires(display) => {
                if !self.checker.complete_rust_owner_arguments(info, &mut arguments) {
                    return None;
                }
                let bindings = type_param_subst_map(&info.type_params, &arguments);
                let tail = self.instantiate_impl_display(display, &info.type_params, &bindings)?;
                self.prove(&tail, size.path())
            }
        }
    }

    /// Preserve a written alias's declaration and type arguments until its own layout evidence has been read.
    fn size_owner(&self, ty: &ResolvedType) -> Option<(String, Vec<ResolvedType>)> {
        let owner = self.checker.rust_canonical_path_for_receiver_type(ty)?;
        let arguments = self.checker.rust_owner_type_args(ty, &owner).unwrap_or_default();
        Some((owner, arguments))
    }
}

/// Solve a retained clause with the exact native substitutions that made its enclosing impl a candidate.
fn native_predicate_proof(predicate: &RustNativePredicate, bindings: Option<&HashMap<String, String>>) -> Option<bool> {
    if let Some(satisfied) = predicate.satisfied {
        return Some(satisfied);
    }
    match predicate.requirement.as_ref()? {
        RustNativePredicateRequirement::ReferenceOwnership { mutable } => Some(!mutable),
        RustNativePredicateRequirement::RegionOutlives { longer, shorter } => {
            let bindings = bindings?;
            let longer = bindings
                .get(longer)
                .map(String::as_str)
                .or_else(|| (longer == "'static").then_some("'static"))?;
            let shorter = bindings
                .get(shorter)
                .map(String::as_str)
                .or_else(|| (shorter == "'static").then_some("'static"))?;
            (longer == "'static" || longer == shorter && longer != "'_").then_some(true)
        }
    }
}

/// The checked record of a proof's subject, and the names that its implementations can spell it with. A template names
/// the definition as the record's `definition_path` does, whatever public path or alias the subject came through.
#[derive(Clone, Copy)]
struct NativeOwner<'a> {
    info: &'a RustTypeInfo,
    names: [&'a str; 3],
}

/// Whether a type is one of Rust's primitives, which no path names.
fn is_primitive(ty: &ResolvedType) -> bool {
    match ty {
        ResolvedType::Int | ResolvedType::Float | ResolvedType::Numeric(_) | ResolvedType::Bool => true,
        ResolvedType::RustPath(path) => is_primitive_display(path),
        _ => false,
    }
}

/// Whether a Rust display names one of Rust's primitives.
fn is_primitive_display(display: &str) -> bool {
    matches!(
        display,
        "bool"
            | "char"
            | "str"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
            | "f32"
            | "f64"
    )
}

/// Whether a Rust display is the path of one declared type. A binder, a scalar, a reference, a tuple, a slice, a
/// callable, an object and a projection are not.
fn names_nominal(display: &str) -> bool {
    let head = display.split('<').next().unwrap_or(display).trim_end();
    head.contains("::")
        && !display.contains(" as ")
        && head.chars().all(|ch| ch == ':' || ch == '_' || ch.is_alphanumeric())
}

/// The last path segment of the nominal type that a Rust display starts with.
fn nominal_name(display: &str) -> &str {
    let head = display.split('<').next().unwrap_or(display).trim_end();
    head.rsplit("::").next().unwrap_or(head)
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use incan_lang::interop::metadata::RustImplPredicateEvidence;
    use incan_lang::interop::{RustImplTemplate, RustItemMetadata, RustTraitInfo, RustVisibility};

    use super::{RustItemKind, RustTraitBound, TypeChecker};
    use crate::loaf_index::LoafIndex;
    use crate::rust_abi_cache::{NativeFacts, RustAbiCache};

    /// Each level needs the level below twice, so proving a subgoal again at every use would take 2^40 steps.
    #[test]
    fn one_proof_settles_a_shared_subgoal_once() -> Result<(), Box<dyn std::error::Error>> {
        let level = |index: usize| format!("demo::Level{index}");
        let complete = RustImplPredicateEvidence {
            static_types: Vec::new(),
            native_predicates: Vec::new(),
            native_reference: None,
            self_regions: None,
            complete: true,
        };
        let items = (0..=40_usize)
            .map(|index| {
                let below = RustTraitBound {
                    self_type: "u8".into(),
                    path: level(index.saturating_sub(1)),
                    type_arguments: Vec::new(),
                    associated_type_bindings: Vec::new(),
                };
                let implementation = RustImplTemplate {
                    definition: None,
                    predicate_evidence: Some(complete.clone()),
                    path: level(index),
                    mutable_reference: false,
                    self_type: "u8".into(),
                    type_params: Vec::new(),
                    const_params: Vec::new(),
                    type_arguments: Vec::new(),
                    bounds: if index == 0 {
                        Vec::new()
                    } else {
                        vec![below.clone(), below]
                    },
                    associated_type_bindings: Vec::new(),
                };
                let item = RustItemMetadata {
                    canonical_path: level(index),
                    definition_path: None,
                    visibility: RustVisibility::Public,
                    kind: RustItemKind::Trait(RustTraitInfo {
                        implementation_templates_complete: true,
                        is_auto_trait: None,
                        compiler_provided: false,
                        is_in_prelude: false,
                        type_params: Vec::new(),
                        bounds: Vec::new(),
                        items: Vec::new(),
                        implementations: vec![implementation.into()],
                        derive_macro: None,
                    }),
                };
                (level(index), item)
            })
            .collect::<BTreeMap<_, _>>();
        let mut loaves = LoafIndex::default();
        loaves.add_rust_abi_cache(Arc::new(RustAbiCache::from_facts(
            "fixture",
            &NativeFacts::from(items),
        )?));
        let mut checker = TypeChecker::new();
        checker.set_loaves(Arc::new(loaves));
        let subject = checker.native_rust_signature_type("u8", "");
        for index in [0, 1, 40] {
            let proof = checker.native_trait_value_proof(&subject, &level(index), &[], None);
            assert_eq!(proof, Ok(Some(true)), "level {index}");
        }
        Ok(())
    }
}
