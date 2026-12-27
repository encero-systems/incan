//! Active type parameter bounds, bound identity and implication, and nominal and primitive trait bounds.

use super::{
    DeriveId, HashMap, ResolvedType, SymbolKind, TraitId, TypeBoundInfo, TypeChecker, TypeInfo, builtin_traits,
    derives, numerics, substitute_resolved_type,
};
use crate::ast::BinaryOp;
use crate::library_manifest::declaration_records::qualified_name;
use crate::typechecker::check_expr::binary_operator_dunder;
use incan_lang::lang::stdlib;
use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind, SymbolOrigin};

impl TypeChecker {
    /// Return the active generic placeholder name represented by `ty`.
    pub(in crate::typechecker) fn active_type_param_name<'a>(&self, ty: &'a ResolvedType) -> Option<&'a str> {
        let name = match ty {
            ResolvedType::TypeVar(name) | ResolvedType::Named(name) => name,
            _ => return None,
        };
        self.current_type_param_bound_details
            .iter()
            .rev()
            .any(|frame| frame.contains_key(name))
            .then_some(name.as_str())
    }

    /// Return the declared bounds of the active type parameter `name` from the innermost frame that declares it.
    ///
    /// This is the only reading of the bound frames: an outer frame's parameter of the same name is shadowed, so its
    /// bounds grant no trait, method or native-call authority inside the inner declaration.
    pub(in crate::typechecker) fn innermost_type_param_bounds(&self, name: &str) -> Option<&[TypeBoundInfo]> {
        self.current_type_param_bound_details
            .iter()
            .rev()
            .find_map(|frame| frame.get(name))
            .map(Vec::as_slice)
    }

    /// Whether the checker sees every method the bounds of the active type parameter `placeholder_name` give it: each
    /// bound names a trait whose declaration it has, or the `Callable` trait (#1561).
    ///
    /// A bound on a Rust trait, or on a trait the checker cannot resolve, may declare methods the checker does not
    /// know, so a method call through such a parameter is left to the Rust compiler.
    pub(in crate::typechecker) fn active_type_param_bounds_are_visible(&self, placeholder_name: &str) -> bool {
        let Some(bounds) = self.innermost_type_param_bounds(placeholder_name) else {
            return false;
        };
        bounds
            .iter()
            .all(|bound| self.lookup_trait_adoption_info(bound).is_some() || self.is_callable_bound(bound))
    }

    /// Whether a trait a bound of the active type parameter `placeholder_name` names, or one of its supertraits,
    /// declares a member called `member`: a method, a method alias or a property (#1561).
    ///
    /// A method call through such a bound that does not resolve failed for a reason reported where it arises (two
    /// supertraits that disagree on the member), not because no bound declares it.
    pub(in crate::typechecker) fn active_type_param_bound_declares_member(
        &self,
        placeholder_name: &str,
        member: &str,
    ) -> bool {
        let Some(bounds) = self.innermost_type_param_bounds(placeholder_name) else {
            return false;
        };
        let declares = |info: &crate::symbols::TraitInfo| {
            info.methods.contains_key(member)
                || info.method_aliases.contains_key(member)
                || info.properties.contains_key(member)
        };
        bounds.iter().any(|bound| {
            self.lookup_trait_adoption_info(bound).is_some_and(declares)
                || self
                    .semantic_supertrait_closure(&bound.name)
                    .iter()
                    .any(|(name, _)| self.lookup_semantic_trait_info(name).is_some_and(declares))
        })
    }

    /// Check whether an active generic placeholder already carries the bound required by a nested generic call.
    pub(in crate::typechecker) fn active_type_param_satisfies_bound_info(
        &self,
        placeholder_name: &str,
        required: &TypeBoundInfo,
        bindings: &HashMap<String, ResolvedType>,
    ) -> bool {
        self.active_type_param_matches_bound(placeholder_name, required, bindings, false)
    }

    /// Accept only bounds established by the declaration when checking a nominal or package boundary.
    pub(in crate::typechecker) fn active_type_param_declares_bound_info(
        &self,
        placeholder_name: &str,
        required: &TypeBoundInfo,
        bindings: &HashMap<String, ResolvedType>,
    ) -> bool {
        self.active_type_param_matches_bound(placeholder_name, required, bindings, true)
    }

    /// Match the exact bound in the innermost binder's frame, with the caller-selected authority over body facts.
    fn active_type_param_matches_bound(
        &self,
        placeholder_name: &str,
        required: &TypeBoundInfo,
        bindings: &HashMap<String, ResolvedType>,
        declared_only: bool,
    ) -> bool {
        self.innermost_type_param_bounds(placeholder_name)
            .is_some_and(|bounds| {
                bounds
                    .iter()
                    .filter(|active| !declared_only || !active.inferred)
                    .any(|active| self.type_bound_implies_bound_info(active, required, &HashMap::new(), bindings))
            })
    }

    /// Identify the declared source trait behind a supplied body requirement, even through an import alias.
    pub(in crate::typechecker) fn callable_body_bound_trait(&self, bound: &TypeBoundInfo) -> Option<TraitId> {
        let trait_id = builtin_traits::from_str(Self::type_bound_source_name(bound))?;
        (bound.type_args.is_empty()
            && matches!(
                trait_id,
                TraitId::Clone
                    | TraitId::Debug
                    | TraitId::PartialEq
                    | TraitId::PartialOrd
                    | TraitId::Eq
                    | TraitId::Hash
            )
            && self.bound_is_builtin_trait(bound, trait_id))
        .then_some(trait_id)
    }

    /// Identify the checked standard trait's arithmetic operator when an unbounded generic body can use it.
    ///
    /// An importing source module can retain the declaration's identity without having the trait in scope. Read that
    /// declaration's named signature when this activation has not loaded its methods.
    pub(in crate::typechecker) fn callable_arithmetic_bound_operator(&self, bound: &TypeBoundInfo) -> Option<BinaryOp> {
        let module_path = bound.module_path.as_deref()?;
        if bound.type_args.len() != 2 || !module_path.first().is_some_and(|root| root == stdlib::STDLIB_ROOT) {
            return None;
        }
        let operator = |method: &str| {
            [BinaryOp::Add, BinaryOp::Sub, BinaryOp::Mul]
                .into_iter()
                .find(|&op| binary_operator_dunder(op) == Some(method))
        };
        let name = Self::type_bound_source_name(bound);
        let key = format!("{}.{name}", module_path.join("."));
        let visible = self.dependency_module_traits.get(&key).or_else(|| {
            self.checked_stdlib_trait_path(&bound.name)
                .filter(|path| {
                    path.split_last()
                        .is_some_and(|(item, owner)| item == name && owner == module_path)
                })
                .and_then(|_| self.lookup_semantic_trait_info(&bound.name))
        });
        if let Some(info) = visible {
            if info.type_params.len() != 2 || info.methods.len() != 1 {
                return None;
            }
            return info.methods.keys().next().and_then(|method| operator(method));
        }

        let (loaf, module) = self.loaf_module(module_path)?;
        let declaration = qualified_name(&module, name);
        let SymbolKind::Trait(info) = self.build_authored_layout(&loaf, &declaration)? else {
            return None;
        };
        if info.type_params.len() != 2 || info.methods.len() != 1 {
            return None;
        }
        info.methods.keys().next().and_then(|method| operator(method))
    }

    /// An executable's modules and a library's own source share requirements through their checked declarations.
    pub(in crate::typechecker) fn callable_source_is_in_current_project(&self, identity: &CanonicalSymbolId) -> bool {
        match &identity.origin {
            SymbolOrigin::Module(_) => true,
            SymbolOrigin::Package { library, .. } => self.symbols.package_identity() == Some(library.as_str()),
            SymbolOrigin::RustCrate(_) | SymbolOrigin::Builtin => false,
        }
    }

    /// Return whether an active type parameter explicitly or transitively carries one builtin trait bound.
    pub(in crate::typechecker) fn active_type_param_satisfies_builtin_bound(
        &self,
        placeholder_name: &str,
        required: TraitId,
    ) -> bool {
        let required = TypeBoundInfo {
            name: builtin_traits::as_str(required).to_string(),
            source_name: None,
            type_args: Vec::new(),
            module_path: None,
            implementation_type_params: Vec::new(),
            inferred: false,
        };
        self.active_type_param_satisfies_bound_info(placeholder_name, &required, &HashMap::new())
    }

    /// Return the resolved source trait item name for a bound, falling back to the visible spelling.
    pub(in crate::typechecker) fn type_bound_source_name(bound: &TypeBoundInfo) -> &str {
        bound
            .source_name
            .as_deref()
            .unwrap_or_else(|| bound.name.rsplit('.').next().unwrap_or(bound.name.as_str()))
    }

    /// Return whether a checked bound names the builtin trait `trait_id`: the stdlib declaration, imported under any
    /// spelling, or the builtin's own name with no import or local trait claiming it.
    pub(in crate::typechecker) fn bound_is_builtin_trait(&self, bound: &TypeBoundInfo, trait_id: TraitId) -> bool {
        let is_builtin_name = |name: &str| builtin_traits::from_str(name) == Some(trait_id);
        if bound.name.starts_with("pub::") && builtin_traits::from_bound_str(&bound.name) == Some(trait_id) {
            return true;
        }
        if let Some(module_path) = &bound.module_path {
            let name = Self::type_bound_source_name(bound);
            let qualified = if module_path.first().map(String::as_str) == Some("pub") {
                format!("{}::{name}", module_path.join("::"))
            } else {
                format!("{}.{name}", module_path.join("."))
            };
            return builtin_traits::from_bound_str(&qualified) == Some(trait_id);
        }
        match self.import_binding_path(&bound.name) {
            Some(path) => {
                let qualified = if path.first().map(String::as_str) == Some("pub") {
                    path.join("::")
                } else {
                    path.join(".")
                };
                builtin_traits::from_bound_str(&qualified) == Some(trait_id)
            }
            None => {
                is_builtin_name(Self::type_bound_source_name(bound))
                    && (!matches!(
                        self.lookup_symbol(&bound.name).map(|symbol| &symbol.kind),
                        Some(SymbolKind::Trait(_))
                    ) || self
                        .symbols
                        .lookup(&bound.name)
                        .and_then(|symbol| self.symbols.identity_of(symbol))
                        .is_some_and(|identity| identity.origin == incan_semantics_core::SymbolOrigin::Builtin))
            }
        }
    }

    /// Return the canonical source identity for a checked trait bound when it can be resolved.
    pub(super) fn type_bound_identity(&self, bound: &TypeBoundInfo) -> Option<(Vec<String>, String)> {
        if let Some(module_path) = &bound.module_path {
            return Some((module_path.clone(), Self::type_bound_source_name(bound).to_string()));
        }
        let (module_path, resolved_name) = self.resolve_bound_trait_path(&bound.name)?;
        Some((module_path, bound.source_name.clone().unwrap_or(resolved_name)))
    }

    /// Return whether two bound records identify the same trait, accounting for import aliases.
    pub(in crate::typechecker) fn type_bound_names_match(&self, left: &TypeBoundInfo, right: &TypeBoundInfo) -> bool {
        if let Some(trait_id) = builtin_traits::from_str(Self::type_bound_source_name(left))
            && self.bound_is_builtin_trait(left, trait_id)
            && self.bound_is_builtin_trait(right, trait_id)
        {
            return true;
        }
        match (self.type_bound_identity(left), self.type_bound_identity(right)) {
            (Some(left), Some(right)) => {
                if left == right {
                    return true;
                }
                self.bound_trait_declaration_key(left) == self.bound_trait_declaration_key(right)
            }
            (Some(_), None) | (None, Some(_)) => false,
            (None, None) => {
                left.name == right.name && Self::type_bound_source_name(left) == Self::type_bound_source_name(right)
            }
        }
    }

    /// Project a retained trait path to the exact owning declaration. A package-qualified path already names its
    /// library and declaring module, including while that package is being built and has no installed manifest.
    pub(super) fn bound_trait_declaration_key(&self, (path, name): (Vec<String>, String)) -> (SymbolOrigin, String) {
        if let Some(identity) = self
            .loaf_member_identity(&path, &name)
            .or_else(|| self.dependency_member_identity(&crate::ast::ImportPath::simple(path.clone()), &name))
            .or_else(|| self.package_trait_declaration(&path, &name))
            .filter(|identity| identity.kind == SemanticSourceTargetKind::Trait)
        {
            return (identity.origin, identity.declaration_name);
        }
        let origin = match path.as_slice() {
            [root, library, module_path @ ..] if root == super::super::PUBLIC_LIBRARY_NAMESPACE => {
                SymbolOrigin::Package {
                    library: library.clone(),
                    module_path: module_path.to_vec(),
                }
            }
            _ => SymbolOrigin::Module(path),
        };
        (origin, name)
    }

    /// Compare active and required trait arguments in their respective scopes. Each substitution belongs to only
    /// one declaration, so reusing a binder name across declarations cannot rewrite the other side.
    fn type_bound_args_match(
        &self,
        active: &TypeBoundInfo,
        required: &TypeBoundInfo,
        active_bindings: &HashMap<String, ResolvedType>,
        required_bindings: &HashMap<String, ResolvedType>,
    ) -> bool {
        if required.type_args.is_empty() {
            return true;
        }
        active.type_args.len() == required.type_args.len()
            && active
                .type_args
                .iter()
                .zip(&required.type_args)
                .all(|(actual, expected)| {
                    let actual = substitute_resolved_type(actual, active_bindings);
                    let expected = substitute_resolved_type(expected, required_bindings);
                    self.types_compatible(&actual, &expected)
                })
    }

    /// Return whether one checked bound directly or transitively guarantees another bound.
    pub(in crate::typechecker) fn type_bound_implies_bound_info(
        &self,
        active: &TypeBoundInfo,
        required: &TypeBoundInfo,
        active_bindings: &HashMap<String, ResolvedType>,
        required_bindings: &HashMap<String, ResolvedType>,
    ) -> bool {
        use incan_lang::interop::capabilities::{CallableReceiver, callable_receiver};

        if let Some(expected) = CallableReceiver::from_requirement(&required.name) {
            return callable_receiver(&active.name)
                .or_else(|| CallableReceiver::from_requirement(&active.name))
                .is_some_and(|supplied| supplied <= expected);
        }
        if let (Some(supplied), Some(expected)) = (callable_receiver(&active.name), callable_receiver(&required.name)) {
            return supplied <= expected
                && self.type_bound_args_match(active, required, active_bindings, required_bindings);
        }
        if self.type_bound_names_match(active, required)
            && self.type_bound_args_match(active, required, active_bindings, required_bindings)
        {
            return true;
        }
        if self.builtin_comparison_bound_implies(active, required) {
            return true;
        }
        if self.builtin_derive_bound(&active.name) == Some(DeriveId::Copy)
            && self.bound_is_builtin_trait(required, TraitId::Clone)
        {
            return true;
        }

        let Some(active_trait) = self.lookup_semantic_trait_info(&active.name) else {
            return false;
        };
        let active_args = active
            .type_args
            .iter()
            .map(|arg| substitute_resolved_type(arg, active_bindings))
            .collect::<Vec<_>>();
        if active_args.len() != active_trait.type_params.len() {
            return false;
        }
        let substitutions = crate::resolved_type_subst::type_param_subst_map(&active_trait.type_params, &active_args);
        self.semantic_supertrait_closure(&active.name)
            .into_iter()
            .any(|(name, type_args)| {
                let (module_path, resolved_name) = self.resolve_bound_trait_path(&name).unzip();
                let candidate = TypeBoundInfo {
                    name,
                    source_name: resolved_name,
                    type_args: type_args
                        .iter()
                        .map(|arg| substitute_resolved_type(arg, &substitutions))
                        .collect(),
                    module_path,
                    implementation_type_params: Vec::new(),
                    inferred: false,
                };
                self.type_bound_names_match(&candidate, required)
                    && self.type_bound_args_match(&candidate, required, &HashMap::new(), required_bindings)
            })
    }

    /// Whether a bound on the builtin `Eq` or `Ord` implies the builtin bound `required`, as Rust's `Eq: PartialEq` and
    /// `Ord: Eq + PartialOrd` do (#1561).
    ///
    /// A module that names the builtin without importing it binds a stub that declares no supertraits, so `T with Ord`
    /// did not meet a callee's `T with Eq`, although the native Rust bound does. The relation is the one the derive
    /// table records for `@derive(Eq)` and `@derive(Ord)`, which bring exactly those traits with them.
    pub(super) fn builtin_comparison_bound_implies(&self, active: &TypeBoundInfo, required: &TypeBoundInfo) -> bool {
        let Some(active_derive) = [TraitId::Eq, TraitId::Ord]
            .into_iter()
            .find(|trait_id| self.bound_is_builtin_trait(active, *trait_id))
            .and_then(|trait_id| derives::from_str(builtin_traits::as_str(trait_id)))
        else {
            return false;
        };
        derives::implied_derives(active_derive).iter().any(|implied| {
            builtin_traits::from_str(derives::as_str(*implied))
                .is_some_and(|trait_id| self.bound_is_builtin_trait(required, trait_id))
        })
    }

    /// Check whether `ty` satisfies a nominal trait bound `bound_trait` under RFC 042 semantics.
    pub(super) fn type_satisfies_nominal_trait_bound(&self, ty: &ResolvedType, bound_trait: &str) -> bool {
        match ty {
            ResolvedType::Never
            | ResolvedType::Unknown
            | ResolvedType::TypeVar(_)
            | ResolvedType::RustPath(_)
            | ResolvedType::Trait(_)
            | ResolvedType::CallSiteInfer => true,
            ResolvedType::Named(type_name) => {
                if self.lookup_semantic_trait_info(type_name).is_some() {
                    self.trait_is_supertrait_of(type_name, bound_trait)
                } else {
                    self.type_implements_trait(type_name, bound_trait)
                }
            }
            ResolvedType::Generic(type_name, _args) => {
                if self.lookup_semantic_trait_info(type_name).is_some() {
                    self.trait_is_supertrait_of(type_name, bound_trait)
                } else if self.lookup_semantic_type_info(type_name).is_some() {
                    self.type_implements_trait(type_name, bound_trait)
                } else {
                    false
                }
            }
            ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) | ResolvedType::TypeToken(inner) => {
                self.type_satisfies_nominal_trait_bound(inner, bound_trait)
            }
            ResolvedType::Int
            | ResolvedType::Float
            | ResolvedType::Numeric(_)
            | ResolvedType::Bool
            | ResolvedType::Str
            | ResolvedType::Bytes
            | ResolvedType::FrozenStr
            | ResolvedType::FrozenBytes
            | ResolvedType::Unit
            | ResolvedType::Tuple(_)
            | ResolvedType::FrozenList(_)
            | ResolvedType::FrozenSet(_)
            | ResolvedType::FrozenDict(_, _)
            | ResolvedType::Function(_, _)
            | ResolvedType::SelfType => false,
        }
    }

    /// Return whether a nominal type satisfies a trait bound with exact expected trait arguments.
    pub(super) fn type_satisfies_nominal_trait_bound_with_args(
        &self,
        ty: &ResolvedType,
        bound: &TypeBoundInfo,
        expected_args: &[ResolvedType],
    ) -> bool {
        match ty {
            ResolvedType::Never
            | ResolvedType::Unknown
            | ResolvedType::TypeVar(_)
            | ResolvedType::RustPath(_)
            | ResolvedType::Trait(_)
            | ResolvedType::CallSiteInfer => true,
            ResolvedType::Named(type_name) => {
                self.type_implements_trait_with_args(type_name, &[], bound, expected_args)
            }
            ResolvedType::Generic(type_name, type_args) => {
                self.type_implements_trait_with_args(type_name, type_args, bound, expected_args)
            }
            ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) | ResolvedType::TypeToken(inner) => {
                self.type_satisfies_nominal_trait_bound_with_args(inner, bound, expected_args)
            }
            ResolvedType::Int
            | ResolvedType::Float
            | ResolvedType::Numeric(_)
            | ResolvedType::Bool
            | ResolvedType::Str
            | ResolvedType::Bytes
            | ResolvedType::FrozenStr
            | ResolvedType::FrozenBytes
            | ResolvedType::Unit
            | ResolvedType::Tuple(_)
            | ResolvedType::FrozenList(_)
            | ResolvedType::FrozenSet(_)
            | ResolvedType::FrozenDict(_, _)
            | ResolvedType::Function(_, _)
            | ResolvedType::SelfType => false,
        }
    }

    /// Check a concrete model/class adoption list for a matching generic trait instantiation.
    fn type_implements_trait_with_args(
        &self,
        type_name: &str,
        concrete_type_args: &[ResolvedType],
        bound: &TypeBoundInfo,
        expected_args: &[ResolvedType],
    ) -> bool {
        let Some(info) = self.lookup_semantic_type_info(type_name) else {
            return false;
        };
        let (owner_type_params, adoptions, derives) = match info {
            TypeInfo::Model(model) => (
                model.type_params.as_slice(),
                model.trait_adoptions.as_slice(),
                Some(model.derives.as_slice()),
            ),
            TypeInfo::Class(class) => (
                class.type_params.as_slice(),
                class.trait_adoptions.as_slice(),
                Some(class.derives.as_slice()),
            ),
            TypeInfo::Enum(en) => (
                en.type_params.as_slice(),
                en.trait_adoptions.as_slice(),
                Some(en.derives.as_slice()),
            ),
            TypeInfo::Newtype(newtype) => (
                newtype.type_params.as_slice(),
                newtype.trait_adoptions.as_slice(),
                Some(newtype.derives.as_slice()),
            ),
            TypeInfo::Builtin | TypeInfo::TypeAlias => return false,
        };

        if expected_args.is_empty()
            && derives.is_some_and(|items| {
                items
                    .iter()
                    .any(|derive| self.builtin_derive_satisfies_trait(derive, &bound.name))
            })
        {
            return true;
        }

        self.visit_nominal_trait_arguments(owner_type_params, adoptions, concrete_type_args, bound, |args| {
            self.trait_args_match(args, expected_args)
        })
    }

    /// Read a nominal's uniquely determined arguments for an applied source trait. Multiple distinct adoptions
    /// leave inference open so a declaration order cannot choose a type parameter.
    pub(in crate::typechecker) fn unique_nominal_trait_arguments(
        &self,
        type_name: &str,
        concrete_type_args: &[ResolvedType],
        bound: &TypeBoundInfo,
    ) -> Option<Vec<ResolvedType>> {
        let (owner_type_params, adoptions) = self.semantic_type_params_and_adoptions(type_name)?;
        let mut selected: Option<Vec<ResolvedType>> = None;
        let ambiguous =
            self.visit_nominal_trait_arguments(owner_type_params, adoptions, concrete_type_args, bound, |candidate| {
                match &selected {
                    Some(previous) => previous != candidate,
                    None => {
                        selected = Some(candidate.to_vec());
                        false
                    }
                }
            });
        if ambiguous { None } else { selected }
    }

    /// Visit each authenticated direct or inherited instantiation of a bound until its consumer accepts one. Checked
    /// nullary applications are complete without reloading the trait signature in the consumer; generic argument
    /// inference and supertrait expansion still read it when needed.
    fn visit_nominal_trait_arguments(
        &self,
        owner_type_params: &[String],
        adoptions: &[TypeBoundInfo],
        concrete_type_args: &[ResolvedType],
        bound: &TypeBoundInfo,
        mut accept: impl FnMut(&[ResolvedType]) -> bool,
    ) -> bool {
        let owner_subst = crate::resolved_type_subst::type_param_subst_map(owner_type_params, concrete_type_args);
        for adoption in adoptions {
            let names_match = self.type_bound_names_match(adoption, bound);
            if names_match && adoption.type_args.is_empty() && bound.type_args.is_empty() {
                if accept(&[]) {
                    return true;
                }
                // A nullary trait has no other instantiation to discover through its supertraits.
                continue;
            }
            // An applied adoption already carries all of its arguments and its declaring trait. A consumer that only
            // imports the adopter needs the trait's parameter list for implicit arguments or supertrait substitution.
            let mut direct_args = adoption
                .type_args
                .iter()
                .map(|arg| substitute_resolved_type(arg, &owner_subst))
                .collect::<Vec<_>>();
            let mut adopted_info = None;
            if adoption.type_args.is_empty() {
                adopted_info = self.lookup_trait_adoption_info(adoption);
                let Some(info) = adopted_info else { continue };
                direct_args.extend(concrete_type_args.iter().take(info.type_params.len()).cloned());
                if direct_args.len() != info.type_params.len() {
                    continue;
                }
            }
            if names_match && accept(&direct_args) {
                return true;
            }
            let Some(adopted_info) = adopted_info.or_else(|| self.lookup_trait_adoption_info(adoption)) else {
                continue;
            };
            if direct_args.len() != adopted_info.type_params.len() {
                continue;
            }

            let subst = crate::resolved_type_subst::type_param_subst_map(&adopted_info.type_params, &direct_args);
            for (supertrait_name, supertrait_args) in self.adoption_supertrait_closure(adoption) {
                let ancestor = crate::typechecker::nominal_type_param_bounds::builtin_bound(&supertrait_name);
                if !self.type_bound_names_match(&ancestor, bound) {
                    continue;
                }
                let instantiated = supertrait_args
                    .iter()
                    .map(|arg| substitute_resolved_type(arg, &subst))
                    .collect::<Vec<_>>();
                if accept(&instantiated) {
                    return true;
                }
            }
        }
        false
    }

    /// Compare instantiated trait arguments using the typechecker's compatibility relation.
    pub(super) fn trait_args_match(&self, actual_args: &[ResolvedType], expected_args: &[ResolvedType]) -> bool {
        actual_args.len() == expected_args.len()
            && actual_args
                .iter()
                .zip(expected_args.iter())
                .all(|(actual, expected)| self.types_compatible(actual, expected))
    }

    /// Return whether a primitive type satisfies a builtin or registry-backed temporary capability bound.
    pub(super) fn primitive_type_satisfies_bound(&self, ty: &ResolvedType, bound: &str) -> bool {
        if bound == derives::as_str(DeriveId::Copy) {
            return self.is_copy_type(ty);
        }
        if let Some(capability) = self.temporary_trait_capability_for_bound(bound)
            && let Some(satisfies) = self.temporary_trait_capability_supports_type(capability, ty)
        {
            return satisfies;
        }

        // Every exact-width numeric type provides what its Rust primitive does: each one clones, copies, displays,
        // debugs, defaults and compares, and the integer types also have total equality, ordering and hashing, which
        // `f32` lacks as `float` does. A value that displays satisfies `Display` (see the display rule).
        let exact_numeric = matches!(ty, ResolvedType::Numeric(_));
        let exact_integer = matches!(ty, ResolvedType::Numeric(id) if numerics::is_integer(*id));
        match builtin_traits::from_str(bound) {
            Some(TraitId::Clone | TraitId::Debug | TraitId::Display) => {
                exact_numeric
                    || matches!(
                        ty,
                        ResolvedType::Int
                            | ResolvedType::Float
                            | ResolvedType::Bool
                            | ResolvedType::Str
                            | ResolvedType::Bytes
                            | ResolvedType::FrozenStr
                            | ResolvedType::FrozenBytes
                            | ResolvedType::Unit
                    )
            }
            Some(TraitId::Default) => {
                exact_numeric
                    || matches!(
                        ty,
                        ResolvedType::Int
                            | ResolvedType::Float
                            | ResolvedType::Bool
                            | ResolvedType::Str
                            | ResolvedType::Bytes
                            | ResolvedType::Unit
                    )
            }
            Some(TraitId::Awaitable) => self.type_satisfies_awaitable_bound(ty, None),
            Some(TraitId::Eq | TraitId::Ord | TraitId::Hash) => {
                exact_integer
                    || matches!(
                        ty,
                        ResolvedType::Int
                            | ResolvedType::Bool
                            | ResolvedType::Str
                            | ResolvedType::Bytes
                            | ResolvedType::FrozenStr
                            | ResolvedType::FrozenBytes
                            | ResolvedType::Unit
                    )
            }
            Some(TraitId::PartialEq | TraitId::PartialOrd) => {
                exact_numeric
                    || matches!(
                        ty,
                        ResolvedType::Int
                            | ResolvedType::Float
                            | ResolvedType::Bool
                            | ResolvedType::Str
                            | ResolvedType::Bytes
                            | ResolvedType::FrozenStr
                            | ResolvedType::FrozenBytes
                            | ResolvedType::Unit
                    )
            }
            _ => false,
        }
    }
}
