//! Trait abstract-member obligations, default overrides, and cross-trait method collisions.

use incan_lang::lang::surface::methods::clone_methods::{self, CloneMethodId};

use super::{
    FieldDecl, HashMap, HashSet, MemberBindingSurface, MethodDecl, MethodInfo, MethodPartialDecl, PropertyInfo,
    ResolvedTraitAdoption, ResolvedType, Span, Spanned, TraitId, TraitInfo, TraitMethodEntry, TypeChecker, TypeInfo,
    builtin_traits, errors, method_infos_identical, property_infos_identical, substitute_method_info,
    substitute_property_info, type_param_subst_map,
};

impl TypeChecker {
    /// Group abstract (`...`) methods required by `trait_name` and its transitive supertraits by method name.
    ///
    /// Each group lists `(declaring_trait, signature)` after supertrait shadowing so diamonds can be merged or rejected
    /// consistently with [`Self::enforce_trait_abstract_methods`].
    pub(super) fn grouped_trait_abstract_method_obligations(
        &self,
        trait_name: &str,
        explicit_root: Option<(&TraitInfo, &[ResolvedType])>,
    ) -> HashMap<String, Vec<(String, MethodInfo)>> {
        let raw = if let Some((trait_info, trait_args)) = explicit_root {
            let mut entries = Vec::new();
            let mut seen = HashSet::new();
            self.collect_instantiated_trait_method_entries(
                trait_name,
                trait_info,
                trait_args,
                None,
                &mut seen,
                &mut entries,
            );
            entries
                .into_iter()
                .map(|entry| (entry.method_name, entry.origin_trait, entry.info))
                .collect()
        } else {
            let mut entries = Vec::new();
            if let Some(root) = self.lookup_semantic_trait_info(trait_name) {
                for (method, info) in &root.methods {
                    entries.push((method.clone(), trait_name.to_string(), info.clone()));
                }
            }
            for (supertrait_name, supertrait_args) in self.semantic_supertrait_closure(trait_name) {
                let Some(supertrait_info) = self.lookup_semantic_trait_info(supertrait_name.as_str()) else {
                    continue;
                };
                let subst = type_param_subst_map(&supertrait_info.type_params, &supertrait_args);
                for (method, info) in &supertrait_info.methods {
                    entries.push((
                        method.clone(),
                        supertrait_name.clone(),
                        substitute_method_info(info, &subst),
                    ));
                }
            }
            entries
        };
        let mut map: HashMap<String, Vec<(String, MethodInfo)>> = HashMap::new();
        for (method, origin, info) in raw {
            map.entry(method).or_default().push((origin, info));
        }
        let mut out = HashMap::new();
        for (m, entries) in map {
            let filtered = self
                .filter_supertrait_dominated_entries(entries)
                .into_iter()
                .filter(|(_, info)| !info.has_body)
                .collect::<Vec<_>>();
            if !filtered.is_empty() {
                out.insert(m, filtered);
            }
        }
        out
    }

    /// Group abstract (`...`) properties required by `trait_name` and its transitive supertraits.
    pub(super) fn grouped_trait_abstract_property_obligations(
        &self,
        trait_name: &str,
        explicit_root: Option<(&TraitInfo, &[ResolvedType])>,
    ) -> HashMap<String, Vec<(String, PropertyInfo)>> {
        let raw = if let Some((trait_info, trait_args)) = explicit_root {
            let mut out = Vec::new();
            let mut seen = HashSet::new();
            self.collect_instantiated_trait_abstract_property_entries(
                trait_name, trait_info, trait_args, &mut seen, &mut out,
            );
            out
        } else {
            let mut out = Vec::new();
            if let Some(root) = self.lookup_semantic_trait_info(trait_name) {
                for (p, info) in &root.properties {
                    if !info.has_body {
                        out.push((p.clone(), trait_name.to_string(), info.clone()));
                    }
                }
            }
            for (supertrait_name, supertrait_args) in self.semantic_supertrait_closure(trait_name) {
                let Some(supertrait_info) = self.lookup_semantic_trait_info(supertrait_name.as_str()) else {
                    continue;
                };
                let subst = type_param_subst_map(&supertrait_info.type_params, &supertrait_args);
                for (p, info) in &supertrait_info.properties {
                    if !info.has_body {
                        out.push((
                            p.clone(),
                            supertrait_name.clone(),
                            substitute_property_info(info, &subst),
                        ));
                    }
                }
            }
            out
        };

        let mut map: HashMap<String, Vec<(String, PropertyInfo)>> = HashMap::new();
        for (property, origin, info) in raw {
            map.entry(property).or_default().push((origin, info));
        }
        let mut out = HashMap::new();
        for (property, entries) in map {
            let filtered = self.filter_supertrait_dominated_property_entries(entries);
            if !filtered.is_empty() {
                out.insert(property, filtered);
            }
        }
        out
    }

    /// Check one concrete property implementation against one trait property requirement.
    pub(super) fn check_impl_against_trait_property_requirement(
        &mut self,
        type_name: &str,
        via_trait: &str,
        property_name: &str,
        property_info: &PropertyInfo,
        properties: &HashMap<String, PropertyInfo>,
        adoption_span: Span,
    ) {
        match properties.get(property_name) {
            None => self
                .errors
                .push(errors::missing_trait_property(via_trait, property_name, adoption_span)),
            Some(found) => {
                if !self.types_compatible(&found.return_type, &property_info.return_type) {
                    self.errors.push(errors::trait_property_signature_mismatch(
                        via_trait,
                        type_name,
                        property_name,
                        &self.diagnostic_type(&property_info.return_type),
                        &self.diagnostic_type(&found.return_type),
                        adoption_span,
                    ));
                }
            }
        }
    }

    /// Enforce abstract properties from `trait_name` and its supertraits on a concrete type.
    pub(super) fn enforce_trait_abstract_properties(
        &mut self,
        type_name: &str,
        trait_name: &str,
        trait_info: &TraitInfo,
        trait_args: Option<&[ResolvedType]>,
        adoption_span: Span,
        properties: &HashMap<String, PropertyInfo>,
    ) {
        let grouped =
            self.grouped_trait_abstract_property_obligations(trait_name, trait_args.map(|args| (trait_info, args)));
        let mut property_names: Vec<String> = grouped.keys().cloned().collect();
        property_names.sort();
        for property_name in property_names {
            let Some(group) = grouped.get(&property_name) else {
                continue;
            };
            let exp0 = &group[0].1;
            if group.len() == 1 {
                self.check_impl_against_trait_property_requirement(
                    type_name,
                    &group[0].0,
                    property_name.as_str(),
                    exp0,
                    properties,
                    adoption_span,
                );
                continue;
            }
            let all_mutually_compat = group.iter().all(|(_, e)| {
                self.types_compatible(&exp0.return_type, &e.return_type)
                    && self.types_compatible(&e.return_type, &exp0.return_type)
            });
            if !all_mutually_compat {
                self.errors.push(errors::trait_property_conflict(
                    &group[0].0,
                    &group[1].0,
                    property_name.as_str(),
                    adoption_span,
                ));
                continue;
            }
            let all_identical = group.iter().all(|(_, e)| property_infos_identical(exp0, e));
            if all_identical {
                self.check_impl_against_trait_property_requirement(
                    type_name,
                    &group[0].0,
                    property_name.as_str(),
                    exp0,
                    properties,
                    adoption_span,
                );
                continue;
            }
            if properties.get(property_name.as_str()).is_some_and(|found| {
                group
                    .iter()
                    .all(|(_, e)| self.types_compatible(&found.return_type, &e.return_type))
            }) {
                continue;
            }
            self.errors.push(errors::supertrait_property_ambiguity(
                trait_name,
                property_name.as_str(),
                &group[0].0,
                &group[1].0,
                adoption_span,
            ));
        }
    }

    /// Check that `methods` on a concrete type satisfy one abstract requirement from the trait graph.
    ///
    /// `via_trait` is the trait that originated the obligation (for diagnostics). Skips requirements that already have
    /// a default body on the trait (`has_body`).
    pub(super) fn check_impl_against_trait_method_requirement(
        &mut self,
        type_name: &str,
        via_trait: &str,
        method_name: &str,
        method_info: &MethodInfo,
        method_overloads: &HashMap<String, Vec<MethodInfo>>,
        adoption_span: Span,
    ) {
        if method_info.has_body {
            return;
        }
        match method_overloads.get(method_name) {
            None if method_info
                .identity
                .as_ref()
                .is_some_and(|identity| self.derived_callable_slot(identity)) =>
            {
                let expected = self.method_sig_string_named(method_name, method_info);
                self.errors.push(errors::trait_method_signature_mismatch(
                    via_trait,
                    type_name,
                    method_name,
                    &expected,
                    "<missing>",
                    adoption_span,
                ));
            }
            None => self
                .errors
                .push(errors::missing_trait_method(via_trait, method_name, adoption_span)),
            Some(found_group) => {
                if !found_group.iter().any(|found| {
                    self.method_trait_target_matches(found, via_trait)
                        && self.method_sigs_compatible(method_info, found)
                }) {
                    let expected_sig = self.method_sig_string_named(method_name, method_info);
                    let found_sig = found_group
                        .first()
                        .map(|found| self.method_sig_string_named(method_name, found))
                        .unwrap_or_else(|| "<missing>".to_string());
                    self.errors.push(errors::trait_method_signature_mismatch(
                        via_trait,
                        type_name,
                        method_name,
                        &expected_sig,
                        &found_sig,
                        adoption_span,
                    ));
                }
            }
        }
    }

    /// Enforce abstract methods from `trait_name` and its supertraits on a concrete type's method map (RFC 042).
    pub(super) fn enforce_trait_abstract_methods(
        &mut self,
        type_name: &str,
        trait_name: &str,
        trait_info: &TraitInfo,
        trait_args: Option<&[ResolvedType]>,
        adoption_span: Span,
        method_overloads: &HashMap<String, Vec<MethodInfo>>,
    ) {
        let self_ty = self.trait_conformance_self_type(type_name);
        let concrete_method_overloads = self.concretize_trait_conformance_method_overloads(method_overloads, &self_ty);
        let grouped = self
            .grouped_trait_abstract_method_obligations(trait_name, trait_args.map(|args| (trait_info, args)))
            .into_iter()
            .map(|(method_name, entries)| {
                (
                    method_name,
                    entries
                        .into_iter()
                        .map(|(origin, info)| (origin, self.concretize_trait_method_requirement(&info, &self_ty)))
                        .collect::<Vec<_>>(),
                )
            })
            .collect::<HashMap<_, _>>();
        let mut method_names: Vec<String> = grouped.keys().cloned().collect();
        method_names.sort();
        for method_name in method_names {
            let Some(group) = grouped.get(&method_name) else {
                continue;
            };
            if group.is_empty() {
                continue;
            }
            let exp0 = &group[0].1;
            if group.len() == 1 {
                self.check_impl_against_trait_method_requirement(
                    type_name,
                    &group[0].0,
                    method_name.as_str(),
                    exp0,
                    &concrete_method_overloads,
                    adoption_span,
                );
                continue;
            }
            let all_mutually_compat = group
                .iter()
                .all(|(_, e)| self.method_sigs_compatible(exp0, e) && self.method_sigs_compatible(e, exp0));
            if !all_mutually_compat {
                self.errors.push(errors::trait_conflict(
                    &group[0].0,
                    &group[1].0,
                    method_name.as_str(),
                    adoption_span,
                ));
                continue;
            }
            let all_identical = group.iter().all(|(_, e)| method_infos_identical(exp0, e));
            if all_identical {
                self.check_impl_against_trait_method_requirement(
                    type_name,
                    &group[0].0,
                    method_name.as_str(),
                    exp0,
                    &concrete_method_overloads,
                    adoption_span,
                );
                continue;
            }
            let satisfies_all = concrete_method_overloads
                .get(method_name.as_str())
                .is_some_and(|found_group| {
                    found_group
                        .iter()
                        .any(|found| group.iter().all(|(_, e)| self.method_sigs_compatible(e, found)))
                });
            if satisfies_all {
                continue;
            }
            if let Some(tm) = trait_info.methods.get(method_name.as_str())
                && tm.has_body
            {
                continue;
            }
            self.errors.push(errors::supertrait_method_ambiguity(
                trait_name,
                method_name.as_str(),
                &group[0].0,
                &group[1].0,
                adoption_span,
            ));
        }
    }

    /// Validate each default selected by an adoption, or check its replacement's signature.
    pub(super) fn enforce_trait_default_method_overrides(
        &mut self,
        type_name: &str,
        trait_name: &str,
        trait_info: &TraitInfo,
        trait_args: Option<&[ResolvedType]>,
        adoption_span: Span,
        method_overloads: &HashMap<String, Vec<MethodInfo>>,
    ) {
        let adoption = ResolvedTraitAdoption {
            name: trait_name.to_string(),
            info: trait_info.clone(),
            args: trait_args.map(|args| args.to_vec()).unwrap_or_default(),
            module_path: None,
            span: adoption_span,
        };
        let self_ty = self.trait_conformance_self_type(type_name);
        let concrete_method_overloads = self.concretize_trait_conformance_method_overloads(method_overloads, &self_ty);
        for entry in self.trait_method_entries_for_adoption(&adoption) {
            if !entry.info.has_body {
                continue;
            }
            let Some(found_group) = concrete_method_overloads.get(&entry.method_name) else {
                self.enforce_selected_default_bounds(&adoption, &entry);
                continue;
            };
            let expected = self.concretize_trait_method_requirement(&entry.info, &self_ty);
            if !found_group
                .iter()
                .any(|found| self.method_sigs_compatible(&expected, found))
            {
                let expected_sig = self.method_sig_string_named(&entry.method_name, &expected);
                let found_sig = found_group
                    .first()
                    .map(|found| self.method_sig_string_named(&entry.method_name, found))
                    .unwrap_or_else(|| "<missing>".to_string());
                self.errors.push(errors::trait_method_signature_mismatch(
                    &entry.origin_trait,
                    type_name,
                    &entry.method_name,
                    &expected_sig,
                    &found_sig,
                    adoption_span,
                ));
            }
        }
    }

    /// Discharge the bounds that a selected default puts on enclosing trait arguments. The method's own generic
    /// arguments are still checked at calls, and an override skips the default's body requirements.
    fn enforce_selected_default_bounds(&mut self, adoption: &ResolvedTraitAdoption, entry: &TraitMethodEntry) {
        if entry.info.type_param_bound_details.is_empty() {
            return;
        }
        let trait_info = if entry.origin_trait == adoption.name {
            Some(&adoption.info)
        } else {
            self.lookup_semantic_trait_info(&entry.origin_trait)
        };
        let Some(trait_info) = trait_info else {
            return;
        };
        let mut refusals = Vec::new();
        for (binder, actual) in trait_info.type_params.iter().zip(&entry.origin_type_args) {
            if entry.info.type_params.contains(binder) {
                continue;
            }
            let needs_clone = entry.info.type_param_bound_details.get(binder).is_some_and(|bounds| {
                bounds
                    .iter()
                    .any(|bound| bound.inferred && self.bound_is_builtin_trait(bound, TraitId::Clone))
            });
            if needs_clone
                && !self.generic_placeholder_name(actual).map_or_else(
                    || self.is_clone_type(actual),
                    |name| self.active_type_param_satisfies_builtin_bound(name, TraitId::Clone),
                )
            {
                refusals.push(errors::trait_default_requires_clone(
                    &entry.origin_trait,
                    &entry.method_name,
                    binder,
                    &self.diagnostic_type(actual),
                    adoption.span,
                ));
            }
        }
        self.errors.extend(refusals);
    }

    /// If a trait method partial explicitly overrides an inherited trait method, its projected signature must remain
    /// compatible with the inherited surface it shadows.
    pub(super) fn validate_trait_partial_inherited_overrides(
        &mut self,
        trait_name: &str,
        partials: &[Spanned<MethodPartialDecl>],
    ) {
        if partials.is_empty() {
            return;
        }
        let Some(trait_info) = self.lookup_trait_info(trait_name).cloned() else {
            return;
        };
        for partial in partials {
            let Some(found) = trait_info.methods.get(&partial.node.name).cloned() else {
                continue;
            };
            for (origin_trait, supertrait_args) in self.semantic_supertrait_closure(trait_name) {
                let Some(supertrait_info) = self.lookup_semantic_trait_info(origin_trait.as_str()) else {
                    continue;
                };
                let Some(expected) = supertrait_info.methods.get(&partial.node.name) else {
                    continue;
                };
                let subst = type_param_subst_map(&supertrait_info.type_params, &supertrait_args);
                let expected = substitute_method_info(expected, &subst);
                if self.method_sigs_compatible(&expected, &found) {
                    continue;
                }
                let expected_sig = self.method_sig_string_named(&partial.node.name, &expected);
                let found_sig = self.method_sig_string_named(&partial.node.name, &found);
                self.errors.push(errors::trait_method_signature_mismatch(
                    &origin_trait,
                    trait_name,
                    &partial.node.name,
                    &expected_sig,
                    &found_sig,
                    partial.span,
                ));
            }
        }
    }

    /// Retain the checked names in the duplicate-detection key so distinct declarations remain distinct.
    pub(super) fn trait_args_key(args: &[ResolvedType]) -> String {
        args.iter()
            .map(std::string::ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Reject duplicate implementation keys and distinguish identical adoptions from competing member choices.
    pub(super) fn validate_duplicate_trait_instantiations(&mut self, adoptions: &[ResolvedTraitAdoption]) {
        let mut seen = HashMap::new();
        for adoption in adoptions {
            let prefix = adoption.info.ordinary_type_param_count().min(adoption.args.len());
            let (ordinary, inferred) = adoption.args.split_at(prefix);
            let canonical = self.trait_identity_named(&adoption.name);
            let spelling = canonical.is_none().then_some(adoption.name.as_str());
            let key = (canonical, spelling, Self::trait_args_key(ordinary));
            let first = seen.entry(key).or_insert((inferred, adoption.span));
            if first.1 == adoption.span {
                continue;
            }
            let display = |arguments: &[ResolvedType]| {
                arguments
                    .iter()
                    .map(|ty| self.diagnostic_source_type(ty))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let error = if first.0 == inferred {
                errors::duplicate_trait_instantiation(&adoption.name, &display(&adoption.args), first.1, adoption.span)
            } else {
                errors::conflicting_inferred_trait_members(
                    &adoption.name,
                    &display(first.0),
                    &display(inferred),
                    first.1,
                    adoption.span,
                )
            };
            self.errors.push(error);
        }
    }

    /// Reject competing instance members, unrelated same-name obligations and multiple callable contracts.
    fn validate_cross_trait_method_collisions(
        &mut self,
        owner: &str,
        adoptions: &[ResolvedTraitAdoption],
        method_overloads: &HashMap<String, Vec<MethodInfo>>,
        fields: &[Spanned<FieldDecl>],
        declared: &[Spanned<MethodDecl>],
    ) {
        let mut by_method: HashMap<String, Vec<(String, MethodInfo, Span)>> = HashMap::new();
        let mut first_callable = None;
        for adoption in adoptions {
            for entry in self.trait_method_entries_for_adoption(adoption) {
                if entry
                    .info
                    .identity
                    .as_ref()
                    .is_some_and(|identity| self.derived_callable_slot(identity))
                {
                    if let Some(first) = first_callable {
                        self.errors
                            .push(errors::duplicate_callable_adoption(first, adoption.span));
                    } else {
                        first_callable = Some(adoption.span);
                    }
                }
                by_method
                    .entry(entry.method_name)
                    .or_default()
                    .push((entry.origin_trait, entry.info, adoption.span));
            }
        }
        let clone_method = clone_methods::as_str(CloneMethodId::Clone);
        let clone_trait = builtin_traits::as_str(TraitId::Clone);
        if let Some(entries) = by_method.get_mut(clone_method)
            && let Some((_, _, span)) = entries
                .iter()
                .find(|(_, info, _)| info.has_body && MemberBindingSurface::Instance.accepts_method(info))
            && !entries.iter().any(|(origin, _, _)| origin == clone_trait)
            && !method_overloads.get(clone_method).is_some_and(|overloads| {
                overloads
                    .iter()
                    .any(|method| MemberBindingSurface::Instance.accepts_method(method))
            })
            && self.owner_has_automatic_clone(owner)
            && let Some(method) = self.trait_method_info_resolved(clone_trait, clone_method, *span)
        {
            // The automatic implementation has no source span. Point at the adoption that introduced the conflict.
            entries.push((clone_trait.to_owned(), method, *span));
        }
        for (method, entries) in by_method {
            let filtered_entries = self.filter_supertrait_dominated_entries(
                entries
                    .iter()
                    .map(|(origin, info, _)| (origin.clone(), info.clone()))
                    .collect(),
            );
            if let Some(field) = fields.iter().find(|field| field.node.name == method)
                && !declared.iter().any(|written| {
                    written.node.name == method
                        && MemberBindingSurface::for_method(&written.node) == MemberBindingSurface::Instance
                })
                && let Some((origin, _)) = filtered_entries
                    .iter()
                    .find(|(_, info)| info.has_body && MemberBindingSurface::Instance.accepts_method(info))
                && let Some((_, _, span)) = entries.iter().find(|(candidate, _, _)| candidate == origin)
            {
                self.validate_provided_field_collision(owner, field, *span);
            }
            let mut origins: Vec<(String, Span)> = Vec::new();
            for (origin, _) in filtered_entries {
                if origins
                    .iter()
                    .any(|(existing, _)| existing == &origin || self.same_trait_declaration(existing, &origin))
                {
                    continue;
                }
                let span = entries
                    .iter()
                    .find(|(entry_origin, _, _)| entry_origin == &origin)
                    .map(|(_, _, span)| *span)
                    .unwrap_or_default();
                origins.push((origin, span));
            }
            if origins.len() > 1 {
                if let Some(overloads) = method_overloads.get(&method)
                    && origins.iter().all(|(origin, _)| {
                        overloads.iter().any(|method_info| {
                            method_info
                                .trait_target
                                .as_ref()
                                .is_some_and(|target| target.name == *origin)
                        })
                    })
                {
                    continue;
                }
                let (left, span) = &origins[0];
                let (right, _) = &origins[1];
                self.errors
                    .push(errors::cross_trait_method_collision(left, right, &method, *span));
            }
        }
    }

    /// Whether two obligation origins name one trait declaration, as a direct adoption's local spelling and a
    /// supertrait's package path do for a trait imported through a facade.
    fn same_trait_declaration(&self, left: &str, right: &str) -> bool {
        self.trait_identity_named(left)
            .is_some_and(|identity| self.trait_identity_named(right).as_ref() == Some(&identity))
    }

    /// Check the same automatic Clone exposure that nominal method lookup uses for this owner.
    pub(super) fn owner_has_automatic_clone(&self, owner: &str) -> bool {
        match self.lookup_semantic_type_info(owner) {
            Some(TypeInfo::Model(_) | TypeInfo::Class(_) | TypeInfo::Enum(_)) => true,
            Some(TypeInfo::Newtype(info)) => self.newtype_has_automatic_clone(owner, info),
            _ => false,
        }
    }

    /// Return whether a collected method may satisfy the named trait target.
    pub(super) fn method_trait_target_matches(&self, method_info: &MethodInfo, trait_name: &str) -> bool {
        method_info
            .trait_target
            .as_ref()
            .is_none_or(|target| self.trait_name_matches(&target.name, trait_name))
    }

    /// Group source spans by method name so overload diagnostics can point at the matching declaration.
    fn method_decl_spans_by_name(methods: &[Spanned<MethodDecl>]) -> HashMap<String, Vec<Span>> {
        let mut spans: HashMap<String, Vec<Span>> = HashMap::new();
        for method in methods {
            spans.entry(method.node.name.clone()).or_default().push(method.span);
        }
        spans
    }

    /// Refuse ordinary method overload declarations whose positional call surfaces conflict under RFC 174.
    ///
    /// Same-family RFC 025 trait implementations remain the one exception: two matching obligations may share an
    /// argument surface because their adopted trait instantiations retain the established result-type tie-break.
    pub(super) fn validate_method_overload_distinctness(
        &mut self,
        type_name: &str,
        adoptions: &[ResolvedTraitAdoption],
        method_overloads: &HashMap<String, Vec<MethodInfo>>,
        method_spans: &HashMap<String, Vec<Span>>,
    ) {
        let mut obligations_by_method: HashMap<String, Vec<(String, MethodInfo)>> = HashMap::new();
        for adoption in adoptions {
            for entry in self.trait_method_entries_for_adoption(adoption) {
                obligations_by_method
                    .entry(entry.method_name)
                    .or_default()
                    .push((entry.origin_trait, entry.info));
            }
        }

        for (method_name, overloads) in method_overloads {
            for surface in [MemberBindingSurface::Type, MemberBindingSurface::Instance] {
                let surface_overloads = overloads
                    .iter()
                    .enumerate()
                    .filter(|(_, method)| surface.accepts_method(method))
                    .collect::<Vec<_>>();
                if surface_overloads.len() <= 1 {
                    continue;
                }
                let obligations = obligations_by_method
                    .get(method_name)
                    .into_iter()
                    .flatten()
                    .filter(|(_, method)| surface.accepts_method(method))
                    .collect::<Vec<_>>();
                let overload_matches = self.pair_trait_overloads(
                    &surface_overloads
                        .iter()
                        .map(|(_, overload)| *overload)
                        .collect::<Vec<_>>(),
                    &obligations
                        .iter()
                        .map(|(origin_trait, expected)| (origin_trait.as_str(), expected))
                        .collect::<Vec<_>>(),
                );
                for later_idx in 1..surface_overloads.len() {
                    let Some((earlier_idx, (earlier_source_idx, _))) = surface_overloads
                        .iter()
                        .take(later_idx)
                        .enumerate()
                        .find(|(earlier_idx, (_, earlier))| {
                            let (_, later) = surface_overloads[later_idx];
                            let trait_pair = overload_matches[*earlier_idx].is_some()
                                && overload_matches[later_idx].is_some()
                                && overload_matches[*earlier_idx] != overload_matches[later_idx];
                            !trait_pair && self.method_overload_shapes_conflict(earlier, later)
                        })
                    else {
                        continue;
                    };
                    let later_source_idx = surface_overloads[later_idx].0;
                    let spans = method_spans.get(method_name);
                    let earlier_span = spans
                        .and_then(|spans| spans.get(*earlier_source_idx).copied())
                        .unwrap_or_default();
                    let later_span = spans
                        .and_then(|spans| spans.get(later_source_idx).copied())
                        .unwrap_or_default();
                    debug_assert!(earlier_idx < later_idx);
                    self.errors.push(errors::conflicting_method_overload(
                        type_name,
                        method_name,
                        earlier_span,
                        later_span,
                    ));
                }
            }
        }
    }

    /// Check adopted method names on the instance surface and validate RFC 025 trait overloads.
    pub(super) fn validate_multi_instantiation_trait_surface(
        &mut self,
        type_name: &str,
        adoptions: &[ResolvedTraitAdoption],
        method_overloads: &HashMap<String, Vec<MethodInfo>>,
        fields: &[Spanned<FieldDecl>],
        declared: &[Spanned<MethodDecl>],
    ) {
        self.validate_duplicate_trait_instantiations(adoptions);
        self.validate_cross_trait_method_collisions(type_name, adoptions, method_overloads, fields, declared);
        let method_spans = Self::method_decl_spans_by_name(declared);
        self.validate_method_overload_distinctness(type_name, adoptions, method_overloads, &method_spans);
    }

    /// Refuse every explicit `Awaitable[T]` adoption on a source-declared nominal type: a model, class, enum or
    /// newtype.
    ///
    /// RFC 039 admits three await realizations -- a Rust-backed future, a stdlib task handle, and a wrapper delegating
    /// to an awaitable member -- and requires that nothing can write `with Awaitable[T]` and then fail to build. The
    /// wrapper path has no realization: the adoption would be emitted as an implementation of a trait that is only a
    /// bound (`incan_std_async::task::Awaitable<T>`, a blanket over `IntoFuture`, which rustc refuses a second
    /// implementation of), and a model, class or enum always derives `Clone` and `Debug`, which the awaitable handle
    /// it would wrap (`JoinHandle[T]`) cannot be. Rusttype adoptions are gated the same way by
    /// `awaitable_future_bridge_blocked`. A program awaits the handle itself, or takes the awaitable through a generic
    /// bound, which is the surface the runtime realizes (#1711).
    pub(super) fn refuse_awaitable_adoptions(&mut self, type_name: &str, adoptions: &[ResolvedTraitAdoption]) {
        let awaitable_name = builtin_traits::as_str(TraitId::Awaitable);
        for adoption in adoptions.iter().filter(|adoption| adoption.name == awaitable_name) {
            let expected_output = adoption
                .args
                .first()
                .map_or_else(|| "T".to_string(), |ty| self.diagnostic_type(ty));
            self.errors.push(errors::awaitable_adoption_not_realized(
                type_name,
                &expected_output,
                adoption.span,
            ));
        }
    }
}
