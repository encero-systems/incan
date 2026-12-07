//! Shared Send and Sync checking for native callbacks, generic bounds, and static storage.

use std::collections::{HashMap, HashSet};

use incan_lang::interop::{RustItemKind, RustThreadSafety, RustTraitBound, rust_auto_trait, rust_thread_safety_key};
use incan_lang::lang::traits::{self, TraitId};
use incan_lang::lang::types::collections::{self, CollectionTypeId};

use super::{ResolvedType, SymbolKind, TypeChecker, TypeInfo};
use crate::resolved_type_subst::{substitute_resolved_type, type_param_subst_map};
use quote::ToTokens;

type Query = (ResolvedType, &'static str);

/// Completed native queries contain no assumptions about an in-progress recursive proof.
pub(super) type ThreadSafetyAnswers = HashMap<Query, Option<bool>>;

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
        ThreadSafety {
            checker: self,
            visiting: HashSet::new(),
            back_edges: 0,
        }
        .prove(ty, marker)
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
}

/// A coinductive proof of an auto trait. A recursive edge assumes the enclosing obligation succeeds, but a proof
/// that used such an edge may only be memoized once it has discharged the enclosing assumptions.
struct ThreadSafety<'a> {
    checker: &'a TypeChecker,
    visiting: HashSet<Query>,
    back_edges: usize,
}

impl ThreadSafety<'_> {
    /// Memoize native closed obligations. Source names and open types depend on the active declaration and scope.
    fn prove(&mut self, ty: &ResolvedType, marker: &'static str) -> Option<bool> {
        if self.visiting.len() == 128 {
            return None;
        }
        let query = (ty.clone(), marker);
        if let Some(proven) = self.checker.native_queries.thread_safety.borrow().get(&query) {
            return *proven;
        }
        if !self.visiting.insert(query.clone()) {
            self.back_edges += 1;
            return Some(true);
        }
        let previous = self.back_edges;
        let result = self.prove_type(ty, marker);
        self.visiting.remove(&query);
        if (previous == self.back_edges || self.visiting.is_empty()) && self.is_native_closed(ty) {
            self.checker
                .native_queries
                .thread_safety
                .borrow_mut()
                .insert(query, result);
        }
        result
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

    /// Source nominals use their checked fields. Native owners use the independently indexed Rust storage record.
    fn prove_nominal(
        &mut self,
        ty: &ResolvedType,
        name: &str,
        args: &[ResolvedType],
        marker: &'static str,
    ) -> Option<bool> {
        let info = self.checker.lookup_semantic_type_info(name);
        let (parameters, fields): (&[String], Vec<&ResolvedType>) = match info {
            Some(TypeInfo::Class(info)) => (&info.type_params, info.fields.values().map(|field| &field.ty).collect()),
            Some(TypeInfo::Model(info)) => (&info.type_params, info.fields.values().map(|field| &field.ty).collect()),
            Some(TypeInfo::Enum(info)) => (&info.type_params, info.variant_fields.values().flatten().collect()),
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
        let metadata = self.checker.loaves.rust_abi_item(&key)?;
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
        match incan_lang::interop::ancestral_rust_path(&bound.path).as_str() {
            "core::marker::PointeeSized"
            | "core::marker::MetaSized"
            | "std::marker::PointeeSized"
            | "std::marker::MetaSized" => return Some(true),
            "core::marker::Sized" | "std::marker::Sized" => {
                return match subject {
                    ResolvedType::RustPath(path) if path == "str" || path.starts_with("dyn ") => Some(false),
                    ResolvedType::Generic(name, _) if name == "[]" => Some(false),
                    ResolvedType::TypeVar(_) | ResolvedType::Unknown | ResolvedType::CallSiteInfer => None,
                    _ => Some(true),
                };
            }
            _ => {}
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
