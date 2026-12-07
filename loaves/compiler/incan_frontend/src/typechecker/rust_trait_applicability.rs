//! Decide closed Rust trait obligations from the type and trait ABI records already available to the checker.

use std::collections::{HashMap, HashSet};

use incan_lang::interop::{
    RustImplementedTrait, RustItemKind, RustTraitBound, RustTraitInfo, RustTypeInfo, ancestral_rust_display,
};
use incan_lang::lang::types::collections::{self, CollectionTypeId};

use super::TypeChecker;
use super::derive_requirements::DeriveSupport;
use crate::symbols::{ResolvedType, TypeInfo, render_resolved_type_as_rust_arg};

/// A checked trait reference, including its arguments in declaration order.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) struct RustTraitRequirement {
    owner: ResolvedType,
    path: String,
    arguments: Vec<ResolvedType>,
}

/// Applicability of a trait reference in the retained facts.
#[derive(Clone, Debug)]
pub(super) enum RustTraitApplicability {
    /// A matching implementation's retained obligations all hold.
    Applies,
    /// Complete evidence disproves the requirement. The payload identifies the failing bound.
    DoesNotApply(RustTraitRequirement),
    /// The retained facts cannot prove or disprove the requirement.
    Undecided,
}

/// A single root query's obligations, shared across every branch of its implementation predicates.
struct Applicability<'a> {
    checker: &'a TypeChecker,
    active: HashSet<RustTraitRequirement>,
    settled: HashMap<RustTraitRequirement, RustTraitApplicability>,
}

impl TypeChecker {
    /// Decide a concrete Rust trait reference without inventing evidence for unrecorded Rust impl shapes.
    pub(super) fn rust_trait_applicability(
        &self,
        owner: &ResolvedType,
        path: &str,
        arguments: &[ResolvedType],
    ) -> RustTraitApplicability {
        Applicability {
            checker: self,
            active: HashSet::new(),
            settled: HashMap::new(),
        }
        .decide(owner, path.trim_start_matches("::"), arguments)
    }

    /// Spell a failed native requirement as a type and the trait reference it must implement.
    pub(super) fn rust_trait_requirement_display(&self, requirement: &RustTraitRequirement) -> String {
        let trait_name = self.diagnostic_rust_syntax(&requirement.path);
        let arguments = requirement
            .arguments
            .iter()
            .map(|argument| self.diagnostic_type(argument))
            .collect::<Vec<_>>()
            .join(", ");
        let owner = self.diagnostic_type(&requirement.owner);
        if arguments.is_empty() {
            format!("{owner}: rust::{trait_name}")
        } else {
            format!("{owner}: rust::{trait_name}[{arguments}]")
        }
    }

    /// Report a definitively invalid explicit native trait reference at the source call.
    pub(super) fn refuse_rust_trait_call(
        &mut self,
        path: &str,
        native_arguments: &[ResolvedType],
        method_parameters: usize,
        span: crate::ast::Span,
    ) -> bool {
        let Some((owner, arguments)) = native_arguments.split_first() else {
            return false;
        };
        let Some((trait_path, _)) = path.rsplit_once("::") else {
            return false;
        };
        let arguments = &arguments[..arguments.len().saturating_sub(method_parameters)];
        let RustTraitApplicability::DoesNotApply(bound) = self.rust_trait_applicability(owner, trait_path, arguments)
        else {
            return false;
        };
        self.errors.push(
            crate::diagnostics::CompileError::type_error(
                format!(
                    "Type '{}' does not implement Rust trait '{}'",
                    self.diagnostic_type(owner),
                    self.diagnostic_rust_syntax(trait_path)
                ),
                span,
            )
            .with_note(format!(
                "Required bound does not hold: {}",
                self.rust_trait_requirement_display(&bound)
            ))
            .with_hint("Use a receiver type that satisfies the required Rust trait bound"),
        );
        true
    }
}

impl Applicability<'_> {
    /// Share settled sub-obligations and leave recursive or unbounded specialization to rustc.
    fn decide(&mut self, owner: &ResolvedType, path: &str, arguments: &[ResolvedType]) -> RustTraitApplicability {
        if incan_lang::interop::rust_auto_trait(path).is_some()
            || incan_lang::interop::rust_callable_trait(path).is_some()
        {
            return RustTraitApplicability::Undecided;
        }
        let requirement = RustTraitRequirement {
            owner: self
                .checker
                .rusttype_native_target(owner)
                .unwrap_or_else(|| owner.clone()),
            path: self.checker.rust_trait_identity(path),
            arguments: arguments.to_vec(),
        };
        if let Some(answer) = self.settled.get(&requirement) {
            return answer.clone();
        }
        if self.active.len() == 32 || !self.active.insert(requirement.clone()) {
            return RustTraitApplicability::Undecided;
        }
        let answer = self.decide_requirement(&requirement, path);
        self.active.remove(&requirement);
        if !matches!(answer, RustTraitApplicability::Undecided) {
            self.settled.insert(requirement, answer.clone());
        }
        answer
    }

    /// Select the evidence available for this owner. An incomplete surface can never authorize a refusal.
    fn decide_requirement(&mut self, requirement: &RustTraitRequirement, path: &str) -> RustTraitApplicability {
        use RustTraitApplicability::{Applies, DoesNotApply, Undecided};
        let owner = &requirement.owner;
        if !self.decidable_carrier(owner)
            || incan_lang::interop::rust_auto_trait(path).is_some()
            || incan_lang::interop::rust_callable_trait(path).is_some()
        {
            return Undecided;
        }
        if Self::is_layout_requirement(path) {
            return if self.proves_sized(owner, 0) {
                Applies
            } else {
                Undecided
            };
        }
        if let Some(source_answer) = self.source_derive(requirement, path) {
            return source_answer;
        }

        let checker = self.checker;
        let trait_metadata = checker.known_rust_metadata_for_path(path);
        let trait_info = trait_metadata.as_deref().and_then(|item| match &item.kind {
            RustItemKind::Trait(info) => Some(info),
            _ => None,
        });
        // A bare marker's record does not say whether rustc synthesizes implementations for it.
        if trait_info.is_some_and(|info| {
            info.items.is_empty()
                && info.bounds.iter().all(|bound| {
                    Self::is_layout_requirement(&bound.path)
                        || checker.rust_trait_identity(&bound.path) == requirement.path
                })
        }) && TypeChecker::builtin_rust_derive_path(path).is_none()
        {
            return Undecided;
        }
        let Some((owner_path, native)) = self.owner_metadata_input(owner) else {
            return self.match_templates(requirement, path, owner, None, trait_info);
        };
        let owner_metadata = checker.known_rust_metadata_for_path(&owner_path);
        let info = owner_metadata.as_deref().and_then(|item| match &item.kind {
            RustItemKind::Type(info) if info.metadata_completeness.has_trait_impls() => Some(info),
            _ => None,
        });
        let Some(info) = info else {
            return self.match_templates(requirement, path, &native, None, trait_info);
        };
        if info.has_const_params || info.has_lifetime_params {
            return Undecided;
        }
        let closed = checker.rust_closed_owner(&native, info, &owner_path);
        if !info.type_params.is_empty()
            && checker
                .rust_owner_type_args(&closed, &owner_path)
                .is_none_or(|arguments| arguments.len() != info.type_params.len())
        {
            return Undecided;
        }
        self.match_templates(requirement, path, &closed, Some(info), trait_info)
    }

    /// Identify compiler-generated size predicates whose evidence is a retained layout.
    fn is_layout_requirement(path: &str) -> bool {
        let name = path
            .strip_prefix("std::marker::")
            .or_else(|| path.strip_prefix("core::marker::"));
        matches!(name, Some("Sized" | "MetaSized" | "PointeeSized"))
    }

    /// Open carriers, compiler-provided structural impls and const instances have no complete impl record.
    fn decidable_carrier(&self, owner: &ResolvedType) -> bool {
        if self.checker.active_type_param_name(owner).is_some() {
            return false;
        }
        match owner {
            ResolvedType::Ref(_)
            | ResolvedType::RefMut(_)
            | ResolvedType::Tuple(_)
            | ResolvedType::Function(_, _)
            | ResolvedType::Unit
            | ResolvedType::TypeVar(_)
            | ResolvedType::Unknown
            | ResolvedType::CallSiteInfer
            | ResolvedType::SelfType
            | ResolvedType::Trait(_)
            | ResolvedType::TypeToken(_) => false,
            ResolvedType::RustPath(path) => !path.starts_with(['[', '<', '(', '*']) && !path.starts_with("dyn "),
            ResolvedType::Generic(name, _) => name != "[]" && !name.starts_with("dyn "),
            _ => true,
        }
    }

    /// Check the arguments of a nominal for types that can bring in an impl outside its owner's ABI.
    fn has_unrecorded_arguments(&self, carrier: &ResolvedType) -> bool {
        match carrier {
            ResolvedType::Generic(_, arguments) => arguments.iter().any(|arg| self.has_unrecorded_argument(arg)),
            ResolvedType::RustPath(path) => {
                let (_, arguments) = self.checker.rust_path_base_and_args(path);
                arguments.iter().any(|arg| self.has_unrecorded_argument(arg))
            }
            _ => false,
        }
    }

    /// A downstream crate can implement a standard trait for a fundamental wrapper around its own type. Rust also
    /// permits implementations for a trait with a downstream-owned argument. The shipped owner's ABI does not
    /// establish absence in either case. Const-dependent, open and structural carriers also lack that coverage.
    fn has_unrecorded_argument(&self, argument: &ResolvedType) -> bool {
        if !self.decidable_carrier(argument) {
            return true;
        }
        match argument {
            ResolvedType::Named(_) | ResolvedType::RustPath(_) | ResolvedType::Generic(_, _) => {
                self.checker
                    .rust_bound_owner_item_path(argument)
                    .is_none_or(|path| !matches!(path.split("::").next(), Some("std" | "core" | "alloc")))
                    || self.has_unrecorded_arguments(argument)
            }
            _ => false,
        }
    }

    /// Use checked source derive facts only for a native trait that the source derive implements.
    fn source_derive(&self, requirement: &RustTraitRequirement, path: &str) -> Option<RustTraitApplicability> {
        use RustTraitApplicability::{Applies, DoesNotApply, Undecided};
        let derive = TypeChecker::builtin_rust_derive_path(path)?;
        let owner = &requirement.owner;
        let name = match owner {
            ResolvedType::Named(name) | ResolvedType::Generic(name, _) => name,
            _ => return None,
        };
        let adoptions = match self.checker.lookup_semantic_type_info(name)? {
            TypeInfo::Model(info) => &info.traits,
            TypeInfo::Class(info) => &info.traits,
            TypeInfo::Enum(info) => &info.traits,
            _ => return None,
        };
        if !(requirement.arguments.is_empty()
            || matches!(requirement.arguments.as_slice(), [other] if self.checker.rust_trait_carriers_match(owner, other)))
        {
            return None;
        }
        // A handwritten Rust adoption is validated by rustc. An absent source derive cannot disprove it.
        if adoptions.iter().any(|name| {
            name.strip_prefix("::")
                .map(str::to_owned)
                .or_else(|| self.checker.rust_import_path_for_local_name(name))
                .is_some_and(|path| self.checker.rust_trait_identity(&path) == requirement.path)
        }) {
            return Some(Undecided);
        }
        Some(match self.checker.derive_support(owner, derive) {
            DeriveSupport::Supported => Applies,
            DeriveSupport::Missing(failed) => DoesNotApply(RustTraitRequirement {
                owner: failed,
                ..requirement.clone()
            }),
            DeriveSupport::Unknown => Undecided,
        })
    }

    /// Locate the same Rust carrier used in native signatures, including source-owned buffers and collections.
    fn owner_metadata_input(&self, owner: &ResolvedType) -> Option<(String, ResolvedType)> {
        let source_collection = match owner {
            ResolvedType::Generic(name, _) => {
                matches!(
                    collections::from_str(name),
                    Some(
                        CollectionTypeId::List
                            | CollectionTypeId::Dict
                            | CollectionTypeId::Set
                            | CollectionTypeId::Option
                            | CollectionTypeId::Result
                    )
                ) && !matches!(
                    self.checker.lookup_semantic_type_info(name),
                    Some(TypeInfo::Model(_) | TypeInfo::Class(_) | TypeInfo::Enum(_) | TypeInfo::Newtype(_))
                )
            }
            _ => false,
        };
        let native = if source_collection || matches!(owner, ResolvedType::Str | ResolvedType::Bytes) {
            ResolvedType::RustPath(ancestral_rust_display(&render_resolved_type_as_rust_arg(owner)))
        } else {
            owner.clone()
        };
        let path = self.checker.rust_bound_owner_item_path(&native)?;
        Some((path, native))
    }

    /// Size predicates on generic impls can be proved by the closed carrier's layout. An unsized tail or a shape
    /// without layout evidence is left to rustc.
    fn proves_sized(&self, owner: &ResolvedType, depth: usize) -> bool {
        if depth == 32 {
            return false;
        }
        match owner {
            ResolvedType::Int
            | ResolvedType::Float
            | ResolvedType::Bool
            | ResolvedType::Str
            | ResolvedType::Bytes
            | ResolvedType::Numeric(_)
            | ResolvedType::Ref(_)
            | ResolvedType::RefMut(_) => {
                return true;
            }
            ResolvedType::RustPath(path) if path.starts_with("*const ") || path.starts_with("*mut ") => return true,
            ResolvedType::Named(name) | ResolvedType::Generic(name, _)
                if matches!(
                    self.checker.lookup_semantic_type_info(name),
                    Some(TypeInfo::Model(_) | TypeInfo::Class(_) | TypeInfo::Enum(_))
                ) =>
            {
                return true;
            }
            _ => {}
        }
        let checker = self.checker;
        let Some((path, native)) = self.owner_metadata_input(owner) else {
            return false;
        };
        let Some(metadata) = checker.known_rust_metadata_for_path(&path) else {
            return false;
        };
        let RustItemKind::Type(info) = &metadata.kind else {
            return false;
        };
        if !info.metadata_completeness.is_complete() || info.has_const_params || info.has_lifetime_params {
            return false;
        }
        let Some(mut arguments) = checker.rust_owner_type_args(&native, &path) else {
            return false;
        };
        if !checker.complete_rust_owner_arguments(info, &mut arguments) {
            return false;
        }
        let bindings = info.type_params.iter().cloned().zip(arguments).collect();
        let tail = info
            .alias_target
            .as_deref()
            .or_else(|| info.fields.last().map(|field| field.type_display.as_str()));
        tail.is_none_or(|tail| {
            let template = checker.native_rust_signature_type(tail, &path);
            let field = checker.instantiate_rust_signature_type(&template, &info.type_params, &bindings);
            self.proves_sized(&field, depth + 1)
        })
    }

    /// Try owner and trait templates. A viable unknown candidate outranks a refusal, while a proof wins outright.
    fn match_templates(
        &mut self,
        requirement: &RustTraitRequirement,
        written_path: &str,
        owner: &ResolvedType,
        owner_info: Option<&RustTypeInfo>,
        trait_info: Option<&RustTraitInfo>,
    ) -> RustTraitApplicability {
        use RustTraitApplicability::{Applies, DoesNotApply, Undecided};
        let checker = self.checker;
        // Standard derive traits have no erased const arguments. Other trait ABIs can omit auto, compiler-provided
        // or const-generic implementations, including a const binder on the trait itself.
        let complete = owner_info.is_some()
            && trait_info.map_or(requirement.arguments.is_empty(), |info| {
                requirement.arguments.len() == info.type_params.len()
            })
            && TypeChecker::builtin_rust_derive_path(&requirement.path).is_some();
        let leaf = requirement.path.rsplit("::").next();
        let on_owner = owner_info
            .into_iter()
            .flat_map(|info| &info.implemented_traits)
            .filter(|implementation| {
                implementation.path == written_path
                    || implementation.path == requirement.path
                    || (implementation.path.rsplit("::").next() == leaf
                        && checker.rust_trait_identity(&implementation.path) == requirement.path)
            });
        let on_trait = trait_info
            .filter(|_| !complete)
            .into_iter()
            .flat_map(|info| &info.implementations);
        let mut failure = None;
        let mut unknown = false;
        for implementation in on_owner.chain(on_trait) {
            let Some(answer) = self.match_implementation(implementation, owner, &requirement.arguments) else {
                continue;
            };
            match answer {
                Applies => return Applies,
                Undecided => unknown = true,
                DoesNotApply(bound) => {
                    failure.get_or_insert(bound);
                }
            }
        }
        if unknown
            || !complete
            || self.has_unrecorded_arguments(owner)
            || requirement
                .arguments
                .iter()
                .any(|arg| self.has_unrecorded_argument(arg))
        {
            Undecided
        } else {
            DoesNotApply(failure.unwrap_or_else(|| requirement.clone()))
        }
    }

    /// Close Self and trait arguments with one substitution before examining any of the implementation's bounds.
    fn match_implementation(
        &mut self,
        implementation: &RustImplementedTrait,
        owner: &ResolvedType,
        arguments: &[ResolvedType],
    ) -> Option<RustTraitApplicability> {
        let checker = self.checker;
        if implementation.type_arguments.len() != arguments.len() {
            return None;
        }
        let mut bindings = checker.rust_impl_self_bindings(implementation, owner)?;
        for (template, actual) in implementation.type_arguments.iter().zip(arguments) {
            let template = checker.native_rust_signature_type(template, "");
            let template = checker.rust_inference_type(&template, &implementation.type_params);
            checker.infer_type_param_bindings(&template, actual, &mut bindings);
            let closed = crate::resolved_type_subst::substitute_resolved_type(&template, &bindings);
            if !checker.rust_trait_carriers_match(&closed, actual) {
                return None;
            }
        }
        let mut undecided = implementation
            .type_params
            .iter()
            .any(|name| !bindings.contains_key(name));
        for bound in &implementation.bounds {
            match self.decide_bound(bound, &implementation.type_params, &bindings) {
                RustTraitApplicability::Applies => {}
                RustTraitApplicability::Undecided => undecided = true,
                failure @ RustTraitApplicability::DoesNotApply(_) => return Some(failure),
            }
        }
        Some(if undecided {
            RustTraitApplicability::Undecided
        } else {
            RustTraitApplicability::Applies
        })
    }

    /// Substitute the exact Self and arguments of a retained predicate. Associated equalities require evidence
    /// beyond this trait-existence query, but a disproved trait also disproves its refinement.
    fn decide_bound(
        &mut self,
        bound: &RustTraitBound,
        parameters: &[String],
        bindings: &HashMap<String, ResolvedType>,
    ) -> RustTraitApplicability {
        let close = |display: &str| {
            let template = self.checker.native_rust_signature_type(display, "");
            self.checker
                .instantiate_rust_signature_type(&template, parameters, bindings)
        };
        let owner = close(&bound.self_type);
        let arguments = bound
            .type_arguments
            .iter()
            .map(|argument| close(argument))
            .collect::<Vec<_>>();
        match self.decide(&owner, &bound.path, &arguments) {
            RustTraitApplicability::Applies if !bound.associated_type_bindings.is_empty() => {
                RustTraitApplicability::Undecided
            }
            answer => answer,
        }
    }
}
