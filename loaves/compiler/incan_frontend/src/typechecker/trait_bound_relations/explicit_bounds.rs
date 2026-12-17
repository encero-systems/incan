//! Explicit generic bounds: display, targets, callable markers, future bounds and builtin derive bounds.

use super::{
    CallableMarkerOwner, CollectionTypeId, DeriveId, DeriveSupport, GenericBoundTarget, HashMap, OwnershipMode,
    Receiver, ResolvedType, SymbolKind, TraitId, Type, TypeBoundInfo, TypeChecker, TypeParam, builtin_traits,
    callables, canonical_module_identity, collection_type_id, derives, errors, is_rust_callable_capability_bound,
    is_rust_capability_bound, is_rust_future_capability_bound, resolve_type, stdlib, substitute_resolved_type,
};
use crate::typechecker::hash_key_inference::inferred_operator;
use crate::{numeric_adapters::numeric_op_from_ast, typechecker::numeric_type_id_for_compat};
use incan_lang::interop::capabilities::{CallableReceiver, callable_receiver};
use incan_semantics_core::{SemanticSourceTargetKind, SymbolOrigin};

impl TypeChecker {
    /// Render a type-parameter bound with call-site substitutions applied.
    pub(in crate::typechecker) fn type_bound_display(
        &self,
        bound: &TypeBoundInfo,
        bindings: &HashMap<String, ResolvedType>,
    ) -> String {
        let name = self.diagnostic_nominal_name(&bound.name);
        if bound.type_args.is_empty() {
            return name.to_owned();
        }
        let show_parameter_shape = self.bound_has_callable_parameter_shape(bound);
        let args = bound
            .type_args
            .iter()
            .map(|arg| {
                let argument = substitute_resolved_type(arg, bindings);
                self.diagnostic_callable_argument(&argument, show_parameter_shape)
            })
            .collect::<Vec<_>>()
            .join(", ");
        format!("{name}[{args}]")
    }

    /// Keep range and type mismatches on the ordinary diagnostic path. Named signatures need their binding shape,
    /// since types alone cannot distinguish a keyword mismatch, a positional restriction, and a missing default.
    pub(in crate::typechecker) fn bound_has_callable_parameter_shape(&self, bound: &TypeBoundInfo) -> bool {
        self.is_callable_bound(bound)
            && matches!(bound.type_args.as_slice(), [ResolvedType::Function(parameters, _)]
                if parameters.iter().any(|parameter| parameter.name().is_some()))
    }

    /// Render the caller-visible names and omission contract for a checked callable bound mismatch.
    pub(in crate::typechecker) fn diagnostic_callable_argument(&self, ty: &ResolvedType, show_shape: bool) -> String {
        let signature = ty.stored_callable_signature().unwrap_or(ty);
        let ResolvedType::Function(parameters, result) = signature else {
            return self.diagnostic_type(ty);
        };
        if !show_shape {
            return self.diagnostic_type(ty);
        }
        let (argument_list, _) = crate::symbols::render_callable_parameters(parameters, |ty| self.diagnostic_type(ty));
        let result = self.diagnostic_type(result);
        let surface = format!("({argument_list}) -> {result}");
        if ty.stored_callable_signature().is_some() {
            return format!("{}[{surface}]", callables::NAME);
        }
        surface
    }

    /// Classify what a `with` bound names, for the bound relation and the remedy a violation offers (#1373, #1033).
    ///
    /// Anything the checker can satisfy as a trait — a source trait, a builtin trait, an imported Rust trait, or a
    /// Rust capability marker — is a trait target. A name that resolves to a declared or builtin type is a type
    /// target, which only that type satisfies. An active type-parameter placeholder and an unresolvable name keep
    /// the trait wording, which is the only actionable one for them.
    pub(in crate::typechecker) fn generic_bound_target(&self, bound: &str) -> GenericBoundTarget {
        if bound.starts_with("::")
            || is_rust_capability_bound(bound)
            || builtin_traits::from_str(bound).is_some()
            || self.lookup_semantic_trait_info(bound).is_some()
        {
            return GenericBoundTarget::Trait;
        }
        match self.imported_native_bound(bound) {
            Some((_, true)) => return GenericBoundTarget::Trait,
            Some((_, false)) => return GenericBoundTarget::Type,
            None => {}
        }
        let is_active_type_param = self
            .current_type_param_bound_details
            .iter()
            .any(|frame| frame.contains_key(bound));
        // A builtin type is a type in either spelling (`int` or `Int`), whether or not that spelling is a symbol.
        if !is_active_type_param
            && (ResolvedType::builtin_simple(bound).is_some() || self.lookup_type_info(bound).is_some())
        {
            return GenericBoundTarget::Type;
        }
        GenericBoundTarget::Trait
    }

    /// The type a `with` bound names, when it names a type rather than a trait (#1033).
    ///
    /// A type in bound position constrains the type parameter to that type, so `with int` keys an overload set on
    /// the type argument itself (RFC 107). Only a name [`Self::generic_bound_target`] classifies as a type qualifies,
    /// so a trait bound keeps its meaning and a type never shadows a trait of the same name. The name resolves the
    /// way a parameter annotation does, aliases expanded, so a builtin, a model and an alias of either agree.
    pub(super) fn bound_names_a_type(&self, bound: &str) -> Option<ResolvedType> {
        if self.generic_bound_target(bound) != GenericBoundTarget::Type {
            return None;
        }
        match self.expand_type_aliases(resolve_type(&Type::Simple(bound.to_string()), &self.symbols)) {
            ResolvedType::Unknown | ResolvedType::TypeVar(_) => None,
            resolved => Some(resolved),
        }
    }

    /// Whether two alias-expanded types are one type, however each is spelled: an import rename, a module path and a
    /// package path all name their declaration. Each must be usable where the other is required, so no widening,
    /// union membership or trait adoption lets a different type stand in. An open or unknown type is never one type
    /// with another.
    pub(in crate::typechecker) fn names_one_type(&self, actual: &ResolvedType, expected: &ResolvedType) -> bool {
        if actual == expected {
            return true;
        }
        let open = |ty: &ResolvedType| {
            matches!(
                ty,
                ResolvedType::Unknown | ResolvedType::TypeVar(_) | ResolvedType::CallSiteInfer | ResolvedType::Never
            ) || self.is_generic_placeholder_type(ty)
        };
        if open(actual) || open(expected) {
            return false;
        }
        self.types_compatible(actual, expected) && self.types_compatible(expected, actual)
    }

    /// Whether `ty` is the nominal type a bound names, compared by declaration rather than by spelling, so an import
    /// rename or another Loaf's facade satisfies it. The bound is read where it was declared: a package path names a
    /// published declaration, and a module path with a source name names a project declaration. This only admits:
    /// any other type, and every trait bound, keeps the ordinary relation.
    fn type_is_declared_type_bound(&self, ty: &ResolvedType, bound: &TypeBoundInfo) -> bool {
        let ResolvedType::Named(name) = self.expand_type_aliases(ty.clone()) else {
            return false;
        };
        let Some(actual) = self.named_type_reference_identity(&name) else {
            return false;
        };
        if !matches!(
            actual.kind,
            SemanticSourceTargetKind::Model
                | SemanticSourceTargetKind::Class
                | SemanticSourceTargetKind::Enum
                | SemanticSourceTargetKind::Newtype
        ) {
            return false;
        }
        if bound.name.starts_with("pub::") {
            return self
                .resolve_bound_trait_path(&bound.name)
                .and_then(|(path, member)| self.package_declaration(&path, &member))
                .is_some_and(|declared| declared == actual);
        }
        let (Some(module_path), Some(source_name)) = (bound.module_path.as_deref(), bound.source_name.as_deref())
        else {
            return false;
        };
        actual.declaration_name == source_name
            && matches!(&actual.origin, SymbolOrigin::Module(path) if path.as_slice() == module_path)
    }

    /// Check a boundary that requires declaration authority for body-supplied capabilities.
    pub(in crate::typechecker) fn type_argument_satisfies_declared_bound_info(
        &self,
        ty: &ResolvedType,
        bound: &TypeBoundInfo,
        bindings: &HashMap<String, ResolvedType>,
    ) -> bool {
        if let Some(placeholder) = self.active_type_param_name(ty)
            && (self.callable_body_bound_trait(bound).is_some()
                || !bound.type_args.is_empty()
                    && bound
                        .module_path
                        .as_deref()
                        .and_then(|p| p.first())
                        .is_some_and(|root| root == stdlib::STDLIB_ROOT))
        {
            return self.active_type_param_declares_bound_info(placeholder, bound, bindings);
        }
        self.type_satisfies_explicit_bound_info(ty, bound, bindings)
    }

    /// Return whether a type satisfies one checked bound, including generic trait arguments.
    ///
    /// An open caller parameter must carry an inferred requirement in its checking frame. A concrete argument to
    /// a `Clone` or `Debug` operation uses the same conformance relation whether the requirement was written or
    /// inferred. The inferred hash-key requirement keeps the derive check's treatment of unknown metadata (#1758).
    pub fn type_satisfies_explicit_bound_info(
        &self,
        ty: &ResolvedType,
        bound: &TypeBoundInfo,
        bindings: &HashMap<String, ResolvedType>,
    ) -> bool {
        if Self::function_value_misses_future_bound(ty, &bound.name) {
            return false;
        }
        if let Some(satisfies) = self.ownership_view_satisfies_explicit_bound_info(ty, bound, bindings) {
            return satisfies;
        }
        if let Some(operator) = inferred_operator(bound) {
            // The body signature forwards the symbolic operation. Conformance depends on the eventual carrier.
            return self.active_type_param_name(ty).is_some() || self.supports_inferred_operator(ty, operator);
        }
        if bound.type_args.is_empty()
            && let Some(marker) = self.native_thread_marker(&bound.name)
        {
            return self.native_thread_safety(ty, marker) != Some(false);
        }
        if let Some(placeholder_name) = self.active_type_param_name(ty)
            && bound.inferred
        {
            return self.active_type_param_satisfies_bound_info(placeholder_name, bound, bindings);
        }
        if bound.inferred
            && let Some(derive) = derives::from_str(&bound.name)
            && matches!(derive, DeriveId::Eq | DeriveId::Hash)
        {
            return !matches!(self.derive_support(ty, derive), DeriveSupport::Missing(_));
        }
        if let Some((path, is_trait)) = self.imported_native_bound(&bound.name) {
            let arguments = bound
                .type_args
                .iter()
                .map(|arg| substitute_resolved_type(arg, bindings))
                .collect::<Vec<_>>();
            return is_trait && self.native_trait_reference_evidence(ty, path, &arguments) != Some(false);
        }
        if let Some(placeholder_name) = self.active_type_param_name(ty) {
            return self.active_type_param_satisfies_bound_info(placeholder_name, bound, bindings);
        }
        if matches!(ty, ResolvedType::SelfType)
            && self
                .trait_self_bound_arguments(bound)
                .iter()
                .any(|active| self.trait_self_bound_args_match(active, bound, bindings))
        {
            return true;
        }
        if bound.name == builtin_traits::as_str(TraitId::Awaitable) {
            let expected_output = bound
                .type_args
                .first()
                .map(|arg| substitute_resolved_type(arg, bindings));
            return self.type_satisfies_awaitable_bound(ty, expected_output.as_ref());
        }
        if let Some(satisfies) = self.function_type_satisfies_callable_bound(ty, bound, bindings) {
            return satisfies;
        }
        if let Some(satisfies) = self.type_satisfies_callable_marker(ty, bound, bindings) {
            return satisfies;
        }
        if let Some(satisfies) = self.type_satisfies_stored_protocol_bound(ty, bound) {
            return satisfies;
        }
        if let Some(capability) = self.temporary_trait_capability_for_bound_info(bound, bindings)
            && let Some(satisfies) = self.temporary_trait_capability_supports_type(capability, ty)
        {
            return satisfies;
        }
        if bound.type_args.is_empty() {
            if self.type_is_declared_type_bound(ty, bound) {
                return true;
            }
            if let Some(published) = self.published_nominal_bound_name(bound) {
                // This identity already proves a source trait. Do not require its canonical provider path to be a
                // visible consumer binding before comparing the nominal's checked adoptions.
                return self.type_satisfies_nominal_trait_bound(ty, &published);
            }
            return self.type_satisfies_explicit_bound(ty, &bound.name);
        }
        if is_rust_capability_bound(&bound.name) {
            return true;
        }
        if let ResolvedType::Generic(name, arguments) = ty
            && self.lookup_semantic_trait_info(name).is_some()
        {
            let supplied = TypeBoundInfo {
                name: name.clone(),
                source_name: self.trait_bound_source_name(name),
                type_args: arguments.clone(),
                module_path: self.trait_bound_module_path(name),
                implementation_type_params: Vec::new(),
                inferred: false,
            };
            return self.type_bound_implies_bound_info(&supplied, bound, &HashMap::new(), bindings);
        }
        let expected_args = bound
            .type_args
            .iter()
            .map(|arg| substitute_resolved_type(arg, bindings))
            .collect::<Vec<_>>();
        if self.numeric_type_satisfies_operator_bound(ty, bound, &expected_args) {
            return true;
        }
        // RFC 088 gives builtin collections and generators the `Iterable[T]` protocol without a source-level
        // adoption entry. Reuse the assignment relation that owns those protocol conversions so a generic bound sees
        // the same iterable set as a parameter or return annotation.
        if self.bound_is_builtin_trait(bound, TraitId::Iterable) && expected_args.len() == 1 {
            let expected = ResolvedType::Generic(builtin_traits::as_str(TraitId::Iterable).to_string(), expected_args);
            return self.types_compatible(ty, &expected);
        }
        self.type_satisfies_nominal_trait_bound_with_args(ty, bound, &expected_args)
    }

    /// Apply the scalar arithmetic rules to a homogeneous standard operator bound.
    ///
    /// The bound carries the operator's operand and result types. This is the same concrete instantiation as the
    /// operation on two occurrences of an open parameter, so it has no literal-specific coercion.
    fn numeric_type_satisfies_operator_bound(
        &self,
        ty: &ResolvedType,
        bound: &TypeBoundInfo,
        expected_args: &[ResolvedType],
    ) -> bool {
        let [rhs, output] = expected_args else {
            return false;
        };
        let Some(numeric_id) = numeric_type_id_for_compat(ty) else {
            return false;
        };
        if numeric_type_id_for_compat(rhs) != Some(numeric_id) {
            return false;
        }
        let Some(op) = self
            .callable_arithmetic_bound_operator(bound)
            .and_then(|op| numeric_op_from_ast(&op))
        else {
            return false;
        };
        Self::numeric_operator_returns(ty, op, rhs, output)
    }

    /// Return the instantiations of the required trait guaranteed by an open trait-default `Self`.
    /// The checked supertrait closure substitutes arguments at each edge, and declaration identity excludes
    /// unrelated traits with the same spelling. A trait may inherit more than one instantiation.
    fn trait_self_bound_arguments(&self, required: &TypeBoundInfo) -> Vec<Vec<ResolvedType>> {
        let Some(trait_name) = &self.current_trait_name else {
            return Vec::new();
        };
        let Some(trait_info) = self.lookup_semantic_trait_info(trait_name) else {
            return Vec::new();
        };
        let active = TypeBoundInfo {
            name: trait_name.clone(),
            source_name: self.trait_bound_source_name(trait_name),
            type_args: trait_info
                .type_params
                .iter()
                .map(|parameter| ResolvedType::TypeVar(parameter.clone()))
                .collect(),
            module_path: self.trait_bound_module_path(trait_name),
            implementation_type_params: Vec::new(),
            inferred: false,
        };
        let mut required = required.clone();
        if required.module_path.is_none() {
            required.module_path = self.trait_bound_module_path(&required.name);
        }
        if required.source_name.is_none() {
            required.source_name = self.trait_bound_source_name(&required.name);
        }
        if self.type_bound_names_match(&active, &required) {
            return vec![active.type_args];
        }
        self.semantic_supertrait_closure(trait_name)
            .into_iter()
            .filter_map(|(name, type_args)| {
                let (module_path, source_name) = self.resolve_bound_trait_path(&name).unzip();
                let candidate = TypeBoundInfo {
                    name,
                    source_name,
                    type_args,
                    module_path,
                    implementation_type_params: Vec::new(),
                    inferred: false,
                };
                self.type_bound_names_match(&candidate, &required)
                    .then_some(candidate.type_args)
            })
            .collect()
    }

    /// Infer an argument list from `Self` only when its matching bounds agree on the instantiation.
    pub(in crate::typechecker) fn unique_trait_self_bound_arguments(
        &self,
        required: &TypeBoundInfo,
    ) -> Option<Vec<ResolvedType>> {
        let mut candidates = self.trait_self_bound_arguments(required).into_iter();
        let first = candidates.next()?;
        candidates.all(|arguments| arguments == first).then_some(first)
    }

    /// Compare the active trait's arguments with the inferred arguments of the required bound.
    /// The call's substitutions apply to its own binders. An equally named binder on the active trait stays open.
    /// A named placeholder inferred from the default's body denotes the same parameter as its type variable.
    fn trait_self_bound_args_match(
        &self,
        active: &[ResolvedType],
        required: &TypeBoundInfo,
        bindings: &HashMap<String, ResolvedType>,
    ) -> bool {
        if required.type_args.is_empty() {
            return true;
        }
        active.len() == required.type_args.len()
            && active.iter().zip(&required.type_args).all(|(actual, expected)| {
                let expected = substitute_resolved_type(expected, bindings);
                if *actual == expected {
                    return true;
                }
                let expected = crate::resolved_type_subst::map_resolved_type_leaves(&expected, &|leaf| {
                    let ResolvedType::Named(name) = leaf else {
                        return None;
                    };
                    self.active_type_param_name(leaf)
                        .is_some()
                        .then(|| ResolvedType::TypeVar(name.clone()))
                });
                *actual == expected
            })
    }

    /// Delegate a source-trait bound through a canonical ownership view when that view exposes the whole trait.
    ///
    /// A shared `Borrowed[T]` view cannot promise a trait that includes a `mut self` member because generic dispatch
    /// could select that member. An exclusive returned `Reference[T]` view exposes both receiver modes. The referent
    /// must independently satisfy the bound; the view does not manufacture an adoption or weaken generic arguments.
    fn ownership_view_satisfies_explicit_bound_info(
        &self,
        ty: &ResolvedType,
        bound: &TypeBoundInfo,
        bindings: &HashMap<String, ResolvedType>,
    ) -> Option<bool> {
        let ResolvedType::Generic(name, arguments) = ty else {
            return None;
        };
        let [referent] = arguments.as_slice() else {
            return None;
        };
        let mode = self.explicit_ownership_mode(name)?;
        if !matches!(mode, OwnershipMode::Borrowed | OwnershipMode::Reference) {
            return None;
        }
        let trait_info = self.lookup_trait_adoption_info(bound)?;
        if mode == OwnershipMode::Borrowed
            && (Self::trait_declares_mutable_receiver(trait_info)
                || self
                    .semantic_supertrait_closure(&bound.name)
                    .iter()
                    .filter_map(|(name, _)| self.lookup_semantic_trait_info(name))
                    .any(Self::trait_declares_mutable_receiver))
        {
            return Some(false);
        }
        Some(self.type_satisfies_explicit_bound_info(referent, bound, bindings))
    }

    /// Return whether any method of this trait requires exclusive receiver access.
    fn trait_declares_mutable_receiver(info: &crate::symbols::TraitInfo) -> bool {
        info.methods
            .values()
            .any(|method| method.receiver == Some(Receiver::Mutable))
    }

    /// Keep a published trait bound in its declaring module rather than resolving its bare name in the
    /// consumer. Registry-owned builtin and Rust capability bounds retain their existing semantic relations.
    /// An admitted visible alias keeps its spelling when it names the same declaration; its public projection may
    /// be usable even when the declaration's canonical source module is private.
    pub(super) fn published_nominal_bound_name(&self, bound: &TypeBoundInfo) -> Option<String> {
        if is_rust_capability_bound(&bound.name)
            || builtin_traits::from_str(Self::type_bound_source_name(bound))
                .is_some_and(|id| self.bound_is_builtin_trait(bound, id))
        {
            return None;
        }
        let module_path = bound.module_path.as_deref()?;
        let identity = self.package_trait_declaration(module_path, Self::type_bound_source_name(bound))?;
        let visible = self
            .resolve_bound_trait_path(&bound.name)
            .and_then(|(path, name)| self.package_trait_declaration(&path, &name));
        if visible.as_ref() == Some(&identity) {
            return None;
        }
        Some(format!(
            "{}::{}",
            canonical_module_identity(&identity)?,
            identity.declaration_name
        ))
    }

    /// Match an ordinary checked function type against the canonical callable contract.
    pub(super) fn function_type_satisfies_callable_bound(
        &self,
        ty: &ResolvedType,
        bound: &TypeBoundInfo,
        bindings: &HashMap<String, ResolvedType>,
    ) -> Option<bool> {
        if !self.is_callable_bound(bound) {
            return None;
        }
        let ResolvedType::Function(params, return_type) = ty.stored_callable_signature().unwrap_or(ty) else {
            return None;
        };
        let [expected] = bound.type_args.as_slice() else {
            return Some(false);
        };
        let expected = substitute_resolved_type(expected, bindings);
        let ResolvedType::Function(required, result) = expected else {
            return Some(false);
        };
        Some(self.callable_signature_covers(params, return_type, &required, &result))
    }

    /// Compare the argument modes of the required signature with the supplied implementation.
    /// A named slot must keep its keyword when the required surface exposes it. Unnamed slots promise positions
    /// only. A supplied parameter can accept more ways of binding, but it cannot require an omittable value.
    pub(in crate::typechecker) fn callable_signature_covers(
        &self,
        supplied: &[crate::symbols::CallableParam],
        supplied_result: &ResolvedType,
        required: &[crate::symbols::CallableParam],
        required_result: &ResolvedType,
    ) -> bool {
        if supplied_result.async_callable_output().is_some() != required_result.async_callable_output().is_some() {
            return false;
        }
        let Some(projection) = crate::symbols::callable_slot_projection(supplied, required) else {
            return false;
        };
        projection.into_iter().zip(required).all(|(slot, expected)| {
            let actual = &supplied[slot];
            actual.is_mut == expected.is_mut && self.callable_param_types_compatible(&actual.ty, &expected.ty)
        }) && self.types_compatible(supplied_result, required_result)
    }

    /// Match an Incan value against the signature and receiver contract of a callable marker.
    ///
    /// `Fn[int]`, `FnMut[int]` and `FnOnce[int]` name the callable's parameters and nothing else: the return type is
    /// whatever the value passed returns. Adopted callables use their checked nominal contract and retain their
    /// original type. Foreign values continue to use the Rust interop boundary's native proof.
    fn type_satisfies_callable_marker(
        &self,
        ty: &ResolvedType,
        bound: &TypeBoundInfo,
        bindings: &HashMap<String, ResolvedType>,
    ) -> Option<bool> {
        let authored = callable_receiver(&bound.name);
        let access = authored.or_else(|| CallableReceiver::from_requirement(&bound.name))?;
        let required = authored.map(|_| {
            bound
                .type_args
                .iter()
                .map(|ty| crate::symbols::CallableParam::positional(substitute_resolved_type(ty, bindings)))
                .collect::<Vec<_>>()
        });
        let signature_matches = |parameters: &[crate::symbols::CallableParam], result: &ResolvedType| {
            required
                .as_ref()
                .is_none_or(|required| self.callable_signature_covers(parameters, result, required, result))
        };
        if let Some(ResolvedType::Function(params, result)) = ty.stored_callable_signature() {
            return Some(
                (!ty.stored_callable_requires_mut() || access != CallableReceiver::Shared)
                    && signature_matches(params, result),
            );
        }
        let (name, arguments) = match ty {
            ResolvedType::Function(params, result) => return Some(signature_matches(params, result)),
            ResolvedType::Named(name) => (name, &[][..]),
            ResolvedType::Generic(name, arguments) => (name, arguments.as_slice()),
            ResolvedType::Ref(inner) if access == CallableReceiver::Shared => {
                return self.type_satisfies_callable_marker(inner, bound, bindings);
            }
            ResolvedType::RefMut(inner) if access != CallableReceiver::Consuming => {
                return self.type_satisfies_callable_marker(inner, bound, bindings);
            }
            ResolvedType::Unknown | ResolvedType::Never | ResolvedType::RustPath(_) | ResolvedType::CallSiteInfer => {
                return None;
            }
            _ => return Some(false),
        };
        let Some((receivers, _)) = self.declared_method_receivers_and_adoptions(name, callables::METHOD_NAME) else {
            return Some(false);
        };
        if access == CallableReceiver::Shared && receivers.contains(&Some(Receiver::Mutable)) {
            return Some(false);
        }
        let mut canonical = crate::typechecker::nominal_type_param_bounds::builtin_bound(callables::NAME);
        canonical.module_path = Some(callables::MODULE_PATH.iter().map(|name| (*name).to_owned()).collect());
        let adopted = self.unique_nominal_trait_arguments(name, arguments, &canonical);
        Some(
            matches!(adopted.as_deref(), Some([ResolvedType::Function(params, result)]) if signature_matches(params, result)),
        )
    }

    /// Refuse invocation markers on nominal binders, which need a signature with a written return type.
    pub(in crate::typechecker) fn refuse_unsupported_callable_markers(
        &mut self,
        type_params: &[TypeParam],
        owner: CallableMarkerOwner<'_>,
    ) {
        for type_param in type_params {
            for bound in &type_param.bounds {
                if !is_rust_callable_capability_bound(&bound.name) {
                    continue;
                }
                let parameter_types = bound
                    .type_args
                    .iter()
                    .map(|arg| arg.node.to_string())
                    .collect::<Vec<_>>();
                let marker = if parameter_types.is_empty() {
                    bound.name.clone()
                } else {
                    format!("{}[{}]", bound.name, parameter_types.join(", "))
                };
                self.errors.push(errors::callable_marker_not_supported(
                    &marker,
                    &type_param.name,
                    &parameter_types,
                    owner.kind,
                    owner.name,
                    type_param.span,
                ));
            }
        }
    }

    /// Resolve a checked bound to the canonical source callable trait registry. Published package spellings must
    /// select the same admitted declaration as the standard namespace; an equal name or path suffix grants no
    /// callable behavior, and missing provider evidence does not fall back to source-name recognition.
    pub(in crate::typechecker) fn is_callable_bound(&self, bound: &TypeBoundInfo) -> bool {
        self.type_bound_identity(bound)
            .is_some_and(|(path, name)| self.is_callable_trait(&path, &name))
    }

    /// Authenticate a callable trait from the module and declaration selected by method or bound resolution.
    pub(in crate::typechecker) fn is_callable_trait(&self, module_path: &[String], trait_name: &str) -> bool {
        if callables::module_path_matches(module_path) {
            return trait_name == callables::NAME;
        }
        let Some(selected) = self.package_trait_declaration(module_path, trait_name) else {
            return false;
        };
        selected.declaration_name == callables::NAME
            && self
                .standard_declaring_module(&selected)
                .is_some_and(|path| callables::module_path_matches(&path))
    }

    /// Return whether a bound names a capability marker that requires a future (`RuntimeFuture`), under any spelling.
    ///
    /// A bound read from a provider's checked signature may carry a module or Rust path, so the marker is matched by
    /// its last path segment.
    pub(in crate::typechecker) fn bound_requires_future(bound: &str) -> bool {
        let marker = bound
            .rsplit(['.', ':'])
            .find(|segment| !segment.is_empty())
            .unwrap_or(bound);
        is_rust_future_capability_bound(marker)
    }

    /// Return whether `ty` is a function value checked against a bound that requires a future (#1772).
    ///
    /// Every other type is admitted at a Rust capability marker and left to the build, because the checker gives an
    /// `async def` call's result its output type and cannot tell it from a plain value of that type. A function value
    /// is never a future, whatever it returns, so it is refused here: this runs before the foreign-trait deferral so
    /// that a marker imported from `rust::` in a provider's own scope cannot hide it.
    pub(super) fn function_value_misses_future_bound(ty: &ResolvedType, bound: &str) -> bool {
        matches!(ty, ResolvedType::Function(_, _)) && Self::bound_requires_future(bound)
    }

    /// Best-effort check whether a concrete type satisfies an explicit generic bound.
    pub(in crate::typechecker) fn type_satisfies_explicit_bound(&self, ty: &ResolvedType, bound: &str) -> bool {
        if Self::function_value_misses_future_bound(ty, bound) {
            return false;
        }
        // A bound that names a type is satisfied by that type and no other (#1033).
        if let Some(bound_type) = self.bound_names_a_type(bound) {
            return self.names_one_type(&self.expand_type_aliases(ty.clone()), &bound_type);
        }
        if let Some(marker) = self.native_thread_marker(bound) {
            return self.native_thread_safety(ty, marker) != Some(false);
        }
        if let Some((path, is_trait)) = self.imported_native_bound(bound) {
            return is_trait && self.native_trait_evidence(ty, path) != Some(false);
        }
        if bound == builtin_traits::as_str(TraitId::Awaitable) {
            return self.type_satisfies_awaitable_bound(ty, None);
        }
        if is_rust_capability_bound(bound) {
            return true;
        }
        if let Some(capability) = self.temporary_trait_capability_for_bound(bound)
            && let Some(satisfies) = self.temporary_trait_capability_supports_type(capability, ty)
        {
            return satisfies;
        }
        // A `Display` bound asks for the display rule's `Display`, which a `__str__`, an enum's declared values,
        // `@derive(Display)` or an `Error` adoption provides (#1748).
        if builtin_traits::from_str(bound) == Some(TraitId::Display)
            && let Some(satisfies) = self.display_bound_satisfied(ty)
        {
            return satisfies;
        }
        // A builtin derive (`Clone`, `Copy`, `Eq`, `Ord`, ...) is answered by the derive relation wherever it knows the
        // type, automatic and implied derives included (#1870); an unknown answer keeps the fallbacks below.
        if let Some(derive) = self.builtin_derive_bound(bound) {
            match self.derive_support(ty, derive) {
                DeriveSupport::Supported => return true,
                DeriveSupport::Missing(_) => return false,
                DeriveSupport::Unknown => {}
            }
        }
        if builtin_traits::from_str(bound).is_none() && self.lookup_semantic_trait_info(bound).is_some() {
            return self.type_satisfies_nominal_trait_bound(ty, bound);
        }
        match ty {
            ResolvedType::Never
            | ResolvedType::Unknown
            | ResolvedType::TypeVar(_)
            | ResolvedType::RustPath(_)
            | ResolvedType::Trait(_)
            | ResolvedType::CallSiteInfer => true,
            ResolvedType::Int
            | ResolvedType::Float
            | ResolvedType::Numeric(_)
            | ResolvedType::Bool
            | ResolvedType::Str
            | ResolvedType::Bytes
            | ResolvedType::FrozenStr
            | ResolvedType::FrozenBytes
            | ResolvedType::Unit => self.primitive_type_satisfies_bound(ty, bound),
            ResolvedType::Tuple(items) => self.tuple_type_satisfies_bound(items, bound),
            ResolvedType::FrozenList(inner) => self.collection_type_satisfies_bound(
                CollectionTypeId::FrozenList,
                std::slice::from_ref(inner.as_ref()),
                bound,
            ),
            ResolvedType::FrozenSet(inner) => self.collection_type_satisfies_bound(
                CollectionTypeId::FrozenSet,
                std::slice::from_ref(inner.as_ref()),
                bound,
            ),
            ResolvedType::FrozenDict(k, v) => {
                let pair = [k.as_ref().clone(), v.as_ref().clone()];
                self.collection_type_satisfies_bound(CollectionTypeId::FrozenDict, &pair, bound)
            }
            ResolvedType::Generic(name, args) => {
                if let Some(kind) = collection_type_id(name.as_str()) {
                    self.collection_type_satisfies_bound(kind, args, bound)
                } else {
                    self.named_type_satisfies_bound(name, bound)
                }
            }
            ResolvedType::Named(type_name) => self.named_type_satisfies_bound(type_name, bound),
            ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) | ResolvedType::TypeToken(inner) => {
                self.type_satisfies_explicit_bound(inner, bound)
            }
            // Incan closures lower as non-`move` Rust `Fn` values. Their captures are borrowed, so the callable value
            // itself is cloneable even when a borrowed referent is not. This lets source-owned lazy adapters retain a
            // callback under ordinary Incan value semantics without reducing the API to Rust function pointers.
            ResolvedType::Function(_, _) => bound == derives::as_str(DeriveId::Clone),
            ResolvedType::SelfType => false,
        }
    }

    /// Return the builtin derive a bound or trait adoption names, when its spelling reaches the builtin trait.
    ///
    /// The builtin traits are the `std.derives.*` traits the stdlib registry records, `Copy` included although it has
    /// no builtin trait identity of its own. An imported trait that merely shares a builtin's name (`from unrelated
    /// import Eq`) is not the builtin; an import alias of the builtin (`from std.derives.comparison import Eq as
    /// Equality`) is.
    pub(in crate::typechecker) fn builtin_derive_bound(&self, bound: &str) -> Option<DeriveId> {
        let names_builtin_trait = |name: &str| stdlib::trait_method_module_segments(name).is_some();
        let path = match self.import_binding_path(bound) {
            Some(path) => path.to_vec(),
            // A module-qualified spelling (`comparison.Ord` after `from std.derives import comparison`) names the
            // trait through its module's import (#1561).
            None => match bound.rsplit_once('.') {
                Some((module_spelling, trait_name)) => {
                    let mut path = self.module_path_for_imported_name(module_spelling)?;
                    path.push(trait_name.to_string());
                    path
                }
                None => {
                    if let Some(id @ (TraitId::PartialEq | TraitId::PartialOrd)) = builtin_traits::from_str(bound) {
                        let builtin = self
                            .symbols
                            .lookup(bound)
                            .and_then(|symbol| self.symbols.identity_of(symbol))
                            .is_some_and(|identity| identity.origin == incan_semantics_core::SymbolOrigin::Builtin);
                        return builtin.then(|| derives::from_str(builtin_traits::as_str(id))).flatten();
                    }
                    return derives::from_str(bound).filter(|_| names_builtin_trait(bound));
                }
            },
        };
        let (trait_name, module_path) = path.split_last()?;
        let derive = derives::from_str(trait_name).filter(|_| names_builtin_trait(trait_name))?;
        stdlib::trait_method_module_segments(trait_name)
            .is_some_and(|builtin_module| builtin_module == module_path)
            .then_some(derive)
    }

    /// Resolve an imported bound to its retained Rust path and whether it names a trait. The checker uses that
    /// identity for available proof and preserves undecided obligations for native validation.
    pub(in crate::typechecker) fn imported_native_bound<'scope>(
        &'scope self,
        bound: &'scope str,
    ) -> Option<(&'scope str, bool)> {
        // Absolute Rust paths are produced from resolved imports and retained in checked provider signatures.
        // Native Incan module paths use dot notation, so this does not bypass nominal source-trait validation.
        if let Some(path) = bound.strip_prefix("::") {
            return Some((path, true));
        }
        let symbol = self.lookup_symbol(bound)?;
        let SymbolKind::RustItem(info) = &symbol.kind else {
            return None;
        };
        Some((
            &info.path,
            info.metadata
                .as_ref()
                .is_none_or(|metadata| matches!(metadata.kind, incan_lang::interop::RustItemKind::Trait(_))),
        ))
    }
}
