//! Trait conformance self types, method signature compatibility, trait instantiation, and Body IR adoption facts.

use super::{
    BindingRegistration, CallableParam, CanonicalSymbolId, Decorator, DecoratorId, FieldDecl, HashMap, HashSet,
    ImportPath, MethodInfo, ParamKind, PropertyInfo, Receiver, ResolvedTraitAdoption, ResolvedType,
    SemanticSourceTargetKind, Span, Spanned, TraitBound, TraitInfo, TraitMethodEntry, TypeBoundInfo, TypeChecker,
    TypeInfo, decorators, errors, magic_methods, register_binding, substitute_method_info, substitute_property_info,
    substitute_resolved_type, type_param_subst_map,
};
use incan_lang::lang::callables;

impl TypeChecker {
    /// Replace every nested `Self` occurrence in an annotation with the concrete owner type used for this method body.
    ///
    /// Method return validation runs against the concrete owning type, not the abstract declaration surface, so
    /// containers like `List[Self]` must be concretized recursively before compatibility checks.
    ///
    /// **Call sites** use `substitute_self_in_resolved_type` in `check_expr/access.rs` instead: there `Self` is
    /// resolved from the **instantiated** receiver expression (e.g. `Carrier[Order]` for `x.filter(...)`).
    pub(super) fn concretize_self_type_in_annotation(ty: &ResolvedType, self_ty: &ResolvedType) -> ResolvedType {
        match ty {
            ResolvedType::SelfType => self_ty.clone(),
            ResolvedType::Generic(name, args) => ResolvedType::Generic(
                name.clone(),
                args.iter()
                    .map(|arg| Self::concretize_self_type_in_annotation(arg, self_ty))
                    .collect(),
            ),
            ResolvedType::Tuple(items) => ResolvedType::Tuple(
                items
                    .iter()
                    .map(|item| Self::concretize_self_type_in_annotation(item, self_ty))
                    .collect(),
            ),
            ResolvedType::Function(params, ret) => ResolvedType::Function(
                params
                    .iter()
                    .map(|param| crate::symbols::CallableParam {
                        name: param.name.clone(),
                        ty: Self::concretize_self_type_in_annotation(&param.ty, self_ty),
                        surface_type_name: param.surface_type_name.clone(),
                        kind: param.kind,
                        has_default: param.has_default,
                        is_partial_preset: param.is_partial_preset,
                        is_mut: param.is_mut,
                    })
                    .collect(),
                Box::new(Self::concretize_self_type_in_annotation(ret, self_ty)),
            ),
            ResolvedType::FrozenList(inner) => {
                ResolvedType::FrozenList(Box::new(Self::concretize_self_type_in_annotation(inner, self_ty)))
            }
            ResolvedType::FrozenSet(inner) => {
                ResolvedType::FrozenSet(Box::new(Self::concretize_self_type_in_annotation(inner, self_ty)))
            }
            ResolvedType::FrozenDict(key, value) => ResolvedType::FrozenDict(
                Box::new(Self::concretize_self_type_in_annotation(key, self_ty)),
                Box::new(Self::concretize_self_type_in_annotation(value, self_ty)),
            ),
            ResolvedType::Ref(inner) => {
                ResolvedType::Ref(Box::new(Self::concretize_self_type_in_annotation(inner, self_ty)))
            }
            ResolvedType::RefMut(inner) => {
                ResolvedType::RefMut(Box::new(Self::concretize_self_type_in_annotation(inner, self_ty)))
            }
            _ => ty.clone(),
        }
    }

    /// Return the generic-aware concrete surface for a nominal type that is adopting a trait.
    ///
    /// Trait requirements retain `Self` in their collected signatures. Before comparing one of those requirements
    /// with a model, class, newtype, or enum implementation, replace `Self` with the adopting nominal type. This is
    /// necessary for nested occurrences such as `ReaderChunks[Self]`, not just a bare `Self` return.
    pub(super) fn trait_conformance_self_type(&self, type_name: &str) -> ResolvedType {
        let type_params = self
            .lookup_type_info(type_name)
            .map(|info| match info {
                TypeInfo::Class(info) => info.type_params.clone(),
                TypeInfo::Model(info) => info.type_params.clone(),
                TypeInfo::Newtype(info) => info.type_params.clone(),
                TypeInfo::Enum(info) => info.type_params.clone(),
                TypeInfo::Builtin | TypeInfo::TypeAlias => Vec::new(),
            })
            .unwrap_or_default();
        if type_params.is_empty() {
            ResolvedType::Named(type_name.to_string())
        } else {
            ResolvedType::Generic(
                type_name.to_string(),
                type_params.into_iter().map(ResolvedType::TypeVar).collect(),
            )
        }
    }

    /// Concretize `Self` in a trait method requirement for one nominal adopter.
    pub(super) fn concretize_trait_method_requirement(
        &self,
        method: &MethodInfo,
        self_ty: &ResolvedType,
    ) -> MethodInfo {
        let mut concrete = method.clone();
        concrete.params = method
            .params
            .iter()
            .map(|param| CallableParam {
                name: param.name.clone(),
                ty: Self::concretize_self_type_in_annotation(&param.ty, self_ty),
                surface_type_name: param.surface_type_name.clone(),
                kind: param.kind,
                has_default: param.has_default,
                is_partial_preset: param.is_partial_preset,
                is_mut: param.is_mut,
            })
            .collect();
        concrete.return_type = Self::concretize_self_type_in_annotation(&method.return_type, self_ty);
        concrete
    }

    /// Materialize concrete `Self` in the methods declared by a nominal trait adopter.
    pub(super) fn concretize_trait_conformance_method_overloads(
        &self,
        method_overloads: &HashMap<String, Vec<MethodInfo>>,
        self_ty: &ResolvedType,
    ) -> HashMap<String, Vec<MethodInfo>> {
        method_overloads
            .iter()
            .map(|(method_name, overloads)| {
                (
                    method_name.clone(),
                    overloads
                        .iter()
                        .map(|method| self.concretize_trait_method_requirement(method, self_ty))
                        .collect(),
                )
            })
            .collect()
    }

    /// Union of method names reachable through the given traits, including transitive supertrait methods (RFC 042).
    ///
    /// Used when validating field `@alias` metadata so aliases cannot collide with callable members surfaced through
    /// trait adoption.
    pub(super) fn collect_trait_method_names(&self, traits: &[Spanned<TraitBound>]) -> HashSet<String> {
        self.trait_method_origins(traits.iter().map(|trait_ref| trait_ref.node.name.as_str()))
            .into_keys()
            .collect()
    }

    /// Validate per-field metadata (`@alias`, etc.) on a model-like type against canonical field names and trait method
    /// names.
    pub(super) fn validate_field_metadata(
        &mut self,
        type_name: &str,
        fields: &[Spanned<FieldDecl>],
        method_names: &HashSet<String>,
    ) {
        let canonical_names: HashMap<String, Span> = fields
            .iter()
            .map(|field| (field.node.name.clone(), field.span))
            .collect();
        let mut builtin_member_names: HashSet<&'static str> = HashSet::new();
        for info in magic_methods::MAGIC_METHODS {
            builtin_member_names.insert(info.canonical);
            builtin_member_names.extend(info.aliases);
        }
        let mut seen_aliases: HashMap<String, Span> = HashMap::new();
        let mut seen_earlier_names: HashMap<String, Span> = HashMap::new();

        for field in fields {
            if let Some(alias) = field.node.metadata.alias.as_ref() {
                if alias.trim().is_empty() {
                    self.errors.push(errors::empty_alias(field.span));
                } else {
                    if canonical_names.contains_key(alias) {
                        self.errors
                            .push(errors::alias_collides_with_canonical(type_name, alias, field.span));
                    }

                    if method_names.contains(alias) {
                        self.errors
                            .push(errors::alias_collides_with_method(type_name, alias, field.span));
                    }
                    if builtin_member_names.contains(alias.as_str()) {
                        self.errors
                            .push(errors::alias_collides_with_builtin(type_name, alias, field.span));
                    }

                    if let BindingRegistration::Collision { existing } =
                        register_binding(&mut seen_aliases, alias.clone(), field.span)
                    {
                        self.errors
                            .push(errors::duplicate_alias(type_name, alias, existing, field.span));
                    }
                }
            }

            if field.node.metadata.renamed_from_key_span.is_some() && field.node.metadata.renamed_from.is_empty() {
                self.errors.push(errors::empty_field_rename(
                    type_name,
                    &field.node.name,
                    field.node.metadata.renamed_from_key_span.unwrap_or(field.span),
                ));
            }

            for earlier in &field.node.metadata.renamed_from {
                if !valid_earlier_field_name(&earlier.node) {
                    self.errors.push(errors::invalid_earlier_field_name(
                        type_name,
                        &field.node.name,
                        &earlier.node,
                        earlier.span,
                    ));
                    continue;
                }
                if let Some(existing) = canonical_names.get(&earlier.node) {
                    self.errors.push(errors::field_rename_still_declared(
                        type_name,
                        &field.node.name,
                        &earlier.node,
                        earlier.span,
                        *existing,
                    ));
                }
                if let BindingRegistration::Collision { existing } =
                    register_binding(&mut seen_earlier_names, earlier.node.clone(), earlier.span)
                {
                    self.errors.push(errors::field_rename_claimed_twice(
                        type_name,
                        &earlier.node,
                        existing,
                        earlier.span,
                    ));
                }
            }
        }
    }

    /// Render a named method signature for compatibility diagnostics.
    pub(in crate::typechecker) fn method_sig_string_named(&self, method_name: &str, m: &MethodInfo) -> String {
        let recv = match m.receiver {
            Some(Receiver::Mutable) => "mut self",
            Some(Receiver::Immutable) => "self",
            None => "",
        };
        let mut parts: Vec<String> = Vec::new();
        if !recv.is_empty() {
            parts.push(recv.to_string());
        }
        for param in &m.params {
            let name = param.name().unwrap_or("_");
            parts.push(format!("{name}: {}", self.diagnostic_type(&param.ty)));
        }
        let async_kw = if m.is_async { "async " } else { "" };
        format!(
            "{async_kw}def {name}({params}) -> {ret}",
            name = method_name,
            params = parts.join(", "),
            ret = self.diagnostic_type(&m.return_type)
        )
    }

    /// Return whether two method signatures are compatible.
    pub(in crate::typechecker) fn method_sigs_compatible(&self, expected: &MethodInfo, found: &MethodInfo) -> bool {
        if expected
            .identity
            .as_ref()
            .is_some_and(|identity| self.derived_callable_slot(identity))
        {
            return found.receiver.is_some()
                && !found.is_async
                && found.type_params.is_empty()
                && self.callable_signature_covers(
                    &found.params,
                    &found.return_type,
                    &expected.params,
                    &expected.return_type,
                );
        }
        if !self.result_ownership_compatible(expected.identity.as_ref(), found.identity.as_ref()) {
            return false;
        }
        if expected.receiver != found.receiver {
            return false;
        }
        if expected.is_async != found.is_async {
            return false;
        }
        if expected.params.len() != found.params.len() {
            return false;
        }
        for (expected_param, found_param) in expected.params.iter().zip(found.params.iter()) {
            if expected_param.kind != found_param.kind {
                return false;
            }
            // RFC 164: a trait slot's explicit borrow and an implementation's native borrow are one type.
            if !self.types_compatible(
                &self.callable_view_parameter_type(&expected_param.ty),
                &self.callable_view_parameter_type(&found_param.ty),
            ) {
                return false;
            }
        }
        self.types_compatible(&expected.return_type, &found.return_type)
    }

    /// Return whether two method declarations accept an indistinguishable positional call under RFC 174.
    ///
    /// Declaration conflicts compare the shared positional-count range and its parameter types. Defaults widen that
    /// range, a positional rest parameter leaves it unbounded, and method type parameters compare by declaration
    /// position rather than spelling. Parameter names and return types deliberately take no part.
    pub(in crate::typechecker) fn method_overload_shapes_conflict(
        &self,
        left: &MethodInfo,
        right: &MethodInfo,
    ) -> bool {
        if left.receiver != right.receiver || left.type_params.len() != right.type_params.len() {
            return false;
        }

        if left
            .params
            .iter()
            .chain(&right.params)
            .any(|parameter| parameter.kind == ParamKind::KeywordOnly && !parameter.has_default)
        {
            return false;
        }
        let left_normal = left
            .params
            .iter()
            .filter(|param| param.kind.accepts_position())
            .collect::<Vec<_>>();
        let right_normal = right
            .params
            .iter()
            .filter(|param| param.kind.accepts_position())
            .collect::<Vec<_>>();
        let left_required = left_normal.iter().filter(|param| !param.has_default).count();
        let right_required = right_normal.iter().filter(|param| !param.has_default).count();
        let shared_count = left_required.max(right_required);
        let left_rest = left.params.iter().find(|param| param.kind == ParamKind::RestPositional);
        let right_rest = right
            .params
            .iter()
            .find(|param| param.kind == ParamKind::RestPositional);
        if (left_rest.is_none() && shared_count > left_normal.len())
            || (right_rest.is_none() && shared_count > right_normal.len())
        {
            return false;
        }

        (0..shared_count).all(|index| {
            let left_type = left_normal
                .get(index)
                .map(|param| &param.ty)
                .or_else(|| left_rest.map(|param| &param.ty));
            let right_type = right_normal
                .get(index)
                .map(|param| &param.ty)
                .or_else(|| right_rest.map(|param| &param.ty));
            match (left_type, right_type) {
                (Some(left_type), Some(right_type)) => {
                    Self::overload_parameter_types_same(left_type, &left.type_params, right_type, &right.type_params)
                }
                _ => false,
            }
        })
    }

    /// Compare overload parameter types while treating same-position method type parameters as the same type.
    fn overload_parameter_types_same(
        left: &ResolvedType,
        left_type_params: &[String],
        right: &ResolvedType,
        right_type_params: &[String],
    ) -> bool {
        if let (ResolvedType::TypeVar(left_name), ResolvedType::TypeVar(right_name)) = (left, right) {
            let left_position = left_type_params.iter().position(|name| name == left_name);
            let right_position = right_type_params.iter().position(|name| name == right_name);
            return match (left_position, right_position) {
                (Some(left_position), Some(right_position)) => left_position == right_position,
                (None, None) => left_name == right_name,
                _ => false,
            };
        }

        match (left, right) {
            (ResolvedType::Generic(left_name, left_args), ResolvedType::Generic(right_name, right_args)) => {
                left_name == right_name
                    && left_args.len() == right_args.len()
                    && left_args.iter().zip(right_args).all(|(left_arg, right_arg)| {
                        Self::overload_parameter_types_same(left_arg, left_type_params, right_arg, right_type_params)
                    })
            }
            (ResolvedType::Tuple(left_items), ResolvedType::Tuple(right_items)) => {
                left_items.len() == right_items.len()
                    && left_items.iter().zip(right_items).all(|(left_item, right_item)| {
                        Self::overload_parameter_types_same(left_item, left_type_params, right_item, right_type_params)
                    })
            }
            (ResolvedType::FrozenList(left_item), ResolvedType::FrozenList(right_item))
            | (ResolvedType::FrozenSet(left_item), ResolvedType::FrozenSet(right_item))
            | (ResolvedType::TypeToken(left_item), ResolvedType::TypeToken(right_item))
            | (ResolvedType::Ref(left_item), ResolvedType::Ref(right_item))
            | (ResolvedType::RefMut(left_item), ResolvedType::RefMut(right_item)) => {
                Self::overload_parameter_types_same(left_item, left_type_params, right_item, right_type_params)
            }
            (ResolvedType::FrozenDict(left_key, left_value), ResolvedType::FrozenDict(right_key, right_value)) => {
                Self::overload_parameter_types_same(left_key, left_type_params, right_key, right_type_params)
                    && Self::overload_parameter_types_same(left_value, left_type_params, right_value, right_type_params)
            }
            _ => left == right,
        }
    }

    /// True if `ancestor` appears in the transitive supertrait closure of trait `descendant` (RFC 042).
    pub(super) fn is_strict_supertrait_name(&self, ancestor: &str, descendant: &str) -> bool {
        self.semantic_supertrait_closure(descendant)
            .iter()
            .any(|(name, _)| name == ancestor)
    }

    /// Drop supertrait obligations shadowed by a more derived trait in the same obligation group.
    pub(super) fn filter_supertrait_dominated_entries(
        &self,
        entries: Vec<(String, MethodInfo)>,
    ) -> Vec<(String, MethodInfo)> {
        let names: Vec<String> = entries.iter().map(|(n, _)| n.clone()).collect();
        entries
            .into_iter()
            .filter(|(ta, _)| {
                !names
                    .iter()
                    .any(|tb| ta != tb && self.is_strict_supertrait_name(ta, tb))
            })
            .collect()
    }

    /// Drop supertrait property obligations shadowed by a more derived trait in the same obligation group.
    pub(super) fn filter_supertrait_dominated_property_entries(
        &self,
        entries: Vec<(String, PropertyInfo)>,
    ) -> Vec<(String, PropertyInfo)> {
        let names: Vec<String> = entries.iter().map(|(n, _)| n.clone()).collect();
        entries
            .into_iter()
            .filter(|(ta, _)| {
                !names
                    .iter()
                    .any(|tb| ta != tb && self.is_strict_supertrait_name(ta, tb))
            })
            .collect()
    }

    /// Apply resolved type arguments to one trait definition so conformance uses the instantiated contract.
    pub(super) fn instantiate_trait_info(&self, trait_info: &TraitInfo, args: &[ResolvedType]) -> TraitInfo {
        let subst = type_param_subst_map(&trait_info.type_params, args);
        TraitInfo {
            type_params: trait_info.type_params.clone(),
            supertraits: trait_info
                .supertraits
                .iter()
                .map(|supertrait| TypeBoundInfo {
                    type_args: supertrait
                        .type_args
                        .iter()
                        .map(|arg| substitute_resolved_type(arg, &subst))
                        .collect(),
                    ..supertrait.clone()
                })
                .collect(),
            methods: trait_info
                .methods
                .iter()
                .map(|(name, info)| (name.clone(), substitute_method_info(info, &subst)))
                .collect(),
            method_aliases: trait_info.method_aliases.clone(),
            properties: trait_info
                .properties
                .iter()
                .map(|(name, info)| (name.clone(), substitute_property_info(info, &subst)))
                .collect(),
            requires: trait_info
                .requires
                .iter()
                .map(|(field, ty)| (field.clone(), substitute_resolved_type(ty, &subst)))
                .collect(),
        }
    }

    /// Resolve one model/class trait adoption and instantiate generic trait parameters from explicit `with Trait[T]`.
    pub(super) fn resolve_adopted_trait_info(
        &mut self,
        bound: &TraitBound,
        adoption_span: Span,
    ) -> Option<(TraitInfo, Vec<ResolvedType>)> {
        let trait_name = bound.name.as_str();
        let trait_info = self.lookup_trait_info(trait_name)?.clone();
        if self.is_written_callable_bound(trait_name, bound) {
            let args = self.resolve_trait_application_arguments(trait_name, bound, adoption_span);
            let [ResolvedType::Function(..)] = args.as_slice() else {
                return None;
            };
            return Some((trait_info, args));
        }
        if bound.type_args.is_empty() {
            return Some((trait_info, Vec::new()));
        }

        let resolved_args = self.resolve_trait_application_arguments(trait_name, bound, adoption_span);
        if resolved_args.len() != trait_info.type_params.len() {
            self.errors.push(errors::trait_adoption_bound_arity_mismatch(
                trait_name,
                trait_info.type_params.len(),
                resolved_args.len(),
                adoption_span,
            ));
            return None;
        }

        let instantiated = self.instantiate_trait_info(&trait_info, &resolved_args);
        Some((instantiated, resolved_args))
    }

    /// Resolve a previously collected trait adoption into instantiated trait metadata for validation.
    fn resolve_collected_trait_adoption(
        &mut self,
        adoption: &TypeBoundInfo,
        adoption_span: Span,
    ) -> Option<ResolvedTraitAdoption> {
        let trait_info = self.lookup_trait_info(&adoption.name)?.clone();
        if adoption.type_args.len() != trait_info.type_params.len() {
            self.errors.push(errors::trait_adoption_bound_arity_mismatch(
                &adoption.name,
                trait_info.type_params.len(),
                adoption.type_args.len(),
                adoption_span,
            ));
            return None;
        }
        let info = if adoption.type_args.is_empty() {
            trait_info
        } else {
            self.instantiate_trait_info(&trait_info, &adoption.type_args)
        };
        Some(ResolvedTraitAdoption {
            name: adoption.name.clone(),
            info,
            args: adoption.type_args.clone(),
            module_path: adoption.module_path.clone(),
            span: adoption_span,
        })
    }

    /// Add each RFC 024 trait adoption and retain its default slots for the same nominal owner.
    pub(super) fn append_derived_trait_adoptions(
        &mut self,
        owner: &str,
        decorators: &[Spanned<Decorator>],
        derives: &[String],
        adoptions: &mut Vec<ResolvedTraitAdoption>,
    ) {
        let span = Self::first_derive_span(decorators);
        for adoption in self.collect_derive_trait_adoption_infos(derives) {
            if let Some(resolved) = self.resolve_collected_trait_adoption(&adoption, span) {
                self.record_body_ir_derived_methods(owner, &resolved);
                adoptions.push(resolved);
            }
        }
    }

    /// Snapshot resolved derive slots for Body IR without modifying legacy method or adoption tables.
    fn record_body_ir_derived_methods(&mut self, owner: &str, adoption: &ResolvedTraitAdoption) {
        let arguments: Vec<_> = adoption
            .info
            .type_params
            .iter()
            .cloned()
            .zip(adoption.args.iter().cloned())
            .collect();
        let methods = self
            .type_info
            .declarations
            .body_ir_derived_methods
            .entry(owner.to_string())
            .or_default();
        for method in adoption.info.methods.values() {
            let Some(identity) = &method.identity else {
                continue;
            };
            if methods.iter().any(|retained| &retained.method == identity) {
                continue;
            }
            methods.push(crate::typechecker::type_info::BodyIrDerivedMethod {
                method: identity.clone(),
                has_default: method.has_body,
                type_arguments: arguments.clone(),
            });
        }
        methods.sort_by(|left, right| left.method.cmp(&right.method));
    }

    /// Snapshot checked nominal adoptions independently of method slots, preserving empty marker protocols.
    ///
    /// Only already proven symbol or provider-member identities are retained. Missing identity metadata grants no
    /// adoption fact; legacy conformance and derive tables remain unchanged.
    pub(super) fn record_body_ir_trait_adoptions(&mut self, owner: &str, adoptions: &[ResolvedTraitAdoption]) {
        let mut retained = Vec::new();
        for adoption in adoptions {
            let Some(trait_identity) = self.body_ir_trait_adoption_identity(adoption) else {
                continue;
            };
            let methods = self.body_ir_adoption_method_identities(adoption);
            let fact = super::type_info::BodyIrCheckedTraitAdoption {
                fields: self.body_ir_required_fields(owner, adoption, &trait_identity),
                trait_identity,
                arguments: adoption.args.clone(),
                methods,
                span: adoption.span,
            };
            if !retained.contains(&fact) {
                retained.push(fact);
            }
        }
        self.type_info
            .declarations
            .body_ir_trait_adoptions
            .insert(owner.to_owned(), retained);
    }

    /// Retain only stored field identities already proven by required-field conformance; absent metadata grants no
    /// projection authority. Inherited class fields retain their original declaring identities.
    pub(super) fn body_ir_required_fields(
        &self,
        owner: &str,
        adoption: &ResolvedTraitAdoption,
        trait_identity: &CanonicalSymbolId,
    ) -> Vec<incan_semantics_core::body_ir::TraitFieldImplementation> {
        let fields = match self.lookup_type_info(owner) {
            Some(TypeInfo::Model(info)) => &info.fields,
            Some(TypeInfo::Class(info)) => &info.fields,
            _ => return Vec::new(),
        };
        let mut traits = vec![(trait_identity, &adoption.info)];
        for (name, _) in self.supertrait_closure.get(&adoption.name).into_iter().flatten() {
            let Some(identity) = self
                .symbols
                .lookup(name)
                .and_then(|symbol| self.symbols.identity_of(symbol))
            else {
                continue;
            };
            let Some(info) = self.lookup_trait_info(name) else {
                continue;
            };
            traits.push((identity, info));
        }
        let mut bindings = traits
            .into_iter()
            .flat_map(|(identity, info)| {
                info.requires.iter().filter_map(move |(name, _)| {
                    Some(incan_semantics_core::body_ir::TraitFieldImplementation {
                        requirement: Self::synthetic_member_identity(identity, name, SemanticSourceTargetKind::Field),
                        implementation: fields.get(name)?.identity.clone()?,
                    })
                })
            })
            .collect::<Vec<_>>();
        bindings.sort_by(|left, right| left.requirement.cmp(&right.requirement));
        bindings.dedup();
        bindings
    }

    /// Retain the complete checked slot set, distinguishing a real marker from incomplete imported metadata.
    pub(super) fn body_ir_adoption_method_identities(
        &self,
        adoption: &ResolvedTraitAdoption,
    ) -> Option<Vec<CanonicalSymbolId>> {
        if let Some(method) = self.derive_callable_slot(&adoption.name, &adoption.args, adoption.module_path.as_deref())
        {
            return Some(vec![method.info.identity?]);
        }
        let mut identities = adoption
            .info
            .methods
            .iter()
            .map(|(name, method)| {
                self.type_info
                    .traits
                    .method_identities
                    .get(&(adoption.name.clone(), name.clone()))
                    .cloned()
                    .or_else(|| method.identity.clone())
            })
            .collect::<Option<Vec<_>>>()?;
        identities.sort();
        identities.dedup();
        Some(identities)
    }

    /// Read the selected declaration identity through the same checked binding that supplied trait metadata.
    /// Hidden derive-bundle bindings resolve through their authenticated provider member rather than their alias.
    pub(super) fn body_ir_trait_adoption_identity(
        &mut self,
        adoption: &ResolvedTraitAdoption,
    ) -> Option<CanonicalSymbolId> {
        let identity = self
            .symbols
            .lookup(&adoption.name)
            .and_then(|symbol| self.symbols.identity_of(symbol));
        if let Some(identity) = identity.filter(|identity| identity.kind == SemanticSourceTargetKind::Trait) {
            return Some(identity.clone());
        }
        let path = self.derive_trait_path(&adoption.name);
        let (name, module) = path.split_last()?;
        if module.is_empty() {
            return None;
        }
        self.dependency_member_identity(&ImportPath::simple(module.to_vec()), name)
            .or_else(|| self.loaf_member_identity(module, name))
            .filter(|identity| identity.kind == SemanticSourceTargetKind::Trait)
    }

    /// Return the first `@derive` span for diagnostics tied to synthetic derive adoptions.
    fn first_derive_span(decorators: &[Spanned<Decorator>]) -> Span {
        decorators
            .iter()
            .find(|decorator| decorators::from_str(decorator.node.name.as_str()) == Some(DecoratorId::Derive))
            .map(|decorator| decorator.span)
            .unwrap_or_default()
    }

    /// Recursively collect abstract trait properties after applying adoption-time type arguments.
    pub(super) fn collect_instantiated_trait_abstract_property_entries(
        &self,
        trait_name: &str,
        trait_info: &TraitInfo,
        trait_args: &[ResolvedType],
        seen: &mut HashSet<String>,
        out: &mut Vec<(String, String, PropertyInfo)>,
    ) {
        let key = format!(
            "{trait_name}<{}>",
            trait_args
                .iter()
                .map(std::string::ToString::to_string)
                .collect::<Vec<_>>()
                .join(",")
        );
        if !seen.insert(key) {
            return;
        }

        for (property_name, property_info) in &trait_info.properties {
            if !property_info.has_body {
                out.push((property_name.clone(), trait_name.to_string(), property_info.clone()));
            }
        }

        for supertrait in &trait_info.supertraits {
            let (supertrait_name, supertrait_args) = (self.bound_name_here(supertrait), &supertrait.type_args);
            let Some(supertrait_info) = self.lookup_semantic_trait_info(&supertrait_name) else {
                continue;
            };
            let instantiated = self.instantiate_trait_info(supertrait_info, supertrait_args);
            self.collect_instantiated_trait_abstract_property_entries(
                &supertrait_name,
                &instantiated,
                supertrait_args,
                seen,
                out,
            );
        }
    }

    /// Collect all methods from an instantiated trait and its supertraits with type arguments applied.
    pub(super) fn collect_instantiated_trait_method_entries(
        &self,
        trait_name: &str,
        trait_info: &TraitInfo,
        trait_args: &[ResolvedType],
        origin_module_path: Option<&[String]>,
        seen: &mut HashSet<String>,
        out: &mut Vec<TraitMethodEntry>,
    ) {
        let key = format!(
            "{trait_name}<{}>",
            trait_args
                .iter()
                .map(std::string::ToString::to_string)
                .collect::<Vec<_>>()
                .join(",")
        );
        if !seen.insert(key) {
            return;
        }

        if let Some(method) = self.derive_callable_slot(trait_name, trait_args, origin_module_path) {
            out.push(method);
        }
        for (method_name, method_info) in &trait_info.methods {
            out.push(TraitMethodEntry {
                method_name: method_name.clone(),
                origin_trait: trait_name.to_string(),
                origin_type_args: trait_args.to_vec(),
                origin_module_path: origin_module_path.map(<[String]>::to_vec),
                implementation_type_params: Vec::new(),
                info: method_info.clone(),
            });
        }

        for supertrait in &trait_info.supertraits {
            let (supertrait_name, supertrait_args) = (self.bound_name_here(supertrait), &supertrait.type_args);
            let Some(supertrait_info) = self.supertrait_info_for_methods(&supertrait_name) else {
                continue;
            };
            let instantiated = self.instantiate_trait_info(&supertrait_info, supertrait_args);
            self.collect_instantiated_trait_method_entries(
                &supertrait_name,
                &instantiated,
                supertrait_args,
                origin_module_path,
                seen,
                out,
            );
        }
    }

    /// Project the authenticated standard trait application to its one checker-defined member.
    pub(in crate::typechecker) fn derive_callable_slot(
        &self,
        trait_name: &str,
        args: &[ResolvedType],
        module_path: Option<&[String]>,
    ) -> Option<TraitMethodEntry> {
        let [ResolvedType::Function(params, result)] = args else {
            return None;
        };
        let owner = self
            .symbols
            .module_type_identity(trait_name)
            .cloned()
            .or_else(|| {
                let (path, name) = self.resolve_bound_trait_path(trait_name)?;
                self.package_trait_declaration(module_path.unwrap_or(&path), &name)
            })
            .or_else(|| {
                let module_path = module_path.filter(|path| callables::module_path_matches(path))?;
                self.package_trait_declaration(module_path, callables::NAME)
            })?;
        if owner.kind != SemanticSourceTargetKind::Trait
            || owner.declaration_name != callables::NAME
            || !self
                .standard_declaring_module(&owner)
                .is_some_and(|path| callables::module_path_matches(&path))
        {
            return None;
        }
        let method_name = callables::METHOD_NAME;
        let identity = Self::synthetic_member_identity(&owner, method_name, SemanticSourceTargetKind::Method);
        Some(TraitMethodEntry {
            method_name: method_name.to_owned(),
            origin_trait: trait_name.to_owned(),
            origin_type_args: args.to_vec(),
            origin_module_path: self.standard_declaring_module(&owner),
            implementation_type_params: Vec::new(),
            info: MethodInfo {
                read_decorators: Vec::new(),
                identity: Some(identity),
                scope: crate::symbols::MethodScope::Public,
                owner: None,
                type_params: Vec::new(),
                type_param_bounds: HashMap::new(),
                type_param_bound_details: HashMap::new(),
                trait_target: None,
                receiver: Some(Receiver::Immutable),
                params: params.clone(),
                return_type: result.as_ref().clone(),
                is_async: false,
                has_body: false,
                alias_of: None,
                made_private: None,
            },
        })
    }

    /// Identify the generated method through its canonical standard owner scope.
    pub(super) fn derived_callable_slot(&self, identity: &CanonicalSymbolId) -> bool {
        let Some(path) = self.standard_declaring_module(identity) else {
            return false;
        };
        if !callables::module_path_matches(&path) {
            return false;
        }
        let derived = |owner: &CanonicalSymbolId| {
            Self::synthetic_member_identity(owner, callables::METHOD_NAME, SemanticSourceTargetKind::Method)
                == *identity
        };
        self.symbols.module_type_identity(callables::NAME).is_some_and(derived)
            || self
                .package_trait_declaration(&path, callables::NAME)
                .as_ref()
                .is_some_and(derived)
    }

    /// Return the declaration a supertrait name gives method lookup: its visible or semantic declaration, or, when
    /// that is missing or a compiler stub without methods, the builtin trait's standard package declaration
    /// once [`Self::load_supertrait_sources`] has loaded it. An adopter of `Ord` that imports only `Ord`
    /// reaches the `__ne__` default of its `Eq` supertrait this way (#1561).
    pub(super) fn supertrait_info_for_methods(&self, name: &str) -> Option<TraitInfo> {
        self.supertrait_info_for_methods_ref(name).cloned()
    }

    /// Borrow the same authoritative trait default table used by method lookup. Ownership contract authentication
    /// reads the selected method identity without copying the complete trait's methods and bounds.
    pub(in crate::typechecker) fn supertrait_info_for_methods_ref(&self, name: &str) -> Option<&TraitInfo> {
        let semantic = self.lookup_semantic_trait_info(name);
        if semantic.is_some_and(|info| !info.methods.is_empty()) {
            return semantic;
        }
        self.standard_traits.get(name).or(semantic)
    }

    /// Admit the exact published declarations reached by the trait hierarchy for method lookup and lowering.
    ///
    /// A standard trait names its other supertraits in the module that declares it, as `Reconstruct` names `Walk`
    /// in `std.reflection`. `owner` is the trait whose supertraits these are; a supertrait that is no builtin trait
    /// loads from its standard namer's module into the same standard trait registry (#4308).
    pub(in crate::typechecker) fn load_supertrait_sources(
        &mut self,
        owner: Option<&TraitInfo>,
        supertraits: &[(String, Vec<ResolvedType>)],
    ) {
        let named_in = owner.and_then(|info| self.standard_trait_declaring_module(info));
        let mut pending = supertraits
            .iter()
            .map(|(name, _)| (name.clone(), named_in.clone()))
            .collect::<Vec<_>>();
        let mut seen = HashSet::new();
        while let Some((name, named_in)) = pending.pop() {
            if !seen.insert(name.clone()) {
                continue;
            }
            let standard = if name.starts_with("pub::") {
                self.load_published_supertrait(&name);
                None
            } else {
                self.standard_trait(&name)
                    .or_else(|| named_in.and_then(|module| self.standard_supertrait(&module, &name)))
            };
            let semantic = self.lookup_semantic_trait_info(&name).cloned();
            for info in standard.iter().chain(semantic.iter()) {
                let module = self.standard_trait_declaring_module(info);
                pending.extend(
                    info.supertraits
                        .iter()
                        .map(|supertrait| (self.bound_name_here(supertrait), module.clone())),
                );
            }
        }
    }

    /// Admit an imported trait edge through its selected public root projection or the exact authored module.
    /// The public projection selects the same checked declaration as an explicit import, including Loaves whose
    /// checked interface carries only root rows.
    fn load_published_supertrait(&mut self, key: &str) {
        if self.dependency_module_traits.contains_key(key) {
            return;
        }
        let Some((path, name)) = self.resolve_bound_trait_path(key) else {
            return;
        };
        let info = match path.as_slice() {
            [_, _] => self.loaf_trait(&path, &name),
            [_, library, ..] => self.authored_supertrait(library, &path, &name),
            _ => None,
        };
        if let Some(info) = info {
            self.dependency_module_traits.insert(key.to_owned(), info);
        }
    }

    /// Build the physical declaration named by a published package edge that reaches a non-root module.
    fn authored_supertrait(&self, library: &str, path: &[String], name: &str) -> Option<TraitInfo> {
        let identity = self.package_trait_declaration(path, name)?;
        let incan_semantics_core::SymbolOrigin::Package { module_path, .. } = &identity.origin else {
            return None;
        };
        let declaration =
            crate::library_manifest::declaration_records::qualified_name(module_path, &identity.declaration_name);
        match self.build_authored_layout(library, &declaration)? {
            crate::symbols::SymbolKind::Trait(info) => Some(info),
            _ => None,
        }
    }

    /// Load a standard trait's supertrait that is no builtin trait from the standard module that names it, when that
    /// declaration is itself a standard trait.
    fn standard_supertrait(&mut self, module: &[String], name: &str) -> Option<TraitInfo> {
        let info = self.loaf_trait(module, name)?;
        self.standard_trait_declaring_module(&info)?;
        self.standard_traits.insert(name.to_owned(), info.clone());
        Some(info)
    }

    /// The standard module that declares a trait's slots, or `None` for a trait outside the standard packages.
    pub(in crate::typechecker) fn standard_trait_declaring_module(&self, info: &TraitInfo) -> Option<Vec<String>> {
        info.methods
            .values()
            .filter_map(|method| method.identity.as_ref())
            .find_map(|identity| self.standard_declaring_module(identity))
    }

    /// Collect all properties from an instantiated trait and its supertraits with type arguments applied.
    pub(super) fn collect_instantiated_trait_property_entries(
        &self,
        trait_name: &str,
        trait_info: &TraitInfo,
        trait_args: &[ResolvedType],
        seen: &mut HashSet<String>,
        out: &mut Vec<(String, String, PropertyInfo)>,
    ) {
        let key = format!(
            "{trait_name}<{}>",
            trait_args
                .iter()
                .map(std::string::ToString::to_string)
                .collect::<Vec<_>>()
                .join(",")
        );
        if !seen.insert(key) {
            return;
        }

        for (property_name, property_info) in &trait_info.properties {
            out.push((property_name.clone(), trait_name.to_string(), property_info.clone()));
        }

        for supertrait in &trait_info.supertraits {
            let (supertrait_name, supertrait_args) = (self.bound_name_here(supertrait), &supertrait.type_args);
            let Some(supertrait_info) = self.lookup_semantic_trait_info(&supertrait_name) else {
                continue;
            };
            let instantiated = self.instantiate_trait_info(supertrait_info, supertrait_args);
            self.collect_instantiated_trait_property_entries(
                &supertrait_name,
                &instantiated,
                supertrait_args,
                seen,
                out,
            );
        }
    }

    /// Return all trait-backed method entries required by one resolved adoption.
    pub(super) fn trait_method_entries_for_adoption(&self, adoption: &ResolvedTraitAdoption) -> Vec<TraitMethodEntry> {
        let mut entries = Vec::new();
        let mut seen = HashSet::new();
        self.collect_instantiated_trait_method_entries(
            &adoption.name,
            &adoption.info,
            &adoption.args,
            adoption.module_path.as_deref(),
            &mut seen,
            &mut entries,
        );
        entries
    }
}

/// Return whether an earlier field name is an ASCII identifier that the lexer would admit as a declaration name.
fn valid_earlier_field_name(name: &str) -> bool {
    let mut characters = name.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
        && incan_syntax::lexer::keyword_id(name).is_none()
}
