//! Checked API records for partials, functions, models, classes, traits, enums, newtypes and aliases.

use super::{
    ApiAlias, ApiCallableMetadata, ApiClass, ApiConst, ApiEnum, ApiEnumVariant, ApiEnumVariantAlias, ApiFunction,
    ApiModel, ApiNewtype, ApiPartial, ApiTrait, ApiTypeAlias, CheckedClassExport, CheckedConstExport,
    CheckedEnumExport, CheckedFunctionExport, CheckedModelExport, CheckedNewtypeExport, CheckedPartialExport,
    CheckedTraitExport, CheckedTypeAliasExport, ClassDecl, Declaration, EnumDecl, EnumValueExport, EnumValueTypeExport,
    FieldExport, FunctionDecl, ImportDecl, ImportItem, ImportKind, ModelDecl, NewtypeConstraintExport, NewtypeDecl,
    ParameterDefaults, Span, SymbolOrigin, TraitDecl, TypeAliasDecl, TypeAliasExport, TypeChecker, anchor,
    canonical_identity_export, canonicalize_source_module_segments, decorator_resolution, decorators_metadata, field,
    fields_in_source_order, function_docstring, methods, parse_docstring, properties, public, safe_value_from_const,
    type_bound, type_params, type_ref_from_resolved,
};
use crate::typechecker::FunctionBindingInfo;

/// Attach an authored source anchor to the shared checked partial export projection.
pub(super) fn api_partial(export: &CheckedPartialExport, span: Span, module_path: &[String]) -> ApiPartial {
    let partial = crate::library_manifest::partial_export_from_checked(export);
    ApiPartial {
        anchor: anchor(module_path, &partial.name, span),
        name: partial.name,
        target_path: partial.target_path,
        target_kind: partial.target_kind,
        presets: partial.presets,
        type_params: partial.type_params,
        params: partial.params,
        return_type: partial.return_type,
        is_async: partial.is_async,
    }
}

/// Project the checked source signature and its authored documentation, including when a decorator rebinds the
/// function to a different callable. Checked export metadata supplies defaults and the ownership contract.
pub(super) fn api_function(
    function: &FunctionDecl,
    span: Span,
    export: &CheckedFunctionExport,
    signature: &FunctionBindingInfo,
    checker: &TypeChecker,
    module_path: &[String],
    defaults: ParameterDefaults,
) -> ApiFunction {
    let docstring = function_docstring(&function.body);
    let mut callable = ApiCallableMetadata {
        result_dependency: export.result_dependency,
        ownership: checked_api_ownership(export.ownership.as_ref(), checker),
        name: export.name.clone(),
        anchor: anchor(module_path, &export.name, span),
        type_params: type_params(&export.type_params),
        receiver: None,
        params: defaults.project(&signature.params, &export.param_defaults),
        return_type: type_ref_from_resolved(&signature.return_type),
        is_async: signature.is_async,
    };
    crate::library_manifest::ownership::mark_types(
        callable.ownership.as_ref(),
        &mut callable.params,
        &mut callable.return_type,
    );
    ApiFunction {
        source_identity: signature
            .identity
            .as_ref()
            .and_then(|identity| checker.type_info().declarations.source_identities.get(identity))
            .map(incan_semantics_core::stable_identity::StableDeclarationId::render_compact),
        result_dependency: callable.result_dependency,
        ownership: callable.ownership.clone(),
        name: callable.name.clone(),
        anchor: callable.anchor.clone(),
        docstring_sections: parse_docstring(docstring.as_deref()),
        docstring,
        decorators: decorators_metadata(&function.decorators, checker, Some(&callable)),
        type_params: callable.type_params,
        params: callable.params,
        return_type: callable.return_type,
        is_async: callable.is_async,
        return_surface_type_name: checker.alias_surface_type_name(&function.return_type.node),
    }
}

/// Convert a source model declaration into API metadata.
pub(super) fn api_model(
    model: &ModelDecl,
    span: Span,
    export: &CheckedModelExport,
    checker: &TypeChecker,
    module_path: &[String],
    defaults: ParameterDefaults,
) -> ApiModel {
    let docstring = model.docstring.clone();
    ApiModel {
        name: export.name.clone(),
        anchor: anchor(module_path, &export.name, span),
        docstring_sections: parse_docstring(docstring.as_deref()),
        docstring,
        decorators: decorators_metadata(&model.decorators, checker, None),
        type_params: type_params(&export.type_params),
        traits: export.traits.clone(),
        trait_adoptions: export.trait_adoptions.iter().map(type_bound).collect(),
        derives: export.derives.clone(),
        stored_borrows: export.stored_borrows.clone(),
        builtin_derives: export.builtin_derives.clone(),
        derive_list_complete: export.derive_list_complete,
        fields: fields_in_source_order(&model.fields, &export.fields),
        properties: properties(&export.properties, checker),
        methods: methods(
            &model.methods,
            &model.method_aliases,
            &model.method_partials,
            &export.methods,
            checker,
            module_path,
            &export.name,
            defaults,
        ),
    }
}

/// Convert a source class declaration into API metadata.
pub(super) fn api_class(
    class: &ClassDecl,
    span: Span,
    export: &CheckedClassExport,
    checker: &TypeChecker,
    module_path: &[String],
    defaults: ParameterDefaults,
) -> ApiClass {
    let docstring = class.docstring.clone();
    ApiClass {
        name: export.name.clone(),
        anchor: anchor(module_path, &export.name, span),
        docstring_sections: parse_docstring(docstring.as_deref()),
        docstring,
        decorators: decorators_metadata(&class.decorators, checker, None),
        type_params: type_params(&export.type_params),
        extends: match defaults {
            ParameterDefaults::Public => export.extends.clone(),
            // Another module of the unit reads the parent in this module's own scope.
            ParameterDefaults::SourceNamespace => class.extends.clone(),
        },
        traits: export.traits.clone(),
        trait_adoptions: export.trait_adoptions.iter().map(type_bound).collect(),
        derives: export.derives.clone(),
        stored_borrows: export.stored_borrows.clone(),
        builtin_derives: export.builtin_derives.clone(),
        derive_list_complete: export.derive_list_complete,
        // Class export order is the provider's constructor ABI: inherited fields first, then the class's own fields.
        // Reordering the checked sequence to the child's AST declaration order would make manifest-backed consumers
        // pass positional bridge arguments in a different order than the native constructor.
        fields: export.fields.iter().map(field).collect(),
        properties: properties(&export.properties, checker),
        methods: methods(
            &class.methods,
            &class.method_aliases,
            &class.method_partials,
            &export.methods,
            checker,
            module_path,
            &export.name,
            defaults,
        ),
    }
}

/// Convert a checked trait export into API metadata.
pub(super) fn api_trait(
    trait_decl: &TraitDecl,
    span: Span,
    export: &CheckedTraitExport,
    checker: &TypeChecker,
    module_path: &[String],
    defaults: ParameterDefaults,
) -> ApiTrait {
    let docstring = trait_decl.docstring.clone();
    ApiTrait {
        name: export.name.clone(),
        anchor: anchor(module_path, &export.name, span),
        docstring_sections: parse_docstring(docstring.as_deref()),
        docstring,
        decorators: decorators_metadata(&trait_decl.decorators, checker, None),
        type_params: type_params(&export.type_params),
        supertraits: export.supertraits.iter().map(type_bound).collect(),
        properties: properties(&export.properties, checker),
        requires: export
            .requires
            .iter()
            .map(|(name, ty)| FieldExport {
                name: name.clone(),
                canonical: None,
                record_identity: String::new(),
                record_canonical: true,
                renamed_from: Vec::new(),
                renamed_from_lifecycle: None,
                default_is_empty: false,
                ty: type_ref_from_resolved(ty),
                surface_type_name: Some(
                    ty.for_diagnostic(&checker.type_info().declarations.named_type_identities, None)
                        .to_string(),
                ),
                visibility: crate::library_manifest::MemberVisibilityExport::Public,
                has_default: false,
                default: None,
                alias: None,
                description: None,
                made_private: None,
            })
            .collect(),
        methods: methods(
            &trait_decl.methods,
            &trait_decl.method_aliases,
            &trait_decl.method_partials,
            &export.methods,
            checker,
            module_path,
            &export.name,
            defaults,
        ),
    }
}

/// Convert a checked enum export into API metadata, preserving canonical variants and public aliases.
pub(super) fn api_enum(
    enum_decl: &EnumDecl,
    span: Span,
    export: &CheckedEnumExport,
    checker: &TypeChecker,
    module_path: &[String],
    defaults: ParameterDefaults,
) -> ApiEnum {
    let docstring = enum_decl.docstring.clone();
    ApiEnum {
        name: export.name.clone(),
        anchor: anchor(module_path, &export.name, span),
        docstring_sections: parse_docstring(docstring.as_deref()),
        docstring,
        decorators: decorators_metadata(&enum_decl.decorators, checker, None),
        type_params: type_params(&export.type_params),
        traits: export.traits.clone(),
        trait_adoptions: export.trait_adoptions.iter().map(type_bound).collect(),
        value_type: export.value_type.map(|value_type| match value_type {
            crate::symbols::ValueEnumBacking::Str => EnumValueTypeExport::Str,
            crate::symbols::ValueEnumBacking::Int => EnumValueTypeExport::Int,
        }),
        variants: export
            .variants
            .iter()
            .map(|variant| ApiEnumVariant {
                name: variant.name.clone(),
                canonical: canonical_identity_export(variant.canonical.as_ref()),
                fields: variant.fields.iter().map(type_ref_from_resolved).collect(),
                value: variant.value.as_ref().map(|value| match value {
                    crate::symbols::ValueEnumValue::Str(value) => EnumValueExport::Str(value.clone()),
                    crate::symbols::ValueEnumValue::Int(value) => EnumValueExport::Int(*value),
                }),
            })
            .collect(),
        variant_aliases: export
            .variant_aliases
            .iter()
            .map(|alias| ApiEnumVariantAlias {
                name: alias.name.clone(),
                target: alias.target.clone(),
            })
            .collect(),
        methods: methods(
            &enum_decl.methods,
            &[],
            &[],
            &export.methods,
            checker,
            module_path,
            &export.name,
            defaults,
        ),
        derives: export.derives.clone(),
        stored_borrows: export.stored_borrows.clone(),
        builtin_derives: export.builtin_derives.clone(),
        derive_list_complete: export.derive_list_complete,
    }
}

/// Convert a source newtype declaration into API metadata.
pub(super) fn api_newtype(
    newtype: &NewtypeDecl,
    span: Span,
    export: &CheckedNewtypeExport,
    checker: &TypeChecker,
    module_path: &[String],
    defaults: ParameterDefaults,
) -> ApiNewtype {
    let docstring = newtype.docstring.clone();
    ApiNewtype {
        name: export.name.clone(),
        anchor: anchor(module_path, &export.name, span),
        docstring_sections: parse_docstring(docstring.as_deref()),
        docstring,
        decorators: decorators_metadata(&newtype.decorators, checker, None),
        type_params: type_params(&export.type_params),
        traits: export.traits.clone(),
        trait_adoptions: export.trait_adoptions.iter().map(type_bound).collect(),
        derives: export.derives.clone(),
        stored_borrows: export.stored_borrows.clone(),
        builtin_derives: export.builtin_derives.clone(),
        derive_list_complete: export.derive_list_complete,
        automatic_derives_listed: export.automatic_derives_listed,
        is_rusttype: export.is_rusttype,
        underlying: type_ref_from_resolved(&export.underlying),
        checked_constructor: export.checked_constructor.clone(),
        constraints: export
            .constraints
            .iter()
            .map(NewtypeConstraintExport::from_checked)
            .collect(),
        implicit_coercion_enabled: export.implicit_coercion_enabled,
        methods: methods(
            &newtype.methods,
            &newtype.method_aliases,
            &newtype.method_partials,
            &export.methods,
            checker,
            module_path,
            &export.name,
            defaults,
        ),
    }
}

/// Convert a source type alias declaration into API metadata.
pub(super) fn api_type_alias(
    alias: &TypeAliasDecl,
    span: Span,
    export: &CheckedTypeAliasExport,
    checker: &TypeChecker,
    module_path: &[String],
) -> ApiTypeAlias {
    ApiTypeAlias {
        name: alias.name.clone(),
        anchor: anchor(module_path, &alias.name, span),
        type_alias: TypeAliasExport {
            name: export.name.clone(),
            type_params: type_params(&export.type_params),
            target: type_ref_from_resolved(&export.target),
        },
        target_surface_type_name: checker.alias_surface_type_name(&alias.target.node),
    }
}

/// Convert a checked constant declaration into API metadata.
pub(super) fn api_const(
    name: &str,
    span: Span,
    export: &CheckedConstExport,
    checker: &TypeChecker,
    module_path: &[String],
) -> ApiConst {
    ApiConst {
        name: export.name.clone(),
        anchor: anchor(module_path, name, span),
        ty: type_ref_from_resolved(&export.ty),
        value: checker
            .type_info()
            .evaluated_const_scalar(name)
            .map(safe_value_from_const),
    }
}

/// Convert an import declaration into API alias metadata.
pub(super) fn api_aliases(import: &ImportDecl, span: Span, module_path: &[String]) -> Vec<ApiAlias> {
    let is_public = public(import.visibility);
    match &import.kind {
        ImportKind::From { module, items } => {
            let base_path =
                canonicalize_source_module_segments(&decorator_resolution::path_segments_with_prefix(module));
            aliases_from_items(items, base_path, span, module_path, is_public)
        }
        ImportKind::RustFrom {
            crate_name,
            path,
            items,
            ..
        } => {
            let mut base_path = vec!["rust".to_string(), crate_name.clone()];
            base_path.extend(path.iter().cloned());
            aliases_from_items(items, base_path, span, module_path, is_public)
        }
        ImportKind::PubFrom { library, path, items } => {
            let mut base_path = vec!["pub".to_string(), library.clone()];
            base_path.extend(path.iter().cloned());
            aliases_from_items(items, base_path, span, module_path, is_public)
        }
        _ => Vec::new(),
    }
}

/// Convert one checked declaration into the public aliases it contributes.
pub(super) fn checked_api_aliases_for_declaration(
    declaration: &Declaration,
    span: Span,
    module_path: &[String],
) -> Vec<ApiAlias> {
    match declaration {
        Declaration::Alias(alias) if public(alias.visibility) => vec![ApiAlias {
            name: alias.name.clone(),
            anchor: anchor(module_path, &alias.name, span),
            target_path: alias.target.segments.clone(),
            is_public: true,
            projected_type: None,
            projected_function: None,
        }],
        // Module-level `from ... import ...` bindings are part of a module's public surface, including facade modules
        // such as `std.web` whose `prelude.incn` consists entirely of reexports. Rust imports remain implementation
        // details unless explicitly declared public.
        Declaration::Import(import) if matches!(import.kind, ImportKind::From { .. }) || public(import.visibility) => {
            api_aliases(import, span, module_path)
        }
        _ => Vec::new(),
    }
}

/// Convert import items into API alias metadata rooted at a base path.
pub(super) fn aliases_from_items(
    items: &[ImportItem],
    base_path: Vec<String>,
    span: Span,
    module_path: &[String],
    is_public: bool,
) -> Vec<ApiAlias> {
    items
        .iter()
        .map(|item| {
            let name = item.alias.as_ref().unwrap_or(&item.name).clone();
            let mut target_path = base_path.clone();
            target_path.push(item.name.clone());
            ApiAlias {
                anchor: anchor(module_path, &name, span),
                name,
                target_path,
                is_public,
                projected_type: None,
                projected_function: None,
            }
        })
        .collect()
}

/// Project ownership into API metadata only when the current package can name its source field declarations.
pub(super) fn checked_api_ownership(
    contract: Option<&crate::ownership_metadata::CheckedOwnershipContract>,
    checker: &TypeChecker,
) -> Option<crate::library_manifest::ownership::OwnershipExport> {
    let contract = contract?;
    if checker.symbols.package_identity().is_none()
        && contract.result_source.as_ref().is_some_and(|source| {
            source
                .fields
                .iter()
                .any(|field| matches!(field.origin, SymbolOrigin::Module(_)))
        })
    {
        return Some(crate::library_manifest::ownership::OwnershipExport::Unsupported);
    }
    Some(crate::library_manifest::ownership::project(
        checker.symbols.package_identity().unwrap_or_default(),
        contract,
    ))
}
