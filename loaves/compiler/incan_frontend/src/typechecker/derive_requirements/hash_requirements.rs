//! Automatic-derive member refusals, hashable collection keys and type arguments, and literal argument bindings.

use std::borrow::Cow;
use std::collections::HashSet;

use super::derive_support::NATIVE_TUPLE_HASH_ARITY;
use super::{
    CallArg, CallableParam, CanonicalSymbolId, CollectionTypeId, CompileError, DeriveId, DeriveSupport, DerivedMember,
    DictEntry, Expr, HashMap, HashRemedy, HashedCollectionRole, ListEntry, ParamKind, ResolvedType, Span, Spanned,
    SurfaceTypeId, SymbolKind, Type, TypeBoundInfo, TypeChecker, TypeInfo, collection_type_id, derives, errors,
};
use crate::diagnostics::errors::EqualityOwner;
use crate::symbols::UNION_TYPE_NAME;
use crate::typechecker::derive_contract::{HASH_DUNDER, adopted_traits, comparison_methods, comparison_supplies_trait};
use incan_lang::interop::RustCollectionFamily;
use incan_lang::lang::magic_methods::{self, ComparisonDunderId, MagicMethodId};
use incan_lang::lang::traits::TraitId;

impl TypeChecker {
    // ========================================================================
    // #1754: automatic derives of a field's type
    // ========================================================================

    /// Refuse one member whose type cannot satisfy the automatic `Clone` and `Debug` derives its declaration carries.
    ///
    /// `owner_kind` is the declaration keyword (`model`, `class`, `enum`) and `owner_name` its name. The refusal names
    /// the innermost type that lacks the derives, so `list[JoinHandle[int]]` points at `JoinHandle[int]`. Direct native
    /// fields without an admitted owned Clone template receive a missing-proof refusal instead of a negative trait
    /// fact; conditional candidates retain native predicate validation.
    pub(in crate::typechecker) fn refuse_member_without_automatic_derives(
        &mut self,
        owner_kind: &str,
        owner_name: &str,
        member: DerivedMember<'_>,
        member_ty: &ResolvedType,
        span: Span,
    ) {
        // A lifetime-bearing native member has no lifetime contract to derive anything for (DD-0006).
        if self.refuse_lifetime_bearing_rust_type(member_ty, span) {
            return;
        }
        if self.native_field_clone_candidate(member_ty) == Some(false)
            && self.native_derive_support(member_ty, DeriveId::Clone) != DeriveSupport::Supported
        {
            self.errors.push(errors::native_field_clone_not_retained(
                owner_kind,
                owner_name,
                member,
                &self.diagnostic_type(member_ty),
                span,
            ));
            return;
        }
        let Some((holder, missing)) = self.first_missing_derives(member_ty, &[DeriveId::Clone, DeriveId::Debug]) else {
            return;
        };
        self.errors.push(errors::member_type_lacks_automatic_derives(
            owner_kind,
            owner_name,
            member,
            &self.diagnostic_type(member_ty),
            &self.diagnostic_type(&holder),
            &missing,
            span,
        ));
    }

    /// Find the first of `required` that `ty` is known to lack, and every one of `required` that type inside it lacks.
    pub(super) fn first_missing_derives(
        &self,
        ty: &ResolvedType,
        required: &[DeriveId],
    ) -> Option<(ResolvedType, Vec<&'static str>)> {
        let holder = required
            .iter()
            .find_map(|derive| match self.derive_support(ty, *derive) {
                DeriveSupport::Missing(holder) => Some(holder),
                DeriveSupport::Supported | DeriveSupport::Unknown => None,
            })?;
        let missing = required
            .iter()
            .filter(|derive| matches!(self.derive_support(&holder, **derive), DeriveSupport::Missing(_)))
            .map(|derive| derives::as_str(*derive))
            .collect::<Vec<_>>();
        Some((holder, missing))
    }

    // ========================================================================
    // #1758: set elements and dict keys implement Eq and Hash
    // ========================================================================

    /// Refuse the set element and dict key types an annotation names that lack `Eq` or `Hash` (#1758).
    ///
    /// Written children retain their spans even if resolution erases their structure, as it does for native
    /// applications and normalized unions. Borrow an aligned resolved child when available and resolve only the
    /// member being checked when its semantic type was erased.
    pub(in crate::typechecker) fn refuse_unhashable_collection_keys(
        &mut self,
        annotation: &Spanned<Type>,
        resolved: Option<&ResolvedType>,
    ) {
        match (&annotation.node, resolved) {
            (
                Type::Generic(_, args),
                Some(
                    ResolvedType::FrozenList(element)
                    | ResolvedType::FrozenSet(element)
                    | ResolvedType::TypeToken(element),
                ),
            ) => {
                if let [arg] = args.as_slice() {
                    self.refuse_unhashable_collection_keys(arg, Some(element));
                }
            }
            (Type::Generic(_, args), Some(ResolvedType::FrozenDict(key, value))) => {
                if let [key_arg, value_arg] = args.as_slice() {
                    self.refuse_unhashable_collection_keys(key_arg, Some(key));
                    self.refuse_unhashable_collection_keys(value_arg, Some(value));
                }
            }
            (Type::Generic(_, args) | Type::DottedGeneric(_, args), _) => {
                self.refuse_unhashable_generic_arguments(&annotation.node, args, resolved);
            }
            (Type::Tuple(items), _) => {
                let resolved_items = match resolved {
                    Some(ResolvedType::Tuple(items)) => items.as_slice(),
                    _ => &[],
                };
                for (index, item) in items.iter().enumerate() {
                    self.refuse_unhashable_collection_keys(item, resolved_items.get(index));
                }
            }
            (Type::Function(params, ret), _) => {
                let (resolved_params, resolved_ret) = match resolved {
                    Some(ResolvedType::Function(params, ret)) => (params.as_slice(), Some(ret.as_ref())),
                    _ => (&[][..], None),
                };
                for (index, param) in params.iter().enumerate() {
                    self.refuse_unhashable_collection_keys(param, resolved_params.get(index).map(|param| &param.ty));
                }
                self.refuse_unhashable_collection_keys(ret, resolved_ret);
            }
            (Type::Ref(inner), Some(ResolvedType::Ref(item)))
            | (Type::RefMut(inner), Some(ResolvedType::RefMut(item))) => {
                self.refuse_unhashable_collection_keys(inner, Some(item));
            }
            (Type::Ref(inner) | Type::RefMut(inner), _) => self.refuse_unhashable_collection_keys(inner, None),
            (Type::MutParam(inner), _) => self.refuse_unhashable_collection_keys(inner, resolved),
            (Type::SignatureParameter(parameter), _) => self.refuse_unhashable_collection_keys(&parameter.ty, resolved),
            _ => {}
        }
    }

    /// Check a written generic application's key and then its independently written arguments.
    ///
    /// A normalized union can reorder or discard arms, and an opaque native application stores its arguments as
    /// Rust text. Neither representation supplies positional semantic arguments for this traversal.
    fn refuse_unhashable_generic_arguments(
        &mut self,
        written: &Type,
        args: &[Spanned<Type>],
        resolved: Option<&ResolvedType>,
    ) {
        let name = match written {
            Type::Generic(name, _) => Some(name.as_str()),
            _ => None,
        };
        let resolved_args = match resolved {
            Some(ResolvedType::Generic(head, resolved_args))
                if name != Some(UNION_TYPE_NAME) && head != UNION_TYPE_NAME && args.len() == resolved_args.len() =>
            {
                resolved_args.as_slice()
            }
            _ => &[],
        };
        let aligned = (args.len() == resolved_args.len()).then_some(resolved).flatten();
        if let (Some(key), Some(role)) = (args.first(), self.written_hashed_collection_role(name, aligned)) {
            let key_type = match resolved_args.first() {
                Some(key_type) => Cow::Borrowed(key_type),
                None => Cow::Owned(self.resolve_known_annotation(&key.node)),
            };
            self.refuse_unhashable_collection_member(role, &key_type, key.span);
        }
        for (index, arg) in args.iter().enumerate() {
            self.refuse_unhashable_collection_keys(arg, resolved_args.get(index));
        }
    }

    /// Classify source collection constructors and imported Rust hash maps by their resolved identity.
    fn written_hashed_collection_role(
        &self,
        written: Option<&str>,
        resolved: Option<&ResolvedType>,
    ) -> Option<HashedCollectionRole> {
        if let Some(name) = written
            && let Some(symbol) = self.lookup_symbol(name)
            && let SymbolKind::RustItem(info) = &symbol.kind
        {
            let selected = info
                .metadata
                .clone()
                .or_else(|| self.rust_item_metadata_for_path(&info.path));
            return (selected
                .as_deref()
                .and_then(incan_lang::interop::RustItemMetadata::collection_family)
                == Some(RustCollectionFamily::HashMap))
            .then_some(HashedCollectionRole::DictKey);
        }
        let name = match resolved {
            Some(ResolvedType::Generic(name, _)) => name,
            _ => written?,
        };
        match collection_type_id(name) {
            Some(CollectionTypeId::Set) => Some(HashedCollectionRole::SetElement),
            Some(CollectionTypeId::Dict) => Some(HashedCollectionRole::DictKey),
            _ if self.surface_type_named(name) == Some(SurfaceTypeId::HashMap) => Some(HashedCollectionRole::DictKey),
            _ => None,
        }
    }

    /// Collect the names of `type_params` that appear in `ty`.
    pub(in crate::typechecker) fn collect_named_type_params(
        ty: &ResolvedType,
        type_params: &[String],
        out: &mut Vec<String>,
    ) {
        match ty {
            ResolvedType::Named(name) | ResolvedType::TypeVar(name) => {
                if type_params.contains(name) && !out.contains(name) {
                    out.push(name.clone());
                }
            }
            ResolvedType::Generic(_, args) | ResolvedType::Tuple(args) => {
                for arg in args {
                    Self::collect_named_type_params(arg, type_params, out);
                }
            }
            ResolvedType::FrozenList(inner)
            | ResolvedType::FrozenSet(inner)
            | ResolvedType::Ref(inner)
            | ResolvedType::RefMut(inner) => Self::collect_named_type_params(inner, type_params, out),
            ResolvedType::FrozenDict(key, value) => {
                Self::collect_named_type_params(key, type_params, out);
                Self::collect_named_type_params(value, type_params, out);
            }
            _ => {}
        }
    }

    /// Refuse one set element or dict key type that lacks `Eq` or `Hash`, once per source location (#1758).
    pub(in crate::typechecker) fn refuse_unhashable_collection_member(
        &mut self,
        role: HashedCollectionRole,
        member_ty: &ResolvedType,
        span: Span,
    ) {
        if matches!(member_ty, ResolvedType::TypeToken(_)) {
            self.push_error_once(errors::type_token_operation_not_supported("hashing", span));
            return;
        }
        let Some((holder, missing)) = self.first_missing_derives(member_ty, &[DeriveId::Eq, DeriveId::Hash]) else {
            return;
        };
        if let Some(kind) = self.unhashed_union_member(&holder)
            && union_holds(member_ty, &holder)
        {
            let error = errors::union_key_member_not_hashed_yet(
                role,
                &self.diagnostic_type(member_ty),
                &self.diagnostic_type(&holder),
                kind,
                span,
            );
            self.push_error_once(error);
            return;
        }
        let error = errors::collection_member_lacks_hash_derives(
            role,
            &self.diagnostic_type(member_ty),
            &self.diagnostic_type(&holder),
            &missing,
            self.hash_remedy(&holder),
            span,
        );
        self.push_error_once(self.explain_operator_only_comparison(error, &holder, DeriveId::Eq));
    }

    /// A union member that a union's carrier cannot derive Eq and Hash through: a type parameter, or an imported Rust
    /// type, whatever its own bounds or implementations provide.
    pub(super) fn unhashed_union_member(&self, member: &ResolvedType) -> Option<errors::UnhashedUnionMember> {
        if self.generic_placeholder_name(member).is_some() {
            return Some(errors::UnhashedUnionMember::TypeParameter);
        }
        self.rust_identity_for_type(member)
            .map(|_| errors::UnhashedUnionMember::RustType)
    }

    /// Whether a destination annotation's element or key type lacks `Eq` or `Hash`, so its annotation was refused.
    ///
    /// A literal checked against such a destination is not refused again for the same element or key type; one
    /// checked against a type parameter or a hashable type still is, for its own elements.
    pub(in crate::typechecker) fn annotation_reports_unhashable_member(
        &self,
        expected_member: Option<&ResolvedType>,
    ) -> bool {
        expected_member.is_some_and(|ty| {
            matches!(ty, ResolvedType::TypeToken(_))
                || self
                    .first_missing_derives(ty, &[DeriveId::Eq, DeriveId::Hash])
                    .is_some()
        })
    }

    /// Refuse a generic call whose type argument lacks `Eq` or `Hash` where the callee hashes that type parameter
    /// (#1758).
    ///
    /// The callee's hashed parameters are part of its signature, inferred when it was collected
    /// ([`Self::infer_hash_key_type_params`]), so this runs at the call whatever the declaration order, for functions
    /// and methods of this module and of source modules it imports; a compiled library's callee carries them as `Eq`
    /// and `Hash` bounds instead, which the ordinary bound check applies. `bindings` are the call's bindings closed by
    /// its literal arguments ([`Self::bindings_closed_by_literal_arguments`]). A binding to the caller's own type
    /// parameter is not refused: the caller's signature carries the requirement on to its callers.
    pub(in crate::typechecker) fn refuse_unhashable_type_arguments(
        &mut self,
        callee_name: &str,
        callee: Option<&CanonicalSymbolId>,
        type_params: &[String],
        bindings: &HashMap<String, ResolvedType>,
        span: Span,
    ) {
        let Some(required) = callee
            .and_then(|identity| self.hash_key_inference.type_params.get(identity))
            .cloned()
        else {
            return;
        };
        for type_param in required.iter().filter(|type_param| type_params.contains(type_param)) {
            let Some(bound) = bindings
                .get(type_param)
                .filter(|bound| !Self::is_open_binding(bound, type_params))
            else {
                continue;
            };
            self.refuse_unhashable_type_argument(callee_name, type_param, bound, span);
        }
    }

    /// Refuse an open argument missing a callee's hash-key requirements. Inference can prove it within the project.
    /// A compiled library requires evidence in the caller's declaration (#1758).
    pub(in crate::typechecker) fn refuse_type_parameter_without_hash_bounds(
        &mut self,
        (callee_name, project_source): (&str, bool),
        type_param: &str,
        placeholder: &str,
        inferred: &[&TypeBoundInfo],
        bindings: &HashMap<String, ResolvedType>,
        span: Span,
    ) {
        let missing = inferred
            .iter()
            .filter(|bound| {
                if project_source {
                    !self.active_type_param_satisfies_bound_info(placeholder, bound, bindings)
                } else {
                    !self.active_type_param_declares_bound_info(placeholder, bound, bindings)
                }
            })
            .filter_map(|bound| derives::from_str(&bound.name))
            .map(derives::as_str)
            .collect::<Vec<_>>();
        if missing.is_empty() {
            return;
        }
        let error = errors::type_argument_lacks_hash_derives(
            callee_name,
            type_param,
            placeholder,
            placeholder,
            &missing,
            HashRemedy::TypeParameter,
            span,
        );
        self.push_error_once(error);
    }

    /// Refuse one type argument bound to a hashed type parameter when it is known to lack `Eq` or `Hash` (#1758).
    ///
    /// Shared by the callees whose requirement is inferred in this checker and by those whose signature carries it as
    /// inferred `Eq` and `Hash` bounds (a compiled library's): either way an unknown answer admits the call.
    pub(in crate::typechecker) fn refuse_unhashable_type_argument(
        &mut self,
        callee_name: &str,
        type_param: &str,
        argument: &ResolvedType,
        span: Span,
    ) {
        self.refuse_type_argument_missing_hash_derives(
            callee_name,
            type_param,
            argument,
            &[DeriveId::Eq, DeriveId::Hash],
            span,
        );
    }

    /// Report a failure against the exact hash derives retained for the callee's parameter.
    pub(in crate::typechecker) fn refuse_type_argument_missing_hash_derives(
        &mut self,
        callee_name: &str,
        type_param: &str,
        argument: &ResolvedType,
        required: &[DeriveId],
        span: Span,
    ) {
        let Some((holder, missing)) = self.first_missing_derives(argument, required) else {
            return;
        };
        let error = errors::type_argument_lacks_hash_derives(
            callee_name,
            type_param,
            &self.diagnostic_type(argument),
            &self.diagnostic_type(&holder),
            &missing,
            self.hash_remedy(&holder),
            span,
        );
        self.push_error_once(self.explain_operator_only_comparison(error, &holder, DeriveId::Eq));
    }

    /// Return a generic call's type-parameter bindings with each open one closed from a literal argument, for the
    /// checks of what the call instantiates its callee with.
    ///
    /// A literal argument checked against a parameter type that names a type parameter takes that placeholder as its
    /// own type (`[Tag.A]` against `list[T]` is a `list[T]`), so the binding stays open; the literal's elements say
    /// what the call instantiates the parameter with (`Tag`). A binding that is already closed is kept.
    pub(in crate::typechecker) fn bindings_closed_by_literal_arguments(
        &self,
        type_params: &[String],
        params: &[CallableParam],
        args: &[CallArg],
        bindings: &HashMap<String, ResolvedType>,
    ) -> HashMap<String, ResolvedType> {
        let mut literal_bindings = HashMap::new();
        for (expr, param) in Self::arguments_with_parameters(params, args) {
            if let Some(param) = param {
                self.literal_argument_bindings(&param.ty, expr, type_params, &mut literal_bindings);
            }
        }
        let mut closed = bindings.clone();
        for (type_param, ty) in literal_bindings {
            let open = closed
                .get(&type_param)
                .is_none_or(|bound| crate::typechecker::check_expr::binding_requires_context(bound, type_params));
            if open {
                closed.insert(type_param, ty);
            }
        }
        closed
    }

    /// Return the declaration identity of the function a call by name reaches, unless it is an overload set, whose
    /// bindings belong to one overload.
    pub(in crate::typechecker) fn called_function_identity(&self, callee_name: &str) -> Option<CanonicalSymbolId> {
        let symbol_id = self.symbols.lookup(callee_name)?;
        match &self.symbols.get(symbol_id)?.kind {
            SymbolKind::Function(_) => self.symbols.identity_of(symbol_id).cloned(),
            _ => None,
        }
    }

    /// Whether a binding is still open: unresolved, or one of the callee's own type parameters.
    pub(super) fn is_open_binding(bound: &ResolvedType, type_params: &[String]) -> bool {
        match bound {
            ResolvedType::Unknown | ResolvedType::CallSiteInfer => true,
            ResolvedType::TypeVar(name) | ResolvedType::Named(name) => type_params.contains(name),
            _ => false,
        }
    }

    /// Pair each argument with the parameter it binds: positional arguments in order over the ordinary parameters a
    /// call can bind positionally, named arguments by name. An unpacked argument ends the pairing, since it hides which
    /// parameters the arguments after it bind.
    pub(in crate::typechecker) fn arguments_with_parameters<'a, 'p>(
        params: &'p [CallableParam],
        args: &'a [CallArg],
    ) -> Vec<(&'a Spanned<Expr>, Option<&'p CallableParam>)> {
        Self::arguments_with_parameter_slots(params, args)
            .into_iter()
            .map(|(expression, slot)| (expression, slot.map(|slot| &params[slot])))
            .collect()
    }

    /// Keep the canonical source parameter slot while pairing arguments in evaluation order. Unpacking ends this
    /// projection, as in the derive caller; ownership consumers must refuse a truncated result rather than infer
    /// the hidden bindings. A named argument's evaluation position never changes its declaration slot.
    pub(in crate::typechecker) fn arguments_with_parameter_slots<'a>(
        params: &[CallableParam],
        args: &'a [CallArg],
    ) -> Vec<(&'a Spanned<Expr>, Option<usize>)> {
        let mut positional_params = params
            .iter()
            .enumerate()
            .filter(|(_, param)| param.kind == ParamKind::Normal && !param.is_partial_preset)
            .map(|(slot, _)| slot);
        let mut paired = Vec::new();
        for arg in args {
            match arg {
                CallArg::Positional(expr) => paired.push((expr, positional_params.next())),
                CallArg::Named(name, expr) => paired.push((
                    expr,
                    params.iter().position(|param| param.name() == Some(name.node.as_str())),
                )),
                CallArg::PositionalUnpack(_) | CallArg::KeywordUnpack(_) => break,
            }
        }
        paired
    }

    /// Recover type-parameter bindings from a literal argument's elements, following the parameter type's shape.
    ///
    /// Only a collection or tuple literal is read: any other argument's type is already what inference bound.
    pub(super) fn literal_argument_bindings(
        &self,
        param_ty: &ResolvedType,
        expr: &Spanned<Expr>,
        type_params: &[String],
        out: &mut HashMap<String, ResolvedType>,
    ) {
        match (param_ty, &expr.node) {
            (_, Expr::Paren(inner)) => self.literal_argument_bindings(param_ty, inner, type_params, out),
            (ResolvedType::Generic(name, args), Expr::List(entries))
                if collection_type_id(name) == Some(CollectionTypeId::List) =>
            {
                if let (Some(element_ty), Some(ListEntry::Element(first))) = (args.first(), entries.first()) {
                    self.literal_element_bindings(element_ty, first, type_params, out);
                }
            }
            (ResolvedType::Generic(name, args), Expr::Set(elements))
                if collection_type_id(name) == Some(CollectionTypeId::Set) =>
            {
                if let (Some(element_ty), Some(first)) = (args.first(), elements.first()) {
                    self.literal_element_bindings(element_ty, first, type_params, out);
                }
            }
            (ResolvedType::Generic(name, args), Expr::Dict(entries))
                if collection_type_id(name) == Some(CollectionTypeId::Dict) =>
            {
                if let ([key_ty, value_ty], Some(DictEntry::Pair(key, value))) = (args.as_slice(), entries.first()) {
                    self.literal_element_bindings(key_ty, key, type_params, out);
                    self.literal_element_bindings(value_ty, value, type_params, out);
                }
            }
            (ResolvedType::Tuple(items), Expr::Tuple(elements)) if items.len() == elements.len() => {
                for (item_ty, element) in items.iter().zip(elements) {
                    self.literal_element_bindings(item_ty, element, type_params, out);
                }
            }
            _ => {}
        }
    }

    /// Recover a binding from one element of a literal: its own type where the element type is a type parameter, or
    /// the bindings of a nested literal.
    pub(super) fn literal_element_bindings(
        &self,
        element_ty: &ResolvedType,
        element: &Spanned<Expr>,
        type_params: &[String],
        out: &mut HashMap<String, ResolvedType>,
    ) {
        match element_ty {
            ResolvedType::TypeVar(name) | ResolvedType::Named(name) if type_params.contains(name) => {
                if let Some(ty) = self.type_info.expr_type(element.span)
                    && !Self::is_open_binding(ty, type_params)
                {
                    out.entry(name.clone()).or_insert_with(|| ty.clone());
                }
            }
            _ => self.literal_argument_bindings(element_ty, element, type_params, out),
        }
    }

    /// Choose the remedy for the type that lacks `Eq` or `Hash`: a declared type adds derives, unless it has its own
    /// equality. One whose `__eq__` or `__ne__` compares two of its values (asked of [`comparison_supplies_trait`]),
    /// declared, inherited from a base class or supplied by a trait's default body, replaces it with derived `Eq` and
    /// `Hash` where it comes from; one whose `__eq__` serves only its operator cannot provide `Eq`. One that defines
    /// only `__hash__` also removes that method, which a set or dict never calls. A builtin cannot take derives.
    pub(in crate::typechecker) fn hash_remedy(&self, ty: &ResolvedType) -> HashRemedy {
        if matches!(ty, ResolvedType::Tuple(items) if items.len() > NATIVE_TUPLE_HASH_ARITY)
            || matches!(ty, ResolvedType::Generic(name, args)
                if collection_type_id(name) == Some(CollectionTypeId::Tuple) && args.len() > NATIVE_TUPLE_HASH_ARITY)
        {
            return HashRemedy::TupleArity(NATIVE_TUPLE_HASH_ARITY);
        }
        let (ResolvedType::Named(name) | ResolvedType::Generic(name, _)) = ty else {
            return HashRemedy::Builtin;
        };
        let Some((methods, type_params)) = (match self.lookup_semantic_type_info(name) {
            Some(TypeInfo::Builtin | TypeInfo::TypeAlias) | None => return HashRemedy::Builtin,
            Some(info) => comparison_methods(info),
        }) else {
            // A `rusttype`'s comparisons are its Rust type's own.
            return HashRemedy::AddDerives;
        };
        let authored_hash = methods.contains_key(HASH_DUNDER);
        let adopts_hash = self
            .lookup_semantic_type_info(name)
            .map(adopted_traits)
            .is_some_and(|adoptions| {
                adoptions
                    .iter()
                    .any(|adoption| self.bound_is_builtin_trait(adoption, TraitId::Hash))
            });
        let eq = magic_methods::as_str(MagicMethodId::Eq);
        let ne = magic_methods::comparison_as_str(ComparisonDunderId::Ne);
        let info = self.lookup_semantic_type_info(name);
        for dunder in [eq, ne] {
            let Some(method) = methods.get(dunder) else { continue };
            if comparison_supplies_trait(method, name, type_params) {
                let owner = match info {
                    Some(TypeInfo::Class(class)) => self
                        .inherited_comparison_owner(class, method)
                        .map_or(EqualityOwner::Own, |base| EqualityOwner::Base(base.to_owned())),
                    _ => EqualityOwner::Own,
                };
                return HashRemedy::AuthoredEquality {
                    dunder,
                    owner,
                    authored_hash,
                };
            }
            if dunder == eq {
                return HashRemedy::OperatorEquality;
            }
        }
        // An `__eq__` from a trait's default body, which the type neither declares nor inherits.
        let gotten = methods.keys().map(String::as_str).collect::<HashSet<_>>();
        if let Some(info) = info
            && let Some((trait_name, dunder, _)) = self
                .trait_default_methods(info, &gotten)
                .into_iter()
                .find(|(_, dunder, method)| *dunder == eq && comparison_supplies_trait(method, name, &[]))
        {
            return HashRemedy::AuthoredEquality {
                dunder,
                owner: EqualityOwner::Trait(trait_name),
                authored_hash,
            };
        }
        if authored_hash {
            HashRemedy::AuthoredHash { adopts_hash }
        } else {
            HashRemedy::AddDerives
        }
    }

    /// Push an error unless the same message was already reported at the same span.
    ///
    /// An annotation or expression can be checked more than once while its declaration is checked (a field and its
    /// default, for example); the refusal belongs to the source location, not to each pass over it.
    pub(super) fn push_error_once(&mut self, error: CompileError) {
        if !self
            .errors
            .iter()
            .any(|existing| existing.span == error.span && existing.message == error.message)
        {
            self.errors.push(error);
        }
    }
}

/// Whether `ty` holds a union with `member` among its members, at any depth.
fn union_holds(ty: &ResolvedType, member: &ResolvedType) -> bool {
    match ty {
        ResolvedType::Generic(name, args) if name == UNION_TYPE_NAME && args.contains(member) => true,
        ResolvedType::Generic(_, args) | ResolvedType::Tuple(args) => args.iter().any(|arg| union_holds(arg, member)),
        ResolvedType::FrozenList(inner) | ResolvedType::FrozenSet(inner) => union_holds(inner, member),
        ResolvedType::FrozenDict(key, value) => union_holds(key, member) || union_holds(value, member),
        _ => false,
    }
}
