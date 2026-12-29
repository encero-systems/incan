//! Checked API records for methods, type parameters, bounds, fields and properties.

use super::{
    ApiCallableMetadata, ApiMethod, ApiProperty, CanonicalIdentityExport, CanonicalSymbolId, CheckedField,
    CheckedMethod, CheckedProperty, CheckedTypeParam, FieldDecl, FieldExport, HashMap, HashSet, MethodAliasDecl,
    MethodDecl, MethodPartialDecl, ParameterDefaults, ReceiverExport, Span, Spanned, SymbolOrigin, TypeChecker,
    TypeParamExport, VecDeque, Visibility, anchor, checked_api_ownership, decorators_metadata, function_docstring,
    param_default_from_checked, parse_docstring, type_ref_from_resolved,
};

/// Project authored, aliased and compiler-generated checked methods into API metadata without losing callable facts.
pub(super) fn methods(
    ast_methods: &[Spanned<MethodDecl>],
    ast_aliases: &[Spanned<MethodAliasDecl>],
    ast_partials: &[Spanned<MethodPartialDecl>],
    checked_methods: &[CheckedMethod],
    checker: &TypeChecker,
    module_path: &[String],
    owner: &str,
    defaults: ParameterDefaults,
) -> Vec<ApiMethod> {
    let mut checked_by_name: HashMap<&str, VecDeque<&CheckedMethod>> = HashMap::new();
    for method in checked_methods {
        checked_by_name
            .entry(method.name.as_str())
            .or_default()
            .push_back(method);
    }
    let mut out = Vec::new();
    for method in ast_methods {
        let Some(candidates) = checked_by_name.get_mut(method.node.name.as_str()) else {
            continue;
        };
        let Some(checked) = take_checked_method_for_ast(&method.node, candidates, checker) else {
            continue;
        };
        let docstring = method.node.body.as_ref().and_then(|body| function_docstring(body));
        let mut callable = ApiCallableMetadata {
            result_dependency: Default::default(),
            ownership: checked_api_ownership(checked.ownership.as_ref(), checker),
            name: checked.name.clone(),
            anchor: anchor(module_path, &format!("{owner}.{}", checked.name), method.span),
            type_params: type_params(&checked.type_params),
            receiver: checked.receiver.map(|receiver| match receiver {
                crate::ast::Receiver::Immutable => ReceiverExport::Immutable,
                crate::ast::Receiver::Mutable => ReceiverExport::Mutable,
            }),
            params: defaults.project(&checked.params, &checked.param_defaults),
            return_type: type_ref_from_resolved(&checked.return_type),
            is_async: checked.is_async,
        };
        crate::library_manifest::ownership::mark_types(
            callable.ownership.as_ref(),
            &mut callable.params,
            &mut callable.return_type,
        );
        out.push(ApiMethod {
            read_decorators: checked_method_read_decorators(checked),
            ownership: callable.ownership.clone(),
            name: callable.name.clone(),
            canonical: canonical_identity_export(checked.canonical.as_ref()),
            visibility: checked.visibility.into(),
            alias_of: checked.alias_of.clone(),
            anchor: callable.anchor.clone(),
            docstring_sections: parse_docstring(docstring.as_deref()),
            docstring,
            decorators: decorators_metadata(&method.node.decorators, checker, Some(&callable)),
            type_params: callable.type_params,
            owner_type_param_bounds: type_params(&checked.owner_type_param_bounds),
            receiver: callable.receiver,
            params: callable.params,
            return_type: callable.return_type,
            is_async: callable.is_async,
            has_body: checked.has_body,
            made_private: checked.made_private.as_ref().map(Into::into),
            return_surface_type_name: checker.alias_surface_type_name(&method.node.return_type.node),
        });
    }
    for alias in ast_aliases {
        let Some(candidates) = checked_by_name.get_mut(alias.node.name.as_str()) else {
            continue;
        };
        while let Some(checked) = candidates.pop_front() {
            if checked.alias_of.as_deref() != Some(alias.node.target.as_str()) {
                continue;
            }
            out.push(method_without_source_body(
                checked,
                checker,
                module_path,
                owner,
                alias.span,
                defaults,
            ));
        }
    }
    // A reader of the editable namespace installs each member partial as its owner's check bound it: the target method
    // with its presets defaulted, each preset run from the owner's partial frame. A Loaf publishes them to its own
    // package in its package-internal section instead.
    if matches!(defaults, ParameterDefaults::SourceNamespace) {
        for partial in ast_partials {
            let Some(candidates) = checked_by_name.get_mut(partial.node.name.as_str()) else {
                continue;
            };
            while let Some(checked) = candidates.pop_front() {
                if checked.alias_of.as_deref() == Some(partial.node.target.as_str()) {
                    out.push(method_without_source_body(
                        checked,
                        checker,
                        module_path,
                        owner,
                        partial.span,
                        defaults,
                    ));
                }
            }
        }
    }
    // Generated methods have no AST declaration to visit. Carry only checker-proven generated identities,
    // retaining their owner span rather than inventing a method token or another constructor contract.
    for checked in checked_methods {
        let Some(identity) = checked
            .canonical
            .as_ref()
            .filter(|identity| checker.type_info().is_compiler_generated_member_identity(identity))
        else {
            continue;
        };
        out.push(method_without_source_body(
            checked,
            checker,
            module_path,
            owner,
            identity.declaration_span,
            defaults,
        ));
    }
    if matches!(defaults, ParameterDefaults::SourceNamespace) {
        out.extend(inherited_methods(
            checked_methods,
            &checked_by_name,
            checker,
            module_path,
            owner,
        ));
    }
    out
}

/// The checked methods an owner inherits, which no declaration of its own visits: a reader of the editable namespace
/// installs the owner's whole method table, as the owner's module checked it. Each row keeps the declaring method's
/// identity and is anchored at that declaration, so the installed method keeps its identity too.
fn inherited_methods<'a>(
    checked_methods: &'a [CheckedMethod],
    unvisited: &HashMap<&str, VecDeque<&'a CheckedMethod>>,
    checker: &'a TypeChecker,
    module_path: &'a [String],
    owner: &'a str,
) -> impl Iterator<Item = ApiMethod> + 'a {
    let unvisited = unvisited
        .values()
        .flatten()
        .map(|method| std::ptr::from_ref::<CheckedMethod>(method))
        .collect::<HashSet<_>>();
    checked_methods.iter().filter_map(move |checked| {
        let identity = checked.canonical.as_ref()?;
        let inherited = unvisited.contains(&std::ptr::from_ref(checked))
            && checked.alias_of.is_none()
            && !checker.type_info().is_compiler_generated_member_identity(identity);
        inherited.then(|| {
            method_without_source_body(
                checked,
                checker,
                module_path,
                owner,
                identity.declaration_span,
                ParameterDefaults::SourceNamespace,
            )
        })
    })
}

/// Project a checked alias or generated member without inventing an authored body, docstring or decorator.
/// The caller supplies the alias token span or generated member's checked owner span; all callable facts remain
/// those of the checked export, including canonical identity and ownership.
fn method_without_source_body(
    checked: &CheckedMethod,
    checker: &TypeChecker,
    module_path: &[String],
    owner: &str,
    span: Span,
    defaults: ParameterDefaults,
) -> ApiMethod {
    let ownership = checked_api_ownership(checked.ownership.as_ref(), checker);
    let mut params = defaults.project(&checked.params, &checked.param_defaults);
    let mut return_type = type_ref_from_resolved(&checked.return_type);
    crate::library_manifest::ownership::mark_types(ownership.as_ref(), &mut params, &mut return_type);
    ApiMethod {
        read_decorators: checked_method_read_decorators(checked),
        ownership,
        name: checked.name.clone(),
        canonical: canonical_identity_export(checked.canonical.as_ref()),
        visibility: checked.visibility.into(),
        alias_of: checked.alias_of.clone(),
        anchor: anchor(module_path, &format!("{owner}.{}", checked.name), span),
        docstring: None,
        docstring_sections: None,
        decorators: Vec::new(),
        type_params: type_params(&checked.type_params),
        owner_type_param_bounds: type_params(&checked.owner_type_param_bounds),
        receiver: checked.receiver.map(|receiver| match receiver {
            crate::ast::Receiver::Immutable => ReceiverExport::Immutable,
            crate::ast::Receiver::Mutable => ReceiverExport::Mutable,
        }),
        params,
        return_type,
        is_async: checked.is_async,
        has_body: checked.has_body,
        made_private: checked.made_private.as_ref().map(Into::into),
        return_surface_type_name: None,
    }
}

/// Keep source identities when projecting a checked API for an editable module or a package.
fn checked_method_read_decorators(checked: &CheckedMethod) -> Vec<crate::library_manifest::MethodReadDecoratorExport> {
    checked
        .read_decorators
        .iter()
        .map(|application| crate::library_manifest::MethodReadDecoratorExport::from_checked(application, None))
        .collect()
}

/// Remove the checked method that best matches one AST method declaration.
pub(super) fn take_checked_method_for_ast<'a>(
    ast_method: &MethodDecl,
    candidates: &mut VecDeque<&'a CheckedMethod>,
    checker: &TypeChecker,
) -> Option<&'a CheckedMethod> {
    if let Some(index) = candidates
        .iter()
        .position(|checked| checked_method_shape_matches(ast_method, checked, checker))
    {
        return candidates.remove(index);
    }
    if let Some(index) = candidates
        .iter()
        .position(|checked| checked_method_param_names_match(ast_method, checked))
    {
        return candidates.remove(index);
    }
    candidates.pop_front()
}

/// Return whether an AST method and checked method have the same parameter names.
pub(super) fn checked_method_param_names_match(ast_method: &MethodDecl, checked: &CheckedMethod) -> bool {
    ast_method.params.len() == checked.params.len()
        && ast_method
            .params
            .iter()
            .zip(checked.params.iter())
            .all(|(ast_param, checked_param)| checked_param.name() == Some(ast_param.node.name.as_str()))
}

/// Return whether an AST method and checked method have the same callable shape.
pub(super) fn checked_method_shape_matches(
    ast_method: &MethodDecl,
    checked: &CheckedMethod,
    checker: &TypeChecker,
) -> bool {
    let ast_type_params: Vec<&str> = ast_method
        .type_params
        .iter()
        .map(|type_param| type_param.name.as_str())
        .collect();
    ast_method.params.len() == checked.params.len()
        && ast_method.receiver == checked.receiver
        && ast_method.is_async() == checked.is_async
        && ast_type_params
            == checked
                .type_params
                .iter()
                .map(|param| param.name.as_str())
                .collect::<Vec<_>>()
        && ast_method
            .params
            .iter()
            .zip(checked.params.iter())
            .all(|(ast_param, checked_param)| {
                checked_param.name() == Some(ast_param.node.name.as_str())
                    && checked_param.kind == ast_param.node.kind
                    && checked_param.has_default == ast_param.node.default.is_some()
                    && type_ref_from_resolved(&checked_param.ty)
                        == type_ref_from_resolved(&crate::symbols::resolve_type(
                            &ast_param.node.ty.node,
                            &checker.symbols,
                        ))
            })
        && type_ref_from_resolved(&checked.return_type)
            == type_ref_from_resolved(&crate::symbols::resolve_type(
                &ast_method.return_type.node,
                &checker.symbols,
            ))
}

/// Convert checked type parameters into API metadata exports.
pub(super) fn type_params(type_params: &[CheckedTypeParam]) -> Vec<TypeParamExport> {
    type_params
        .iter()
        .map(crate::library_manifest::type_param_from_checked)
        .collect()
}

/// Convert a checked field into API metadata.
pub(super) fn field(field: &crate::library_exports::CheckedField) -> FieldExport {
    let default = field.default.as_ref().and_then(param_default_from_checked);
    FieldExport {
        name: field.name.clone(),
        canonical: canonical_identity_export(field.canonical.as_ref()),
        record_identity: hex::encode(&field.record_identity),
        record_canonical: field.record_canonical,
        renamed_from: field.renamed_from.clone(),
        renamed_from_lifecycle: field.renamed_from_lifecycle.clone(),
        default_is_empty: field.default_is_empty,
        ty: type_ref_from_resolved(&field.ty),
        surface_type_name: field.surface_type_name.clone(),
        visibility: match field.visibility {
            Visibility::Private => crate::library_manifest::MemberVisibilityExport::Private,
            Visibility::Public => crate::library_manifest::MemberVisibilityExport::Public,
        },
        has_default: field.has_default,
        default,
        alias: field.alias.clone(),
        description: field.description.clone(),
        made_private: field.made_private.as_ref().map(Into::into),
    }
}

/// Convert checked computed properties into API metadata.
pub(super) fn properties(properties: &[CheckedProperty], checker: &TypeChecker) -> Vec<ApiProperty> {
    properties
        .iter()
        .map(|property| {
            let ownership = checked_api_ownership(property.ownership.as_ref(), checker);
            let mut return_type = type_ref_from_resolved(&property.return_type);
            crate::library_manifest::ownership::mark_types(ownership.as_ref(), &mut [], &mut return_type);
            ApiProperty {
                ownership,
                name: property.name.clone(),
                canonical: canonical_identity_export(property.canonical.as_ref()),
                return_type,
            }
        })
        .collect()
}

/// Convert a package-owned checked identity into its stable manifest representation.
///
/// API metadata is also produced for editor-only module checks that have no package owner. Those retain the legacy
/// absence rather than inventing a package name; compiled-library producers assign package origins before collection.
pub(super) fn canonical_identity_export(identity: Option<&CanonicalSymbolId>) -> Option<CanonicalIdentityExport> {
    let identity = identity?;
    let SymbolOrigin::Package { library, .. } = &identity.origin else {
        return None;
    };
    CanonicalIdentityExport::from_canonical(library, identity)
}

/// Return checked fields ordered to match the source declaration.
pub(super) fn fields_in_source_order(
    ast_fields: &[Spanned<FieldDecl>],
    checked_fields: &[CheckedField],
) -> Vec<FieldExport> {
    let checked_by_name: HashMap<&str, &CheckedField> = checked_fields
        .iter()
        .map(|field| (field.name.as_str(), field))
        .collect();
    let mut seen = HashSet::new();
    let mut out = Vec::new();

    for ast_field in ast_fields {
        if let Some(checked) = checked_by_name.get(ast_field.node.name.as_str()) {
            seen.insert(checked.name.as_str());
            out.push(field(checked));
        }
    }

    for checked in checked_fields {
        if seen.insert(checked.name.as_str()) {
            out.push(field(checked));
        }
    }

    out
}
