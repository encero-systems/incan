//! Shared Send and Sync checking for native callbacks, generic bounds, and static storage.

use std::collections::{HashMap, HashSet};

use incan_lang::interop::capabilities::{RustSizeTrait, rust_size_trait};
use incan_lang::interop::{RustItemKind, RustThreadSafety, RustTraitBound, rust_auto_trait, rust_thread_safety_key};
use incan_lang::lang::traits::{self, TraitId};
use incan_lang::lang::types::collections::{self, CollectionTypeId};

use super::{ResolvedType, SymbolKind, TypeChecker, TypeInfo, rust_record_reads::RustReadMemo};
use crate::resolved_type_subst::{substitute_resolved_type, type_param_subst_map};
use quote::ToTokens;

#[cfg(test)]
mod determinism;

type Query = (ResolvedType, &'static str);

/// Completed native queries contain no assumptions about an in-progress recursive proof.
pub(super) type ThreadSafetyAnswers = HashMap<Query, RustReadMemo<Option<bool>>>;

impl TypeChecker {
    /// Resolve a source bound to a native marker without conflating a user-defined Send or Sync with Rust's trait.
    pub(super) fn native_thread_marker(&self, name: &str) -> Option<&'static str> {
        if let Some(marker) = rust_auto_trait(name.trim_start_matches("::").trim_start_matches("rust::")) {
            return Some(marker);
        }
        if let Some(path) = self.import_binding_path(name)
            && let Some((marker, module)) = path.split_last()
            && incan_lang::lang::stdlib::is_typechecker_only_stdlib(module)
        {
            return rust_auto_trait(&format!("core::marker::{marker}"));
        }
        if let Some(symbol) = self.lookup_symbol(name) {
            return match &symbol.kind {
                SymbolKind::RustItem(info) => rust_auto_trait(&info.path),
                _ => None,
            };
        }
        rust_auto_trait(&format!("core::marker::{name}"))
    }

    /// Answer one marker obligation. An unavailable or unsupported record leaves the obligation unresolved.
    pub(super) fn native_thread_safety(&self, ty: &ResolvedType, marker: &'static str) -> Option<bool> {
        ThreadSafety::new(self).prove(ty, marker)
    }

    /// Distinguish an unavailable storage record from an open or unsupported obligation.
    pub(super) fn native_thread_safety_evidence(
        &self,
        ty: &ResolvedType,
        marker: &'static str,
    ) -> (Option<bool>, bool) {
        ThreadSafety::new(self).proof(ty, marker, true)
    }

    /// Reuse an admitted Rusttype proof when its alias has crossed a source-module boundary or its carrier was
    /// projected by a Rust impl. The declaration checker already proved the exact native backing type.
    fn has_forwarded_thread_safety(&self, ty: &ResolvedType, marker: &'static str) -> bool {
        self.type_info
            .rust
            .rusttype_forwarded_trait_adoptions
            .iter()
            .any(|(name, trait_name)| {
                self.native_thread_marker(trait_name) == Some(marker)
                    && self
                        .rusttype_native_target(&ResolvedType::Named(name.clone()))
                        .is_some_and(|target| self.rust_trait_carriers_match(&target, ty))
            })
    }

    /// Prove a fixed-array trait bound only from an exact matching retained impl and its closed predicates.
    pub(super) fn native_array_trait_evidence(&self, ty: &ResolvedType, path: &str) -> Option<bool> {
        let ResolvedType::RustPath(display) = ty else {
            return None;
        };
        if !display.starts_with('[') || !matches!(syn::parse_str(display), Ok(syn::Type::Array(_))) {
            return None;
        }
        ThreadSafety::new(self).prove_array_impl(ty, path)
    }
}

/// A coinductive proof of an auto trait. A recursive edge assumes the enclosing obligation succeeds, but a proof
/// that used such an edge may only be memoized once it has discharged the enclosing assumptions.
struct ThreadSafety<'a> {
    checker: &'a TypeChecker,
    visiting: HashSet<Query>,
    back_edges: usize,
}

impl<'a> ThreadSafety<'a> {
    /// Begin a proof with no recursive assumptions.
    fn new(checker: &'a TypeChecker) -> Self {
        Self {
            checker,
            visiting: HashSet::new(),
            back_edges: 0,
        }
    }

    /// Answer a dependent proof using its retained observations.
    fn prove(&mut self, ty: &ResolvedType, marker: &'static str) -> Option<bool> {
        self.proof(ty, marker, false).0
    }

    /// Memoize native closed obligations. Source names and open types depend on the active declaration and scope.
    fn proof(&mut self, ty: &ResolvedType, marker: &'static str, report_missing: bool) -> (Option<bool>, bool) {
        if self.visiting.len() == 128 {
            return (None, false);
        }
        let query = (ty.clone(), marker);
        if let Some(proven) = self.checker.native_queries.thread_safety.borrow().get(&query) {
            let result = proven.read(self.checker);
            return (
                result,
                report_missing && result.is_none() && proven.lacks_thread_safety_record(),
            );
        }
        if !self.visiting.insert(query.clone()) {
            self.back_edges += 1;
            return (Some(true), false);
        }
        let previous = self.back_edges;
        let ((result, reusable), memo) = RustReadMemo::capture(self.checker, || {
            let result = self.prove_type(ty, marker);
            self.visiting.remove(&query);
            let reusable = (previous == self.back_edges || self.visiting.is_empty()) && self.is_native_closed(ty);
            (result, reusable)
        });
        let missing = report_missing && result.is_none() && memo.lacks_thread_safety_record();
        if reusable && memo.admitted() {
            self.checker
                .native_queries
                .thread_safety
                .borrow_mut()
                .insert(query, memo.map(|(result, _)| result));
        }
        (result, missing)
    }

    /// Only invocation-stable native identities can be reused across source scopes.
    fn is_native_closed(&self, ty: &ResolvedType) -> bool {
        match ty {
            ResolvedType::Named(_)
            | ResolvedType::TypeVar(_)
            | ResolvedType::SelfType
            | ResolvedType::Unknown
            | ResolvedType::CallSiteInfer => false,
            ResolvedType::RustPath(path) => {
                if path.starts_with(['[', '*']) || path.contains("fn(") || path.contains("fn (") {
                    return match syn::parse_str::<syn::Type>(path) {
                        Ok(syn::Type::Ptr(_) | syn::Type::BareFn(_)) => true,
                        Ok(syn::Type::Array(array)) => self.is_native_closed(
                            &self
                                .checker
                                .native_rust_signature_type(&array.elem.to_token_stream().to_string(), ""),
                        ),
                        _ => false,
                    };
                }
                matches!(path.as_str(), "str" | "char") || (path.contains("::") && !path.contains(['<', '[', '(', ' ']))
            }
            ResolvedType::Generic(path, args) => {
                (path == "[]" || path.contains("::") || collections::from_str(path).is_some())
                    && !path.starts_with("dyn ")
                    && args.iter().all(|arg| self.is_native_closed(arg))
            }
            ResolvedType::Tuple(items) => items.iter().all(|item| self.is_native_closed(item)),
            ResolvedType::Ref(item)
            | ResolvedType::RefMut(item)
            | ResolvedType::FrozenList(item)
            | ResolvedType::FrozenSet(item) => self.is_native_closed(item),
            ResolvedType::FrozenDict(key, value) => self.is_native_closed(key) && self.is_native_closed(value),
            ResolvedType::Never
            | ResolvedType::Int
            | ResolvedType::Float
            | ResolvedType::Bool
            | ResolvedType::Numeric(_)
            | ResolvedType::Unit
            | ResolvedType::Str
            | ResolvedType::Bytes
            | ResolvedType::FrozenStr
            | ResolvedType::FrozenBytes
            | ResolvedType::Function(_, _)
            | ResolvedType::TypeToken(_) => true,
            _ => false,
        }
    }

    /// Apply Rust's rules for built-in carriers and recurse into the storage of source and Rust nominals.
    fn prove_type(&mut self, ty: &ResolvedType, marker: &'static str) -> Option<bool> {
        if self.checker.has_forwarded_thread_safety(ty, marker) {
            return Some(true);
        }
        if let Some(parameter) = self.checker.active_type_param_name(ty) {
            return self.checker.innermost_type_param_bounds(parameter).and_then(|bounds| {
                bounds
                    .iter()
                    .any(|bound| self.checker.native_thread_marker(&bound.name) == Some(marker))
                    .then_some(true)
            });
        }
        match ty {
            ResolvedType::Never
            | ResolvedType::Int
            | ResolvedType::Float
            | ResolvedType::Bool
            | ResolvedType::Numeric(_)
            | ResolvedType::Unit
            | ResolvedType::Str
            | ResolvedType::Bytes
            | ResolvedType::FrozenStr
            | ResolvedType::FrozenBytes
            | ResolvedType::Function(_, _)
            | ResolvedType::TypeToken(_) => Some(true),
            ResolvedType::Tuple(items) => all(items.iter().map(|item| self.prove(item, marker))),
            ResolvedType::FrozenList(item) | ResolvedType::FrozenSet(item) | ResolvedType::RefMut(item) => {
                self.prove(item, marker)
            }
            ResolvedType::Ref(item) => self.prove(item, "Sync"),
            ResolvedType::FrozenDict(key, value) => all([self.prove(key, marker), self.prove(value, marker)]),
            ResolvedType::Generic(name, _) if name.starts_with("dyn ") => self.prove_object(name, marker),
            ResolvedType::Generic(name, args) => match collections::from_str(name) {
                Some(CollectionTypeId::Generator) => Some(false),
                Some(_) => all(args.iter().map(|item| self.prove(item, marker))),
                None if name == "[]" => all(args.iter().map(|item| self.prove(item, marker))),
                None => self.prove_nominal(ty, name, args, marker),
            },
            ResolvedType::Named(name) => self.prove_nominal(ty, name, &[], marker),
            ResolvedType::RustPath(path) => self.prove_native_path(path, marker),
            _ => None,
        }
    }

    /// Native references, pointers and arrays sometimes arrive as intact Rust displays. Descend into array elements
    /// independently of length. Function pointers own no input or result, and raw pointers carry neither marker.
    fn prove_native_path(&mut self, path: &str, marker: &'static str) -> Option<bool> {
        if matches!(path, "str" | "char") {
            return Some(true);
        }
        if path.starts_with(['[', '*', '&', '(']) || path.contains("fn(") || path.contains("fn (") {
            if let Ok(ty) = syn::parse_str::<syn::Type>(path) {
                match ty {
                    syn::Type::Ptr(_) => return Some(false),
                    syn::Type::BareFn(_) => return Some(true),
                    syn::Type::Array(array) => {
                        return self.prove_display(&array.elem.to_token_stream().to_string(), marker);
                    }
                    _ => {}
                }
            }
        }
        if path.starts_with("dyn ") {
            return self.prove_object(path, marker);
        }
        if !path.contains("::") && self.checker.lookup_semantic_type_info(path).is_some() {
            return self.prove(&ResolvedType::Named(path.to_owned()), marker);
        }
        let native = self.checker.native_rust_signature_type(path, "");
        if native != ResolvedType::RustPath(path.to_owned()) {
            return self.prove(&native, marker);
        }
        self.prove_rust_owner(&native, marker)
    }

    /// A Rust trait object carries an explicit marker or inherits it from its principal trait's supertraits.
    fn prove_object(&self, display: &str, marker: &'static str) -> Option<bool> {
        let syn::Type::TraitObject(object) = syn::parse_str(display).ok()? else {
            return None;
        };
        let mut pending = object
            .bounds
            .into_iter()
            .filter_map(|bound| {
                let syn::TypeParamBound::Trait(mut bound) = bound else {
                    return None;
                };
                bound.path.segments.last_mut()?.arguments = syn::PathArguments::None;
                Some(bound.path.to_token_stream().to_string().replace(' ', ""))
            })
            .collect::<Vec<_>>();
        let mut visited = HashSet::new();
        let mut missing = false;
        while let Some(path) = pending.pop() {
            if rust_auto_trait(&path).or_else(|| self.checker.native_thread_marker(&path)) == Some(marker) {
                return Some(true);
            }
            if !visited.insert(path.clone()) {
                continue;
            }
            let Some(metadata) = self.checker.rust_item_metadata_for_path(&path) else {
                missing = true;
                continue;
            };
            if let RustItemKind::Trait(info) = &metadata.kind {
                pending.extend(
                    info.bounds
                        .iter()
                        .filter(|bound| bound.self_type == "Self")
                        .map(|bound| bound.path.clone()),
                );
            }
        }
        if missing { None } else { Some(false) }
    }

    /// Evaluate a field or bound after substituting its declaration's type parameters.
    fn prove_display(&mut self, display: &str, marker: &'static str) -> Option<bool> {
        let ty = self.checker.native_rust_signature_type(display, "");
        self.prove(&ty, marker)
    }

    /// Visit source fields and variants in declaration order. A rejecting component ends the proof, so its native
    /// observations must not depend on hash-table iteration. Native owners use their indexed Rust storage record.
    fn prove_nominal(
        &mut self,
        ty: &ResolvedType,
        name: &str,
        args: &[ResolvedType],
        marker: &'static str,
    ) -> Option<bool> {
        let info = self.checker.lookup_semantic_type_info(name);
        let (parameters, fields): (&[String], Vec<&ResolvedType>) = match info {
            Some(TypeInfo::Class(info)) => (
                &info.type_params,
                info.field_order
                    .iter()
                    .filter_map(|name| info.fields.get(name))
                    .map(|field| &field.ty)
                    .collect(),
            ),
            Some(TypeInfo::Model(info)) => (
                &info.type_params,
                info.field_order
                    .iter()
                    .filter_map(|name| info.fields.get(name))
                    .map(|field| &field.ty)
                    .collect(),
            ),
            Some(TypeInfo::Enum(info)) => (
                &info.type_params,
                info.variants
                    .iter()
                    .filter_map(|name| info.variant_fields.get(name))
                    .flatten()
                    .collect(),
            ),
            Some(TypeInfo::Newtype(info)) if !info.is_rusttype => (&info.type_params, vec![&info.underlying]),
            Some(TypeInfo::Newtype(info))
                if info
                    .trait_adoptions
                    .iter()
                    .any(|bound| self.checker.native_thread_marker(&bound.name) == Some(marker)) =>
            {
                return Some(true);
            }
            _ => {
                return match traits::from_qualified_str(name) {
                    Some(TraitId::Iterator) => Some(false),
                    Some(TraitId::Awaitable) => Some(marker == "Send"),
                    _ => self.prove_rust_owner(ty, marker),
                };
            }
        };
        let bindings = type_param_subst_map(parameters, args);
        all(fields.into_iter().map(|field| {
            let field = substitute_resolved_type(field, &bindings);
            self.prove(&field, marker)
        }))
    }

    /// Find a native owner's independent storage record, using the retained definition behind public reexports.
    fn prove_rust_owner(&mut self, ty: &ResolvedType, marker: &'static str) -> Option<bool> {
        if let Some(target) = self.checker.rusttype_native_target(ty) {
            return self.prove(&target, marker);
        }
        // Keep checker-owned arguments intact when they are already structured. The identity lookup may render
        // them into Rust display text to discover the definition and defaults.
        let (base, definition, recovered, _) = self.checker.rust_identity_for_type(ty)?;
        let arguments = match ty {
            ResolvedType::Generic(_, args) => args,
            _ => &recovered,
        };
        let key = rust_thread_safety_key(definition.as_deref().unwrap_or(&base));
        let metadata = self.checker.lookup_rust_item_metadata_for_path(&key)?;
        let RustItemKind::ThreadSafety(evidence) = &metadata.kind else {
            return None;
        };
        self.checker
            .native_queries
            .rust_metadata_queries
            .borrow_mut()
            .insert(key);
        self.prove_record(ty, arguments, evidence, marker)
    }

    /// An explicit impl for this Self template controls the answer. Where its bounds fail, structural inference
    /// cannot grant the marker instead. With no matching explicit Self template, every stored part must qualify.
    fn prove_record(
        &mut self,
        owner: &ResolvedType,
        arguments: &[ResolvedType],
        evidence: &RustThreadSafety,
        marker: &'static str,
    ) -> Option<bool> {
        let mut explicit = false;
        let mut unresolved = false;
        for implementation in &evidence.implementations {
            let template = &implementation.template;
            if rust_auto_trait(&template.path) != Some(marker) {
                continue;
            }
            let Some(bindings) = self.checker.rust_impl_self_bindings(template, owner) else {
                continue;
            };
            explicit = true;
            if !implementation.complete {
                unresolved = true;
                continue;
            }
            let applies = all(template.bounds.iter().map(|bound| {
                let subject = self.checker.native_rust_signature_type(&bound.self_type, "");
                let subject = self.checker.rust_inference_type(&subject, &template.type_params);
                let subject = substitute_resolved_type(&subject, &bindings);
                self.prove_predicate(&subject, bound)
            }));
            match applies {
                Some(true) => return Some(!implementation.negative),
                None => unresolved = true,
                Some(false) => {}
            }
        }
        if explicit {
            return if unresolved { None } else { Some(false) };
        }
        let Some(parts) = &evidence.parts else {
            return Some(false);
        };
        let mut bindings = type_param_subst_map(&evidence.type_params, arguments);
        for (parameter, default) in evidence.type_params.iter().zip(&evidence.type_param_defaults) {
            if let Some(default) = default {
                bindings
                    .entry(parameter.clone())
                    .or_insert_with(|| self.checker.native_rust_signature_type(default, ""));
            }
        }
        all(parts.iter().map(|part| {
            if let Some(argument) = bindings.get(part) {
                return self.prove(argument, marker);
            }
            let ty = self.checker.native_rust_signature_type(part, "");
            let ty = self.checker.rust_inference_type(&ty, &evidence.type_params);
            let ty = substitute_resolved_type(&ty, &bindings);
            if let ResolvedType::RustPath(path) = &ty
                && path.starts_with('[')
            {
                let displays: HashMap<_, _> = bindings
                    .iter()
                    .map(|(name, ty)| (name.as_str(), super::render_resolved_type_as_rust_arg(ty)))
                    .collect();
                let display =
                    TypeChecker::substitute_rust_binders(path, |name| displays.get(name).map(String::as_str), None);
                return self.prove_display(&display, marker);
            }
            self.prove(&ty, marker)
        }))
    }

    /// Solve an explicit impl's marker predicates by the same relation; ordinary marker supertraits use their
    /// retained Rust impls. Unrepresented predicate forms remain unresolved.
    fn prove_predicate(&mut self, subject: &ResolvedType, bound: &RustTraitBound) -> Option<bool> {
        if let Some(marker) = rust_auto_trait(&bound.path) {
            return self.prove(subject, marker);
        }
        if !bound.type_arguments.is_empty() || !bound.associated_type_bindings.is_empty() {
            return None;
        }
        if let Some(size) = rust_size_trait(&bound.path) {
            return Self::recorded_impl_size_predicate(subject, size);
        }
        let metadata = self.checker.rust_item_metadata_for_path(&bound.path)?;
        let RustItemKind::Trait(info) = &metadata.kind else {
            return None;
        };
        info.implementations
            .iter()
            .any(|candidate| {
                candidate.is_unconditional() && self.checker.rust_impl_self_bindings(candidate, subject).is_some()
            })
            .then_some(true)
    }

    /// Interpret compiler-provided size markers in a retained auto-trait impl. Its instantiated Self can contain
    /// source carriers that do not have a Rust declaration row, such as a source list behind a native Mutex.
    /// The checked carrier distinguishes open and unsized shapes here. Rustc validates the resulting native impl.
    fn recorded_impl_size_predicate(subject: &ResolvedType, size: RustSizeTrait) -> Option<bool> {
        match size {
            RustSizeTrait::PointeeSized | RustSizeTrait::MetaSized => Some(true),
            RustSizeTrait::Sized => match subject {
                ResolvedType::RustPath(path) if path == "str" || path.starts_with("dyn ") => Some(false),
                ResolvedType::Generic(name, _) if name == "[]" => Some(false),
                ResolvedType::TypeVar(_) | ResolvedType::Unknown | ResolvedType::CallSiteInfer => None,
                _ => Some(true),
            },
        }
    }

    /// Array implementations share the Rust impl Self relation, including const inference. Inspect their ordinary
    /// bounds only after that relation has bound the length and element.
    fn prove_array_impl(&mut self, ty: &ResolvedType, path: &str) -> Option<bool> {
        let metadata = self.checker.rust_item_metadata_for_path(path)?;
        let RustItemKind::Trait(info) = &metadata.kind else {
            return None;
        };
        let mut answer = None;
        for implementation in &info.implementations {
            if implementation.const_params.is_empty() {
                continue;
            }
            let Some(bindings) = self.checker.rust_impl_self_bindings(implementation, ty) else {
                continue;
            };
            let predicates = all(implementation.bounds.iter().map(|predicate| {
                let subject = self.checker.native_rust_signature_type(&predicate.self_type, "");
                let subject = self.checker.rust_inference_type(&subject, &implementation.type_params);
                self.prove_predicate(&substitute_resolved_type(&subject, &bindings), predicate)
            }));
            if predicates == Some(true) {
                return predicates;
            }
            if predicates == Some(false) {
                answer = predicates;
            }
        }
        answer
    }
}

/// A conjunction is false when any component fails, including when another component lacks evidence.
fn all(answers: impl IntoIterator<Item = Option<bool>>) -> Option<bool> {
    let mut result = Some(true);
    for answer in answers {
        match answer {
            Some(false) => return Some(false),
            None => result = None,
            Some(true) => {}
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use incan_lang::interop::{RustImplTemplate, RustItemMetadata, RustTraitInfo, RustVisibility};

    use super::{ResolvedType, RustItemKind, RustTraitBound, TypeChecker};
    use crate::loaf_index::LoafIndex;
    use crate::rust_abi_cache::{NativeFacts, RustAbiCache};

    /// A fixed array's recorded Clone implementation binds both its length and its element obligation.
    #[test]
    fn fixed_array_clone_uses_its_recorded_const_impl() -> Result<(), Box<dyn std::error::Error>> {
        let path = "core::clone::Clone";
        let implementations = vec![
            RustImplTemplate {
                definition: None,
                predicate_evidence: None,
                path: path.into(),
                mutable_reference: false,
                self_type: "[T; N]".into(),
                type_params: vec!["T".into()],
                const_params: vec!["N".into()],
                type_arguments: Vec::new(),
                bounds: vec![RustTraitBound {
                    self_type: "T".into(),
                    path: path.into(),
                    type_arguments: Vec::new(),
                    associated_type_bindings: Vec::new(),
                }],
                associated_type_bindings: Vec::new(),
            }
            .into(),
            RustImplTemplate {
                definition: None,
                predicate_evidence: None,
                path: path.into(),
                mutable_reference: false,
                self_type: "u8".into(),
                type_params: Vec::new(),
                const_params: Vec::new(),
                type_arguments: Vec::new(),
                bounds: Vec::new(),
                associated_type_bindings: Vec::new(),
            }
            .into(),
        ];
        let item = RustItemMetadata {
            canonical_path: path.into(),
            definition_path: None,
            visibility: RustVisibility::Public,
            kind: RustItemKind::Trait(RustTraitInfo {
                implementation_templates_complete: false,
                is_auto_trait: None,
                compiler_provided: false,
                is_in_prelude: true,
                type_params: Vec::new(),
                bounds: Vec::new(),
                items: Vec::new(),
                implementations,
                derive_macro: None,
            }),
        };
        let mut loaves = LoafIndex::default();
        loaves.add_rust_abi_cache(Arc::new(RustAbiCache::from_facts(
            "fixture",
            &NativeFacts::from(BTreeMap::from([(path.into(), item)])),
        )?));
        let mut checker = TypeChecker::new();
        checker.set_loaves(Arc::new(loaves));
        assert_eq!(
            checker.native_array_trait_evidence(&ResolvedType::RustPath("[u8; 4]".into()), path),
            Some(true),
        );
        assert_eq!(
            checker.native_array_trait_evidence(&ResolvedType::RustPath("[u8; N]".into()), path),
            None,
        );
        assert_eq!(
            checker.native_array_trait_evidence(&ResolvedType::RustPath("[i16; 4]".into()), path),
            None,
        );
        Ok(())
    }
}
