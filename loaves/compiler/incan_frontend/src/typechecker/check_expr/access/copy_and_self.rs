//! Copy and clone classification, fresh values, and call-site `Self` substitution.

use incan_lang::lang::surface::constructors;
use incan_semantics_core::{SemanticSourceTargetKind, SymbolOrigin};

use super::{
    CallArg, CallableParam, CollectionTypeId, DeriveId, DeriveSupport, Expr, ImplementationTraitBoundInfo,
    ImplementationTypeParamInfo, MethodInfo, ResolvedType, Spanned, SurfaceTypeId, TraitId, TypeChecker, TypeInfo,
    collection_type_id, core_traits, substitute_resolved_type, surface_types, type_param_subst_map,
};
use crate::typechecker::ownership_contracts::type_answers::TypeQuestion;

impl TypeChecker {
    /// Check if a type is copyable.
    pub(in crate::typechecker) fn is_copy_type(&self, ty: &ResolvedType) -> bool {
        matches!(
            ty,
            ResolvedType::Never
                | ResolvedType::Int
                | ResolvedType::Float
                | ResolvedType::Numeric(_)
                | ResolvedType::Bool
                | ResolvedType::Unit
                | ResolvedType::Ref(_)
                | ResolvedType::RefMut(_)
                | ResolvedType::TypeToken(_)
        )
    }

    /// Check if a type is cloneable.
    ///
    /// The derive relation answers wherever it knows the type, including every stdlib surface type the registry
    /// records (so `Mutex[T]` clones and `JoinHandle[T]` does not). An unknown answer keeps this check's own policy:
    /// a type parameter by its active bounds, a Rust-origin type refused, an unresolved type admitted. A stored
    /// callable view carries an object-safe clone operation for its concrete environment.
    pub(in crate::typechecker) fn is_clone_type(&self, ty: &ResolvedType) -> bool {
        self.answer_type(TypeQuestion::Clones, ty, || self.derived_clone_type(ty))
    }

    /// Read the derive relation without keeping the answer for a body's record.
    fn derived_clone_type(&self, ty: &ResolvedType) -> bool {
        if ty.stored_callable_signature().is_some() {
            return !ty.stored_callable_requires_mut();
        }
        match self.derive_support(ty, DeriveId::Clone) {
            DeriveSupport::Supported => return true,
            DeriveSupport::Missing(_) => return false,
            DeriveSupport::Unknown => {}
        }
        match ty {
            ResolvedType::Never
            | ResolvedType::Int
            | ResolvedType::Float
            | ResolvedType::Numeric(_)
            | ResolvedType::Bool
            | ResolvedType::Str
            | ResolvedType::Bytes
            | ResolvedType::FrozenStr
            | ResolvedType::FrozenBytes
            | ResolvedType::Unit => true,
            ResolvedType::FrozenList(inner) | ResolvedType::FrozenSet(inner) => self.derived_clone_type(inner),
            ResolvedType::FrozenDict(k, v) => self.derived_clone_type(k) && self.derived_clone_type(v),
            ResolvedType::Tuple(items) => items.iter().all(|t| self.derived_clone_type(t)),
            ResolvedType::Generic(name, args) => {
                if let Some(id) = surface_types::from_str(name.as_str()) {
                    return match id {
                        SurfaceTypeId::Vec => args.first().is_none_or(|t| self.derived_clone_type(t)),
                        SurfaceTypeId::HashMap => {
                            let key_ok = args.first().is_none_or(|t| self.derived_clone_type(t));
                            let val_ok = args.get(1).is_none_or(|t| self.derived_clone_type(t));
                            key_ok && val_ok
                        }
                        _ => false,
                    };
                }
                match collection_type_id(name.as_str()) {
                    Some(CollectionTypeId::List) | Some(CollectionTypeId::Set) | Some(CollectionTypeId::Option) => {
                        args.first().is_none_or(|t| self.derived_clone_type(t))
                    }
                    Some(CollectionTypeId::Dict) => {
                        let key_ok = args.first().is_none_or(|t| self.derived_clone_type(t));
                        let val_ok = args.get(1).is_none_or(|t| self.derived_clone_type(t));
                        key_ok && val_ok
                    }
                    Some(CollectionTypeId::Result) => {
                        let ok_ok = args.first().is_none_or(|t| self.derived_clone_type(t));
                        let err_ok = args.get(1).is_none_or(|t| self.derived_clone_type(t));
                        ok_ok && err_ok
                    }
                    // A generator is a one-shot runtime iterator; it has no copy.
                    Some(CollectionTypeId::Generator) => false,
                    _ => args.iter().all(|t| self.derived_clone_type(t)),
                }
            }
            ResolvedType::Named(name) => {
                if let Some(id) = surface_types::from_str(name.as_str()) {
                    return matches!(id, SurfaceTypeId::Html);
                }
                matches!(
                    self.lookup_type_info(name),
                    Some(TypeInfo::Builtin)
                        | Some(TypeInfo::Class(_))
                        | Some(TypeInfo::Model(_))
                        | Some(TypeInfo::Newtype(_))
                        | Some(TypeInfo::Enum(_))
                )
            }
            ResolvedType::Ref(_)
            | ResolvedType::RefMut(_)
            | ResolvedType::TypeToken(_)
            | ResolvedType::Trait(_)
            | ResolvedType::Function(_, _)
            | ResolvedType::SelfType => true,
            ResolvedType::TypeVar(name) => self.active_type_param_has_builtin_bound(name, TraitId::Clone),
            ResolvedType::CallSiteInfer => false,
            // RFC 041: provenance is known, but Incan does not yet query Rust for `Copy`/`Clone`; do not assume.
            ResolvedType::RustPath(_) => false,
            ResolvedType::Unknown => true,
        }
    }

    /// Return whether an active type parameter has a builtin bound.
    pub(super) fn active_type_param_has_builtin_bound(&self, type_param: &str, trait_id: TraitId) -> bool {
        let expected = core_traits::as_str(trait_id);
        self.innermost_type_param_bounds(type_param).is_some_and(|bounds| {
            bounds
                .iter()
                .any(|bound| bound.name == expected || Self::type_bound_source_name(bound) == expected)
        })
    }

    /// Return whether `expr` builds a new value without taking anything out of an existing place, so storing it moves
    /// the value and needs no copy (#1821).
    ///
    /// Literals and owned call results produce new storage. A call's inputs are checked against its own signature
    /// and do not determine whether its result can be moved. A constructor exposes its payloads to ownership
    /// checking, so each payload must itself be new or copyable. A read of a stored value is never fresh. The body
    /// decides separately whether an appended local binding is given up at that read (`appended_values`).
    pub(super) fn is_fresh_value(&self, expr: &Spanned<Expr>) -> bool {
        self.fresh_value_with_reads(expr, true)
    }

    /// A result may reuse a stored value only through its checked Copy guarantee. Fresh owned call results still
    /// follow their named function's input and return contract; constructor payloads never acquire an implicit clone.
    pub(in crate::typechecker) fn is_fresh_or_copy_value(&self, expr: &Spanned<Expr>) -> bool {
        self.fresh_value_with_reads(expr, false)
            || self
                .type_info
                .expr_type(expr.span)
                .is_some_and(|ty| self.input_copy_value(ty))
    }

    /// Identify a call that constructs storage from its arguments, using the checked declaration identity or
    /// selected field binding. Fresh-value classification and closure input proof share this constructor boundary.
    pub(in crate::typechecker) fn is_constructor_call(&self, span: crate::ast::Span) -> bool {
        self.type_info.resolved_identity(span).is_some_and(|identity| {
            matches!(
                identity.kind,
                SemanticSourceTargetKind::Variant
                    | SemanticSourceTargetKind::Model
                    | SemanticSourceTargetKind::Class
                    | SemanticSourceTargetKind::Newtype
            ) || identity.origin == SymbolOrigin::Builtin
                && constructors::from_str(&identity.declaration_name).is_some()
        }) || self.type_info.calls.constructor_field_bindings.contains_key(&span)
    }

    /// Apply the existing fresh-value classification with the boundary's permitted stored reads. Ordinary append
    /// materialization permits Clone; a repeatable closure result permits only Copy unless its body clones explicitly.
    fn fresh_value_with_reads(&self, expr: &Spanned<Expr>, clone_reads: bool) -> bool {
        let arguments_are_fresh_or_copyable = |args: &[CallArg]| {
            args.iter().all(|arg| match arg {
                CallArg::Positional(value) | CallArg::Named(_, value) => {
                    if clone_reads {
                        self.is_fresh_or_copyable_value(value)
                    } else {
                        self.is_fresh_or_copy_value(value)
                    }
                }
                CallArg::PositionalUnpack(_) | CallArg::KeywordUnpack(_) => false,
            })
        };
        match &expr.node {
            Expr::Literal(_) | Expr::FString(_) => true,
            Expr::Paren(inner) | Expr::Try(inner) => self.fresh_value_with_reads(inner, clone_reads),
            Expr::Constructor(_, args) => arguments_are_fresh_or_copyable(args),
            Expr::Call(_, _, args) | Expr::MethodCall(_, _, _, args) => {
                if self.is_constructor_call(expr.span) {
                    return arguments_are_fresh_or_copyable(args);
                }
                self.type_info.expr_type(expr.span).is_some_and(|ty| {
                    !matches!(
                        ty,
                        ResolvedType::Ref(_) | ResolvedType::RefMut(_) | ResolvedType::Unknown
                    )
                })
            }
            _ => false,
        }
    }

    /// Return whether `expr` is a new value ([`Self::is_fresh_value`]) or has a checked type that is `Copy` or `Clone`,
    /// so a value built from it takes nothing out of a place the program may use again.
    ///
    /// A part whose type the checker did not record counts as neither, which keeps the enclosing append's `Clone`
    /// requirement.
    pub(super) fn is_fresh_or_copyable_value(&self, expr: &Spanned<Expr>) -> bool {
        self.is_fresh_value(expr)
            || self
                .type_info
                .expr_type(expr.span)
                .is_some_and(|ty| self.is_copy_type(ty) || self.is_clone_type(ty))
    }

    /// [`ResolvedType::SelfType`] in a trait method signature means the receiver type for this call site.
    pub(super) fn concrete_type_for_trait_self(&self, receiver: &ResolvedType) -> ResolvedType {
        match receiver {
            // RFC 164: a method called through a shared or exclusive borrow is called on the value the borrow names,
            // so `Self` is that value's type, not the borrow's.
            ResolvedType::Ref(referent) | ResolvedType::RefMut(referent) => self.concrete_type_for_trait_self(referent),
            ResolvedType::Generic(name, args) => ResolvedType::Generic(name.clone(), args.clone()),
            ResolvedType::Named(name) => {
                let n_params = self
                    .lookup_semantic_type_info(name)
                    .map(|info| match info {
                        TypeInfo::Model(m) => m.type_params.len(),
                        TypeInfo::Class(c) => c.type_params.len(),
                        TypeInfo::Enum(e) => e.type_params.len(),
                        TypeInfo::Newtype(n) => n.type_params.len(),
                        _ => 0,
                    })
                    .unwrap_or(0);
                if n_params > 0 {
                    ResolvedType::Generic(name.clone(), vec![ResolvedType::Unknown; n_params])
                } else {
                    receiver.clone()
                }
            }
            _ => receiver.clone(),
        }
    }

    /// Replace every [`ResolvedType::SelfType`] in `ty` using the **call-site** receiver.
    ///
    /// For method **bodies**, `TypeChecker::concretize_self_type_in_annotation` in `check_decl.rs` maps `Self` to the
    /// owner's `self_ty` while checking the implementation. At a **call site**, `Self` means the instantiated
    /// receiver (for example `DataFrame[Order]` when calling on `x: DataFrame[Order]`).
    pub(in crate::typechecker) fn substitute_self_in_resolved_type(
        &self,
        ty: ResolvedType,
        receiver: &ResolvedType,
    ) -> ResolvedType {
        match ty {
            ResolvedType::SelfType => self.concrete_type_for_trait_self(receiver),
            ResolvedType::Generic(name, args) => ResolvedType::Generic(
                name,
                args.into_iter()
                    .map(|a| self.substitute_self_in_resolved_type(a, receiver))
                    .collect(),
            ),
            ResolvedType::Tuple(items) => ResolvedType::Tuple(
                items
                    .into_iter()
                    .map(|a| self.substitute_self_in_resolved_type(a, receiver))
                    .collect(),
            ),
            ResolvedType::FrozenList(inner) => {
                ResolvedType::FrozenList(Box::new(self.substitute_self_in_resolved_type(*inner, receiver)))
            }
            ResolvedType::FrozenSet(inner) => {
                ResolvedType::FrozenSet(Box::new(self.substitute_self_in_resolved_type(*inner, receiver)))
            }
            ResolvedType::FrozenDict(k, v) => ResolvedType::FrozenDict(
                Box::new(self.substitute_self_in_resolved_type(*k, receiver)),
                Box::new(self.substitute_self_in_resolved_type(*v, receiver)),
            ),
            ResolvedType::Ref(inner) => {
                ResolvedType::Ref(Box::new(self.substitute_self_in_resolved_type(*inner, receiver)))
            }
            ResolvedType::RefMut(inner) => {
                ResolvedType::RefMut(Box::new(self.substitute_self_in_resolved_type(*inner, receiver)))
            }
            other => other,
        }
    }

    /// Substitute call-site `Self` and the selected receiver owner's binders inside a backend trait-dispatch target.
    ///
    /// The selected trait instantiation is carried separately from the method signature. Both must receive the same
    /// receiver substitution so a source target such as `Index[list[str], Self]` emits `Index<Vec<String>, Box>` at
    /// the call site rather than an illegal bare Rust `Self`. Adoption arguments belong to the receiver declaration,
    /// so `Shelf[T] with Sliceable[T]` called on `Shelf[str]` must retain `str`, not its owner's free `T`.
    pub(super) fn method_dispatch_substituting_call_site_self(
        &self,
        dispatch: crate::typechecker::ResolvedMethodDispatch,
        receiver: &ResolvedType,
    ) -> crate::typechecker::ResolvedMethodDispatch {
        let owner_bindings = self.receiver_owner_type_bindings(receiver);
        match dispatch {
            crate::typechecker::ResolvedMethodDispatch::Trait {
                trait_name,
                module_path,
                type_args,
                implementation_type_params,
                receiver_is_mutable,
            } => crate::typechecker::ResolvedMethodDispatch::Trait {
                trait_name,
                module_path,
                type_args: type_args
                    .into_iter()
                    .map(|ty| {
                        substitute_resolved_type(&self.substitute_self_in_resolved_type(ty, receiver), &owner_bindings)
                    })
                    .collect(),
                implementation_type_params: implementation_type_params
                    .into_iter()
                    .map(|type_param| ImplementationTypeParamInfo {
                        name: type_param.name,
                        bounds: type_param
                            .bounds
                            .into_iter()
                            .map(|bound| ImplementationTraitBoundInfo {
                                trait_path: bound.trait_path,
                                type_args: bound
                                    .type_args
                                    .into_iter()
                                    .map(|ty| self.substitute_self_in_resolved_type(ty, receiver))
                                    .collect(),
                                associated_types: bound
                                    .associated_types
                                    .into_iter()
                                    .map(|(name, ty)| (name, self.substitute_self_in_resolved_type(ty, receiver)))
                                    .collect(),
                                origin: bound.origin,
                            })
                            .collect(),
                    })
                    .collect(),
                receiver_is_mutable,
            },
        }
    }

    /// Read a nominal receiver's declared parameter binding without inferring any arguments from operand carriers.
    /// Trait receivers and incomplete owner applications supply no additional binding scope.
    pub(super) fn receiver_owner_type_bindings(
        &self,
        receiver: &ResolvedType,
    ) -> std::collections::HashMap<String, ResolvedType> {
        let ResolvedType::Generic(name, arguments) = receiver else {
            return std::collections::HashMap::new();
        };
        let parameters = match self.lookup_semantic_type_info(name) {
            Some(TypeInfo::Model(owner)) => &owner.type_params,
            Some(TypeInfo::Class(owner)) => &owner.type_params,
            Some(TypeInfo::Newtype(owner)) => &owner.type_params,
            Some(TypeInfo::Enum(owner)) => &owner.type_params,
            _ => return std::collections::HashMap::new(),
        };
        if parameters.len() != arguments.len() {
            return std::collections::HashMap::new();
        }
        type_param_subst_map(parameters, arguments)
    }

    /// Build formal parameter types and return type for a method call, replacing [`ResolvedType::SelfType`] with the
    /// instantiated receiver.
    ///
    /// [`MethodInfo`] in the symbol table stores `Self` literally. At a call site, `Self` means the concrete receiver
    /// type (for example the `T` of `List[T]` when calling on a `List[int]` value). A receiverless inherited
    /// method keeps the declaring type. Both inherent and trait dispatch
    /// use this before [`Self::validate_method_call_args`] and before RFC 054 explicit type-argument substitution and
    /// inference (`check_generic_method_call` in the `calls` submodule).
    ///
    /// Returns `(params, return_type)` with `Self` resolved; method-level type parameters may still appear as
    /// [`ResolvedType::TypeVar`] until inference completes.
    pub(in crate::typechecker::check_expr) fn method_types_substituting_call_site_self(
        &self,
        method_info: &MethodInfo,
        receiver_ty: &ResolvedType,
    ) -> (Vec<CallableParam>, ResolvedType) {
        let declaring_receiver = match (&method_info.identity, method_info.receiver) {
            (Some(member), None) => self.inherited_associated_receiver(receiver_ty, member),
            _ => None,
        };
        let receiver_ty = declaring_receiver.as_ref().unwrap_or(receiver_ty);
        let params = method_info
            .params
            .iter()
            .map(|param| CallableParam {
                name: param.name.clone(),
                ty: self.substitute_self_in_resolved_type(param.ty.clone(), receiver_ty),
                surface_type_name: param.surface_type_name.clone(),
                kind: param.kind,
                has_default: param.has_default,
                is_partial_preset: param.is_partial_preset,
                is_mut: param.is_mut,
            })
            .collect();
        let return_type = self.substitute_self_in_resolved_type(method_info.return_type.clone(), receiver_ty);
        (params, return_type)
    }
}
