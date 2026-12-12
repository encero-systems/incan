//! Collection helpers for the first pass (fields/methods + derive-driven injections).

use std::collections::{HashMap, HashSet};

use crate::ast::{FieldDecl, Ident, MethodAliasDecl, MethodDecl, ParamKind, PropertyDecl, Spanned, Type, TypeParam};
use crate::symbols::{
    CallableParam, FieldInfo, MethodInfo, MethodScope, PropertyInfo, ResolvedType, ScopeKind, TypeBoundInfo,
};
use crate::typechecker::{BodyIrPropertyBindingInfo, FunctionBindingInfo, TypeChecker};
use incan_lang::lang::derives::{self, DeriveId};
use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind};

/// Build the resolved surface type for a declaration owner while that owner is still being collected.
///
/// During first-pass collection the owner type symbol is not yet registered, so simple self-references like `->
/// Session` would otherwise fall back to `TypeVar("Session")`.
pub(super) fn owner_resolved_type(owner_name: &str, owner_type_params: &[TypeParam]) -> ResolvedType {
    if owner_type_params.is_empty() {
        return ResolvedType::Named(owner_name.to_string());
    }
    ResolvedType::Generic(
        owner_name.to_string(),
        owner_type_params
            .iter()
            .map(|tp| ResolvedType::TypeVar(tp.name.clone()))
            .collect(),
    )
}

/// Replace unresolved simple self-references with the concrete owner type during declaration collection.
///
/// This is intentionally narrow: only `TypeVar(owner_name)` is rewritten. Other unknown names must keep flowing as
/// unresolved placeholders so forward references do not silently become owner-self references.
fn resolve_owner_self_reference(
    ty: ResolvedType,
    owner_name: Option<&str>,
    owner_self_ty: Option<&ResolvedType>,
) -> ResolvedType {
    let Some(owner_name) = owner_name else {
        return ty;
    };
    let Some(owner_self_ty) = owner_self_ty else {
        return ty;
    };

    match ty {
        ResolvedType::TypeVar(name) if name == owner_name => owner_self_ty.clone(),
        ResolvedType::Generic(name, args) => ResolvedType::Generic(
            name,
            args.into_iter()
                .map(|arg| resolve_owner_self_reference(arg, Some(owner_name), Some(owner_self_ty)))
                .collect(),
        ),
        ResolvedType::Function(params, ret) => ResolvedType::Function(
            params
                .into_iter()
                .map(|param| CallableParam {
                    name: param.name,
                    ty: resolve_owner_self_reference(param.ty, Some(owner_name), Some(owner_self_ty)),
                    surface_type_name: param.surface_type_name,
                    kind: param.kind,
                    has_default: param.has_default,
                    is_partial_preset: param.is_partial_preset,
                    is_mut: param.is_mut,
                })
                .collect(),
            Box::new(resolve_owner_self_reference(
                *ret,
                Some(owner_name),
                Some(owner_self_ty),
            )),
        ),
        ResolvedType::Tuple(items) => ResolvedType::Tuple(
            items
                .into_iter()
                .map(|item| resolve_owner_self_reference(item, Some(owner_name), Some(owner_self_ty)))
                .collect(),
        ),
        ResolvedType::FrozenList(inner) => ResolvedType::FrozenList(Box::new(resolve_owner_self_reference(
            *inner,
            Some(owner_name),
            Some(owner_self_ty),
        ))),
        ResolvedType::FrozenSet(inner) => ResolvedType::FrozenSet(Box::new(resolve_owner_self_reference(
            *inner,
            Some(owner_name),
            Some(owner_self_ty),
        ))),
        ResolvedType::FrozenDict(key, value) => ResolvedType::FrozenDict(
            Box::new(resolve_owner_self_reference(
                *key,
                Some(owner_name),
                Some(owner_self_ty),
            )),
            Box::new(resolve_owner_self_reference(
                *value,
                Some(owner_name),
                Some(owner_self_ty),
            )),
        ),
        ResolvedType::Ref(inner) => ResolvedType::Ref(Box::new(resolve_owner_self_reference(
            *inner,
            Some(owner_name),
            Some(owner_self_ty),
        ))),
        ResolvedType::RefMut(inner) => ResolvedType::RefMut(Box::new(resolve_owner_self_reference(
            *inner,
            Some(owner_name),
            Some(owner_self_ty),
        ))),
        other => other,
    }
}

/// Return declared type parameter names as a set.
pub(in crate::typechecker) fn type_param_name_set(
    owner_type_params: &[TypeParam],
    method_type_params: &[TypeParam],
) -> HashSet<String> {
    owner_type_params
        .iter()
        .chain(method_type_params.iter())
        .map(|param| param.name.clone())
        .collect()
}

/// Give occurrences of the selected declaration's binders their substitutable type-variable representation.
pub(in crate::typechecker) fn shadow_declared_type_params(
    ty: ResolvedType,
    type_param_names: &HashSet<String>,
) -> ResolvedType {
    match ty {
        ResolvedType::Named(name) | ResolvedType::TypeVar(name) if type_param_names.contains(&name) => {
            ResolvedType::TypeVar(name)
        }
        ResolvedType::Generic(name, args) => ResolvedType::Generic(
            name,
            args.into_iter()
                .map(|arg| shadow_declared_type_params(arg, type_param_names))
                .collect(),
        ),
        ResolvedType::Function(params, ret) => ResolvedType::Function(
            params
                .into_iter()
                .map(|param| CallableParam {
                    name: param.name,
                    ty: shadow_declared_type_params(param.ty, type_param_names),
                    surface_type_name: param.surface_type_name,
                    kind: param.kind,
                    has_default: param.has_default,
                    is_partial_preset: param.is_partial_preset,
                    is_mut: param.is_mut,
                })
                .collect(),
            Box::new(shadow_declared_type_params(*ret, type_param_names)),
        ),
        ResolvedType::Tuple(items) => ResolvedType::Tuple(
            items
                .into_iter()
                .map(|item| shadow_declared_type_params(item, type_param_names))
                .collect(),
        ),
        ResolvedType::FrozenList(inner) => {
            ResolvedType::FrozenList(Box::new(shadow_declared_type_params(*inner, type_param_names)))
        }
        ResolvedType::FrozenSet(inner) => {
            ResolvedType::FrozenSet(Box::new(shadow_declared_type_params(*inner, type_param_names)))
        }
        ResolvedType::FrozenDict(key, value) => ResolvedType::FrozenDict(
            Box::new(shadow_declared_type_params(*key, type_param_names)),
            Box::new(shadow_declared_type_params(*value, type_param_names)),
        ),
        ResolvedType::Ref(inner) => ResolvedType::Ref(Box::new(shadow_declared_type_params(*inner, type_param_names))),
        ResolvedType::RefMut(inner) => {
            ResolvedType::RefMut(Box::new(shadow_declared_type_params(*inner, type_param_names)))
        }
        ResolvedType::TypeToken(inner) => {
            ResolvedType::TypeToken(Box::new(shadow_declared_type_params(*inner, type_param_names)))
        }
        other => other,
    }
}

/// Resolve a declared source type into a checked type.
pub(super) fn resolve_declared_type(
    checker: &mut TypeChecker,
    ty: &Spanned<Type>,
    type_param_names: &HashSet<String>,
    owner_name: Option<&str>,
    owner_self_ty: Option<&ResolvedType>,
) -> ResolvedType {
    let resolved = checker.resolve_type_checked(ty);
    let owner_name = owner_name.filter(|name| !type_param_names.contains(*name));
    resolve_owner_self_reference(resolved, owner_name, owner_self_ty)
}

/// Build method symbol metadata from one declared method while resolving owner `Self` references.
fn method_info_from_decl(
    method: &Spanned<MethodDecl>,
    checker: &mut TypeChecker,
    owner_name: Option<&str>,
    owner_type_params: &[TypeParam],
    owner_self_ty: Option<&ResolvedType>,
    members_type_private: bool,
) -> MethodInfo {
    let active_type_params = type_param_name_set(owner_type_params, &method.node.type_params);
    let type_params: Vec<String> = method.node.type_params.iter().map(|tp| tp.name.clone()).collect();
    let type_param_bounds: HashMap<String, Vec<String>> = method
        .node
        .type_params
        .iter()
        .map(|tp| {
            (
                tp.name.clone(),
                tp.bounds
                    .iter()
                    .map(|bound| {
                        let bootstrap = checker.bootstrap_callable_bound(bound);
                        checker.resolve_generic_bound_name(&bootstrap.as_ref().unwrap_or(bound).name, method.span)
                    })
                    .collect(),
            )
        })
        .collect();
    let type_param_bound_details: HashMap<String, Vec<TypeBoundInfo>> = method
        .node
        .type_params
        .iter()
        .map(|tp| {
            (
                tp.name.clone(),
                tp.bounds
                    .iter()
                    .map(|bound| {
                        let bootstrap = checker.bootstrap_callable_bound(bound);
                        let bound = bootstrap.as_ref().unwrap_or(bound);
                        TypeBoundInfo {
                            name: checker.resolve_generic_bound_name(&bound.name, method.span),
                            source_name: checker.trait_bound_source_name(&bound.name),
                            type_args: bound
                                .type_args
                                .iter()
                                .map(|type_arg| {
                                    resolve_declared_type(
                                        checker,
                                        type_arg,
                                        &active_type_params,
                                        owner_name,
                                        owner_self_ty,
                                    )
                                })
                                .collect(),
                            module_path: checker.trait_bound_module_path(&bound.name),
                            implementation_type_params: Vec::new(),
                            inferred: false,
                        }
                    })
                    .collect(),
            )
        })
        .collect();
    // A trait slot (collected without an owner) declares its borrows as explicit input obligations its
    // implementations inherit.
    let route = checker.result_route(
        &method.node.params,
        &method.node.return_type,
        method.node.result_source.as_ref(),
    );
    let explicit_borrows = owner_name.is_none()
        || checker.signature_keeps_explicit_borrows(&method.node.params, &route.result, route.source);
    let params: Vec<CallableParam> = method
        .node
        .params
        .iter()
        .map(|p| {
            let surface_type_name = checker.alias_surface_type_name(&p.node.ty.node);
            let annotation = checker.parameter_annotation(p, explicit_borrows);
            let ty = resolve_declared_type(checker, &annotation, &active_type_params, owner_name, owner_self_ty);
            let ty = checker.canonical_borrow_type(ty, explicit_borrows);
            let is_mut = checker.def_param_shows_changes_to_caller(&p.node, &ty);
            let ty = checker.callable_value_annotation(ty, &annotation.node, p.node.is_mut);
            CallableParam::named_with_default(p.node.name.clone(), ty, p.node.kind, p.node.default.is_some())
                .with_mut(is_mut)
                .with_surface_type_name(surface_type_name)
        })
        .collect();
    let return_type = resolve_declared_type(checker, &route.result, &active_type_params, owner_name, owner_self_ty);
    let trait_target = method.node.trait_target.as_ref().map(|target| TypeBoundInfo {
        name: checker.resolve_trait_bound_name(&target.node.name, target.span),
        source_name: checker.trait_bound_source_name(&target.node.name),
        type_args: target
            .node
            .type_args
            .iter()
            .map(|type_arg| resolve_declared_type(checker, type_arg, &active_type_params, owner_name, owner_self_ty))
            .collect(),
        module_path: checker.trait_bound_module_path(&target.node.name),
        implementation_type_params: Vec::new(),
        inferred: false,
    });
    let identity =
        checker
            .symbols
            .member_declaration_identity(&method.node.name, SemanticSourceTargetKind::Method, method.span);
    checker.record_caller_visible_mut_params(Some(&identity), &method.node.params, &params);
    MethodInfo {
        read_decorators: Vec::new(),
        identity: Some(identity),
        scope: MethodScope::written(method.node.visibility, members_type_private),
        owner: owner_name.map(str::to_string),
        type_params,
        type_param_bounds,
        type_param_bound_details,
        trait_target,
        receiver: method.node.receiver,
        params,
        return_type,
        is_async: method.node.is_async(),
        has_body: method.node.body.is_some(),
        alias_of: None,
        made_private: crate::symbols::made_private_from_decorators(&method.node.decorators),
    }
}

/// Collect methods from method declarations into grouped overloads, preserving same-name declarations. An unmarked
/// method is private to its type when the type's unmarked members are ([`crate::symbols::members_are_type_private`]).
pub(super) fn collect_method_overloads(
    methods: &[Spanned<MethodDecl>],
    checker: &mut TypeChecker,
    owner_name: Option<&str>,
    owner_type_params: &[TypeParam],
    members_type_private: bool,
) -> HashMap<String, Vec<MethodInfo>> {
    let owner_self_ty = owner_name.map(|name| owner_resolved_type(name, owner_type_params));
    let mut overloads: HashMap<String, Vec<MethodInfo>> = HashMap::new();
    for method in methods {
        if !checker.member_binding_is_active(method.span) {
            continue;
        }
        let scope = ScopeKind::Method {
            receiver: method.node.receiver,
        };
        let info = checker.with_signature_binders(scope, &method.node.type_params, |checker| {
            method_info_from_decl(
                method,
                checker,
                owner_name,
                owner_type_params,
                owner_self_ty.as_ref(),
                members_type_private,
            )
        });
        overloads.entry(method.node.name.clone()).or_default().push(info);
    }
    overloads
}

/// Collapse grouped methods to the legacy single-method map, keeping the last declaration as before.
pub(super) fn collect_methods_from_overloads(
    overloads: &HashMap<String, Vec<MethodInfo>>,
) -> HashMap<String, MethodInfo> {
    overloads
        .iter()
        .filter_map(|(name, methods)| methods.last().cloned().map(|method| (name.clone(), method)))
        .collect()
}

/// Project same-type method aliases onto the target method metadata.
fn apply_method_aliases(
    aliases: &[Spanned<MethodAliasDecl>],
    checker: &TypeChecker,
    methods: &mut HashMap<String, MethodInfo>,
    overloads: &mut HashMap<String, Vec<MethodInfo>>,
) -> HashMap<String, String> {
    let mut method_aliases = HashMap::new();
    for alias in aliases {
        if !checker.member_binding_is_active(alias.span) {
            continue;
        }
        let target = alias.node.target.clone();
        method_aliases
            .entry(alias.node.name.clone())
            .or_insert_with(|| target.clone());

        if let Some(target_overloads) = overloads.get(&target).cloned() {
            let alias_overloads: Vec<_> = target_overloads
                .into_iter()
                .map(|mut info| {
                    info.alias_of = Some(target.clone());
                    info
                })
                .collect();
            if let Some(last) = alias_overloads.last().cloned() {
                methods.insert(alias.node.name.clone(), last);
            }
            overloads.insert(alias.node.name.clone(), alias_overloads);
        } else if let Some(mut info) = methods.get(&target).cloned() {
            info.alias_of = Some(target.clone());
            methods.insert(alias.node.name.clone(), info.clone());
            overloads.insert(alias.node.name.clone(), vec![info]);
        }
    }
    method_aliases
}

/// Collect same-type method alias metadata into method maps and alias maps.
pub(super) fn collect_method_aliases(
    aliases: &[Spanned<MethodAliasDecl>],
    checker: &TypeChecker,
    methods: &mut HashMap<String, MethodInfo>,
    overloads: &mut HashMap<String, Vec<MethodInfo>>,
) -> HashMap<String, String> {
    apply_method_aliases(aliases, checker, methods, overloads)
}

/// Insert a compiler-injected method into both the legacy method map and overload groups.
fn insert_injected_method(
    methods: &mut HashMap<String, MethodInfo>,
    overloads: &mut HashMap<String, Vec<MethodInfo>>,
    name: impl Into<String>,
    info: MethodInfo,
) {
    let name = name.into();
    methods.insert(name.clone(), info.clone());
    overloads.insert(name, vec![info]);
}

/// Collect fields from field declarations into a `HashMap`.
pub(super) fn collect_fields(
    fields: &[Spanned<FieldDecl>],
    checker: &mut TypeChecker,
    owner: &str,
    owner_type_params: &[TypeParam],
    members_type_private: bool,
) -> HashMap<String, FieldInfo> {
    let owner_self_ty = owner_resolved_type(owner, owner_type_params);
    let active_type_params = type_param_name_set(owner_type_params, &[]);
    let active_fields = fields
        .iter()
        .filter(|field| checker.member_binding_is_active(field.span))
        .collect::<Vec<_>>();
    active_fields
        .into_iter()
        .map(|f| {
            let mut ty = resolve_declared_type(
                checker,
                &f.node.ty,
                &active_type_params,
                Some(owner),
                Some(&owner_self_ty),
            );
            let identity =
                checker
                    .symbols
                    .member_declaration_identity(&f.node.name, SemanticSourceTargetKind::Field, f.span);
            if checker.is_callable_view_annotation(&f.node.ty.node) {
                ty = checker.callable_value_annotation(ty, &f.node.ty.node, false);
                checker
                    .type_info
                    .declarations
                    .callable_view_fields
                    .insert(identity.clone());
            }
            (
                f.node.name.clone(),
                FieldInfo {
                    identity: Some(identity),
                    record_identity: crate::symbols::field_record_identity(&f.node),
                    record_canonical: crate::symbols::field_record_canonical(&f.node),
                    renamed_from: crate::symbols::field_renamed_from(&f.node),
                    renamed_from_lifecycle: crate::symbols::field_renamed_from_lifecycle(&f.node),
                    default_is_empty: crate::symbols::field_default_is_empty(&f.node),
                    surface_type_name: Some(crate::symbols::field_surface_type_name(&f.node.ty.node, &ty)),
                    ty,
                    visibility: f.node.visibility,
                    is_type_private: crate::symbols::field_is_type_private(&f.node, members_type_private),
                    owner: Some(owner.to_string()),
                    has_default: f.node.default.is_some(),
                    alias: f.node.metadata.alias.clone(),
                    description: f.node.metadata.description.clone(),
                    made_private: f
                        .node
                        .metadata
                        .made_private
                        .as_ref()
                        .map(crate::symbols::MadePrivateInfo::from_field),
                },
            )
        })
        .collect()
}

/// Collect computed properties from property declarations into a `HashMap`.
pub(super) fn collect_properties(
    properties: &[Spanned<PropertyDecl>],
    checker: &mut TypeChecker,
    owner_name: Option<&str>,
    owner_type_params: &[TypeParam],
) -> HashMap<String, PropertyInfo> {
    let owner_self_ty = owner_name.map(|name| owner_resolved_type(name, owner_type_params));
    let active_type_params = type_param_name_set(owner_type_params, &[]);
    let active_properties = properties
        .iter()
        .filter(|property| checker.member_binding_is_active(property.span))
        .collect::<Vec<_>>();
    active_properties
        .into_iter()
        .map(|property| {
            let info = PropertyInfo {
                identity: Some(checker.symbols.member_declaration_identity(
                    &property.node.name,
                    SemanticSourceTargetKind::Property,
                    property.span,
                )),
                return_type: resolve_declared_type(
                    checker,
                    &property.node.return_type,
                    &active_type_params,
                    owner_name,
                    owner_self_ty.as_ref(),
                ),
                visibility: property.node.visibility,
                owner: owner_name.map(str::to_string),
                has_body: property.node.body.is_some(),
            };
            checker.type_info.declarations.body_ir_property_bindings.insert(
                property.span,
                BodyIrPropertyBindingInfo {
                    callable: FunctionBindingInfo {
                        is_async: false,
                        params: Vec::new(),
                        return_type: info.return_type.clone(),
                        identity: info.identity.clone(),
                    },
                    receiver_type: owner_self_ty.clone().unwrap_or(ResolvedType::SelfType),
                    owner_parameters: owner_type_params
                        .iter()
                        .map(|parameter| parameter.name.clone())
                        .collect(),
                    receiver_identity: None,
                },
            );
            (property.node.name.clone(), info)
        })
        .collect()
}

/// Inject the checked `TypeName.new(...) -> Result[TypeName, E]` surface for `@derive(Validate)` models.
///
/// The exact generated identity crosses into Body IR with the owning model's validated-construction fact. Runtime
/// lowering therefore selects this semantic constructor without dispatching on the source spelling.
pub(super) fn inject_validate_methods(
    methods: &mut HashMap<String, MethodInfo>,
    overloads: &mut HashMap<String, Vec<MethodInfo>>,
    owner: &CanonicalSymbolId,
    fields: &HashMap<String, FieldInfo>,
    field_order: &[Ident],
    derives: &[String],
) -> Option<CanonicalSymbolId> {
    let has_validate = derives
        .iter()
        .any(|d| derives::from_str(d.as_str()) == Some(DeriveId::Validate));
    if !has_validate {
        return None;
    }

    // Only inject if the user didn't already define it.
    if methods.contains_key(incan_lang::lang::conventions::NEW_METHOD) {
        return None;
    }

    // Use the return type of validate() if present; otherwise use Unknown (second pass will report a better error).
    let return_type = methods
        .get(incan_lang::lang::conventions::VALIDATE_METHOD)
        .map(|m| m.return_type.clone())
        .unwrap_or(ResolvedType::Unknown);

    // Prefer required fields only (no defaults). This keeps the signature stable and avoids needing default args.
    let mut params: Vec<CallableParam> = Vec::new();
    for field_name in field_order {
        if let Some(info) = fields.get(field_name)
            && !info.has_default
        {
            params.push(CallableParam::named(
                field_name.clone(),
                info.ty.clone(),
                ParamKind::Normal,
            ));
        }
    }

    let identity = owner.generated_member(
        incan_lang::lang::conventions::NEW_METHOD,
        SemanticSourceTargetKind::Method,
    );
    insert_injected_method(
        methods,
        overloads,
        incan_lang::lang::conventions::NEW_METHOD,
        MethodInfo {
            read_decorators: Vec::new(),
            identity: Some(identity.clone()),
            scope: MethodScope::Public,
            owner: None,
            type_params: Vec::new(),
            type_param_bounds: HashMap::new(),
            type_param_bound_details: HashMap::new(),
            trait_target: None,
            receiver: None, // associated function via `TypeName.new(...)`
            params,
            return_type,
            is_async: false,
            has_body: true,
            alias_of: None,
            made_private: None,
        },
    );
    Some(identity)
}
