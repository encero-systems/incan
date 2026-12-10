//! Substitute [`ResolvedType`] and [`MethodInfo`] under a type-parameter map.
//!
//! Used by the typechecker (supertrait closure, conformance) and by IR lowering (trait impl expansion) so both stages
//! agree on how generic trait parameters are threaded through the hierarchy (RFC 042).

use std::collections::HashMap;

use crate::symbols::{
    CallableParam, ImplementationTraitBoundInfo, ImplementationTypeParamInfo, MethodInfo, PropertyInfo, ResolvedType,
    TypeBoundInfo,
};

/// Build a substitution map from declared type parameter names to concrete (or still-generic) arguments.
///
/// `params` and `args` must have the same length; callers typically enforce arity before calling.
pub fn type_param_subst_map(params: &[String], args: &[ResolvedType]) -> HashMap<String, ResolvedType> {
    params
        .iter()
        .zip(args.iter())
        .map(|(p, a)| (p.clone(), a.clone()))
        .collect()
}

/// Like [`type_param_subst_map`], but omits entries where the explicit argument is [`ResolvedType::CallSiteInfer`]
/// (`_` at the call site, RFC 054) so those parameters stay as [`ResolvedType::TypeVar`] until inference fills them.
pub fn type_param_subst_map_call_site(params: &[String], args: &[ResolvedType]) -> HashMap<String, ResolvedType> {
    params
        .iter()
        .zip(args.iter())
        .filter_map(|(p, a)| {
            if matches!(a, ResolvedType::CallSiteInfer) {
                None
            } else {
                Some((p.clone(), a.clone()))
            }
        })
        .collect()
}

/// Apply `map` throughout `ty`, replacing [`ResolvedType::TypeVar`] leaves when a binding exists.
pub fn substitute_resolved_type(ty: &ResolvedType, map: &HashMap<String, ResolvedType>) -> ResolvedType {
    map_resolved_type_leaves(ty, &|leaf| match leaf {
        ResolvedType::TypeVar(name) => map.get(name).cloned(),
        _ => None,
    })
}

/// Rebuild `ty`, replacing every node `replace` maps and keeping the shape of every other node.
///
/// The one structural walk for type substitution: Incan type variables and inspected Rust generics are different
/// leaves, never different walks.
pub fn map_resolved_type_leaves(
    ty: &ResolvedType,
    replace: &dyn Fn(&ResolvedType) -> Option<ResolvedType>,
) -> ResolvedType {
    if let Some(replaced) = replace(ty) {
        return replaced;
    }
    let walk = |inner: &ResolvedType| map_resolved_type_leaves(inner, replace);
    match ty {
        ResolvedType::Generic(name, args) => ResolvedType::Generic(name.clone(), args.iter().map(walk).collect()),
        ResolvedType::Function(params, ret) => ResolvedType::Function(
            params
                .iter()
                .map(|p| CallableParam {
                    name: p.name.clone(),
                    ty: walk(&p.ty),
                    surface_type_name: p.surface_type_name.clone(),
                    kind: p.kind,
                    has_default: p.has_default,
                    is_partial_preset: p.is_partial_preset,
                    is_mut: p.is_mut,
                })
                .collect(),
            Box::new(walk(ret)),
        ),
        ResolvedType::TypeToken(inner) => ResolvedType::TypeToken(Box::new(walk(inner))),
        ResolvedType::Tuple(elems) => ResolvedType::Tuple(elems.iter().map(walk).collect()),
        ResolvedType::FrozenList(inner) => ResolvedType::FrozenList(Box::new(walk(inner))),
        ResolvedType::FrozenDict(key, value) => ResolvedType::FrozenDict(Box::new(walk(key)), Box::new(walk(value))),
        ResolvedType::FrozenSet(inner) => ResolvedType::FrozenSet(Box::new(walk(inner))),
        ResolvedType::Ref(inner) => ResolvedType::Ref(Box::new(walk(inner))),
        ResolvedType::RefMut(inner) => ResolvedType::RefMut(Box::new(walk(inner))),
        _ => ty.clone(),
    }
}

/// Substitute a computed property return type using `map`.
pub fn substitute_property_info(info: &PropertyInfo, map: &HashMap<String, ResolvedType>) -> PropertyInfo {
    PropertyInfo {
        identity: info.identity.clone(),
        return_type: substitute_resolved_type(&info.return_type, map),
        visibility: info.visibility,
        owner: info.owner.clone(),
        has_body: info.has_body,
    }
}

/// Substitute the parameter, return and decorator application types in a [`MethodInfo`] using `map`.
pub fn substitute_method_info(info: &MethodInfo, map: &HashMap<String, ResolvedType>) -> MethodInfo {
    MethodInfo {
        read_decorators: info
            .read_decorators
            .iter()
            .map(|application| crate::typechecker::MethodReadDecorator {
                target: application.target.clone(),
                result_dependency: application.result_dependency,
                type_arguments: application
                    .type_arguments
                    .iter()
                    .map(|ty| substitute_resolved_type(ty, map))
                    .collect(),
                result: substitute_resolved_type(&application.result, map),
            })
            .collect(),
        identity: info.identity.clone(),
        scope: info.scope,
        owner: info.owner.clone(),
        type_params: info.type_params.clone(),
        type_param_bounds: info.type_param_bounds.clone(),
        type_param_bound_details: info
            .type_param_bound_details
            .iter()
            .map(|(type_param, bounds)| {
                (
                    type_param.clone(),
                    bounds
                        .iter()
                        .map(|bound| TypeBoundInfo {
                            name: bound.name.clone(),
                            source_name: bound.source_name.clone(),
                            type_args: bound
                                .type_args
                                .iter()
                                .map(|ty| substitute_resolved_type(ty, map))
                                .collect(),
                            module_path: bound.module_path.clone(),
                            implementation_type_params: substitute_implementation_type_params(
                                &bound.implementation_type_params,
                                map,
                            ),
                            inferred: bound.inferred,
                        })
                        .collect(),
                )
            })
            .collect(),
        trait_target: info.trait_target.clone(),
        receiver: info.receiver,
        params: info
            .params
            .iter()
            .map(|p| CallableParam {
                name: p.name.clone(),
                ty: substitute_resolved_type(&p.ty, map),
                surface_type_name: p.surface_type_name.clone(),
                kind: p.kind,
                has_default: p.has_default,
                is_partial_preset: p.is_partial_preset,
                is_mut: p.is_mut,
            })
            .collect(),
        return_type: substitute_resolved_type(&info.return_type, map),
        is_async: info.is_async,
        has_body: info.has_body,
        alias_of: info.alias_of.clone(),
        made_private: info.made_private.clone(),
    }
}

/// Substitute owner and call-site types throughout one implementation header.
fn substitute_implementation_type_params(
    type_params: &[ImplementationTypeParamInfo],
    map: &HashMap<String, ResolvedType>,
) -> Vec<ImplementationTypeParamInfo> {
    type_params
        .iter()
        .map(|type_param| ImplementationTypeParamInfo {
            name: type_param.name.clone(),
            bounds: type_param
                .bounds
                .iter()
                .map(|bound| ImplementationTraitBoundInfo {
                    trait_path: bound.trait_path.clone(),
                    type_args: bound
                        .type_args
                        .iter()
                        .map(|ty| substitute_resolved_type(ty, map))
                        .collect(),
                    associated_types: bound
                        .associated_types
                        .iter()
                        .map(|(name, ty)| (name.clone(), substitute_resolved_type(ty, map)))
                        .collect(),
                    origin: bound.origin,
                })
                .collect(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{HashMap, MethodInfo, ResolvedType, TypeBoundInfo, substitute_method_info};
    use crate::symbols::CallableParam;
    use incan_lang::lang::callables;

    /// Outer substitutions reach both the parameter types and the result of a callable bound.
    #[test]
    fn method_substitution_rewrites_generic_bound_arguments() {
        let mut type_param_bound_details = HashMap::new();
        type_param_bound_details.insert(
            "Mapper".to_string(),
            vec![TypeBoundInfo {
                name: callables::NAME.to_string(),
                source_name: Some(callables::NAME.to_string()),
                type_args: vec![ResolvedType::Function(
                    vec![CallableParam::positional(ResolvedType::TypeVar("E".to_string()))],
                    Box::new(ResolvedType::TypeVar("F".to_string())),
                )],
                module_path: Some(callables::MODULE_PATH.iter().map(|name| (*name).to_string()).collect()),
                implementation_type_params: Vec::new(),
                inferred: false,
            }],
        );
        let method = MethodInfo {
            read_decorators: Vec::new(),
            identity: None,
            scope: crate::symbols::MethodScope::Public,
            owner: None,
            type_params: vec!["F".to_string(), "Mapper".to_string()],
            type_param_bounds: HashMap::new(),
            type_param_bound_details,
            trait_target: None,
            receiver: None,
            params: Vec::new(),
            return_type: ResolvedType::TypeVar("F".to_string()),
            is_async: false,
            has_body: true,
            alias_of: None,
            made_private: None,
        };
        let substitutions = HashMap::from([("E".to_string(), ResolvedType::Named("IoError".to_string()))]);

        let substituted = substitute_method_info(&method, &substitutions);
        assert_eq!(
            substituted.type_param_bound_details["Mapper"][0].type_args,
            vec![ResolvedType::Function(
                vec![CallableParam::positional(ResolvedType::Named("IoError".to_string()))],
                Box::new(ResolvedType::TypeVar("F".to_string())),
            )]
        );
    }
}
