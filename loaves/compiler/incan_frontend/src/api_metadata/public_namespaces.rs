//! API alias projections, public namespace materialization, and alias target resolution.

use std::borrow::Cow;
use std::collections::{VecDeque, hash_map::Entry};

use super::{
    ApiAliasProjectionRequest, ApiCallableMetadata, ApiDeclaration, ApiFunction, ApiProjectedFunction,
    CheckedApiMetadata, CheckedApiMetadataPackage, CheckedApiPublicNamespace, CheckedApiPublicNamespaceError,
    CheckedApiPublicNamespaceMember, CheckedExportKind, CheckedNamedExport, HashMap, HashSet, Visibility,
};
use incan_lang::lang::stdlib::STDLIB_ROOT;

/// Attach checked function projections to public aliases that target decorated or ordinary public functions.
///
/// Metadata package consumers should not need to force producer module initialization just to discover declaration-side
/// decorator facts. This projection pass resolves aliases across the already checked API package and carries the target
/// function's decorators and checked callable shape onto facade aliases.
pub fn materialize_api_alias_projections(modules: &mut [CheckedApiMetadata]) {
    let mut projections = HashMap::new();
    let mut type_projections = HashMap::new();
    let mut aliases = Vec::new();

    for module in modules.iter() {
        for declaration in &module.declarations {
            match declaration {
                ApiDeclaration::Function(function) => {
                    let path = declaration_path(&module.module_path, &function.name);
                    projections.insert(
                        path.clone(),
                        ApiProjectedFunction {
                            source_path: path,
                            callable: callable_from_function(function),
                            decorators: function.decorators.clone(),
                        },
                    );
                }
                ApiDeclaration::TypeAlias(alias) if alias.type_alias.target.has_native_union() => {
                    type_projections.insert(
                        declaration_path(&module.module_path, &alias.name),
                        alias.type_alias.target.clone(),
                    );
                }
                ApiDeclaration::Alias(alias) => {
                    let path = declaration_path(&module.module_path, &alias.name);
                    // External projections are already bound to admitted artifacts. Local aliases are refreshed
                    // from their current declaration after native representation publication updates that target.
                    if alias
                        .target_path
                        .first()
                        .is_some_and(|root| root == "pub" || root == STDLIB_ROOT)
                    {
                        if let Some(function) = &alias.projected_function {
                            projections.insert(path.clone(), function.clone());
                        }
                        if let Some(ty) = &alias.projected_type
                            && ty.has_native_union()
                        {
                            type_projections.insert(path.clone(), ty.clone());
                        }
                    }
                    aliases.push(ApiAliasProjectionRequest {
                        path,
                        target_path: resolve_api_alias_target(&module.module_path, &alias.target_path),
                    });
                }
                _ => {}
            }
        }
    }

    let mut dependents = HashMap::<&[String], Vec<&[String]>>::new();
    for alias in &aliases {
        dependents.entry(&alias.target_path).or_default().push(&alias.path);
    }
    let callable_sources = alias_projection_sources(&projections, &aliases, &dependents);
    let type_sources = alias_projection_sources(&type_projections, &aliases, &dependents);

    for module in modules {
        for declaration in &mut module.declarations {
            if let ApiDeclaration::Alias(alias) = declaration {
                let alias_path = declaration_path(&module.module_path, &alias.name);
                alias.projected_function = callable_sources
                    .get(alias_path.as_slice())
                    .and_then(|source| projections.get(*source))
                    .cloned()
                    .map(|mut projection| {
                        if !projections.contains_key(&alias_path) {
                            projection.callable.name.clone_from(&alias.name);
                            projection.callable.anchor.clone_from(&alias.anchor);
                        }
                        projection
                    });
                if let Some(ty) = type_sources
                    .get(alias_path.as_slice())
                    .and_then(|source| type_projections.get(*source))
                {
                    alias.projected_type = Some(ty.clone());
                }
            }
        }
    }
}

/// Follow each reachable alias edge once, carrying the original projection's path without copying its payload.
fn alias_projection_sources<'a, T>(
    seeds: &'a HashMap<Vec<String>, T>,
    aliases: &'a [ApiAliasProjectionRequest],
    dependents: &HashMap<&[String], Vec<&'a [String]>>,
) -> HashMap<&'a [String], &'a [String]> {
    let mut sources = HashMap::new();
    let mut pending = VecDeque::new();
    for alias in aliases {
        if seeds.contains_key(&alias.path) {
            sources.insert(alias.path.as_slice(), alias.path.as_slice());
        }
        if seeds.contains_key(&alias.target_path) {
            pending.push_back((alias.path.as_slice(), alias.target_path.as_slice()));
        }
    }
    while let Some((path, source)) = pending.pop_front() {
        if let Entry::Vacant(slot) = sources.entry(path) {
            slot.insert(source);
            if let Some(next) = dependents.get(path) {
                pending.extend(next.iter().map(|&alias| (alias, source)));
            }
        }
    }
    sources
}

/// The module whose declarations a package publishes under its own name.
pub(crate) const PACKAGE_ROOT_MODULE: &str = "lib";

/// Whether a checked API module path names the package's root module, whose declarations the package publishes under
/// its own name rather than under a module namespace.
pub(crate) fn is_package_root_module(module_path: &[String]) -> bool {
    matches!(module_path, [root] if root == PACKAGE_ROOT_MODULE)
}

/// Materialize the deterministic public namespace graph owned by one checked package API.
pub fn materialize_checked_api_public_namespaces(
    api: &mut CheckedApiMetadataPackage,
) -> Result<(), CheckedApiPublicNamespaceError> {
    api.public_namespaces = public_namespaces_from_modules(&api.modules)?;
    Ok(())
}

/// Project namespaces from borrowed checked modules without copying their declarations or callable bodies.
///
/// Producers, legacy readers and validation use this same projection. An empty graph is legitimate for a package
/// containing only its root module; observing that absence must not copy its complete API on every import.
fn public_namespaces_from_modules(
    modules: &[CheckedApiMetadata],
) -> Result<Vec<CheckedApiPublicNamespace>, CheckedApiPublicNamespaceError> {
    let mut module_paths = HashSet::new();
    for module in modules {
        if !module_paths.insert(module.module_path.clone()) {
            return Err(CheckedApiPublicNamespaceError::DuplicateSourceModule {
                module_path: module.module_path.clone(),
            });
        }
    }

    let mut namespaces = HashMap::<Vec<String>, CheckedApiPublicNamespace>::new();
    for module in modules {
        if is_package_root_module(&module.module_path) {
            continue;
        }
        for len in 1..=module.module_path.len() {
            let path = module.module_path[..len].to_vec();
            namespaces
                .entry(path.clone())
                .or_insert_with(|| CheckedApiPublicNamespace {
                    path,
                    members: Vec::new(),
                    child_modules: Vec::new(),
                });
            if len > 1 {
                let parent = module.module_path[..len - 1].to_vec();
                let child = module.module_path[len - 1].clone();
                namespaces
                    .entry(parent.clone())
                    .or_insert_with(|| CheckedApiPublicNamespace {
                        path: parent,
                        members: Vec::new(),
                        child_modules: Vec::new(),
                    })
                    .child_modules
                    .push(child);
            }
        }
        for declaration in module
            .declarations
            .iter()
            .filter(|declaration| checked_api_declaration_is_public_namespace_member(declaration))
        {
            let Some(name) = api_declaration_public_name(declaration) else {
                continue;
            };
            let mut source_path = module.module_path.clone();
            source_path.push(name.to_string());
            let member = CheckedApiPublicNamespaceMember {
                name: name.to_string(),
                source_path,
            };
            let namespace = namespaces.get_mut(&module.module_path).ok_or_else(|| {
                CheckedApiPublicNamespaceError::MissingMaterializedNamespace {
                    module_path: module.module_path.clone(),
                }
            })?;
            namespace.members.push(member.clone());
            if module.module_path.len() > 1 {
                let parent_path = module.module_path[..module.module_path.len() - 1].to_vec();
                let parent = namespaces.get_mut(parent_path.as_slice()).ok_or({
                    CheckedApiPublicNamespaceError::MissingMaterializedNamespace {
                        module_path: parent_path,
                    }
                })?;
                parent.members.push(member);
            }
        }
    }
    let mut namespaces = namespaces.into_values().collect::<Vec<_>>();
    for namespace in &mut namespaces {
        namespace
            .members
            .sort_by(|left, right| (&left.name, &left.source_path).cmp(&(&right.name, &right.source_path)));
        namespace.members.dedup();
        namespace.child_modules.sort();
        namespace.child_modules.dedup();
    }
    namespaces.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(namespaces)
}

/// Validate that a serialized namespace projection exactly matches its checked declaration modules.
pub fn validate_checked_api_public_namespaces(
    api: &CheckedApiMetadataPackage,
) -> Result<(), CheckedApiPublicNamespaceError> {
    if api.public_namespaces.is_empty() {
        return Ok(());
    }
    let derived = public_namespaces_from_modules(&api.modules)?;
    if api.public_namespaces != derived {
        return Err(CheckedApiPublicNamespaceError::SerializedProjectionMismatch);
    }
    Ok(())
}

/// Return every materialized public module path carried by one checked package API.
pub fn checked_api_public_module_paths(api: &CheckedApiMetadataPackage) -> Vec<Vec<String>> {
    checked_api_public_namespaces(api)
        .iter()
        .map(|namespace| namespace.path.clone())
        .collect()
}

/// Borrow the admitted namespace inventory, deriving it once for a reader of a predecessor that omitted it.
pub(crate) fn checked_api_public_namespaces(api: &CheckedApiMetadataPackage) -> Cow<'_, [CheckedApiPublicNamespace]> {
    if api.public_namespaces.is_empty() {
        return Cow::Owned(public_namespaces_from_modules(&api.modules).unwrap_or_default());
    }
    Cow::Borrowed(&api.public_namespaces)
}

/// Return source API modules whose public declarations participate directly in one materialized namespace.
pub fn checked_api_modules_for_public_namespace<'a>(
    api: &'a CheckedApiMetadataPackage,
    module_path: &[String],
) -> Vec<&'a CheckedApiMetadata> {
    let namespaces = checked_api_public_namespaces(api);
    let source_modules = namespaces
        .iter()
        .find(|namespace| namespace.path == module_path)
        .into_iter()
        .flat_map(|namespace| &namespace.members)
        .filter_map(|member| member.source_path.split_last().map(|(_, module)| module))
        .collect::<HashSet<_>>();
    api.modules
        .iter()
        .filter(|module| source_modules.contains(module.module_path.as_slice()))
        .collect()
}

/// Return one materialized namespace, deriving a compatibility projection only for older artifacts.
///
/// A populated, validated graph owns both membership and absence. Reconstructing it after a miss cannot add facts;
/// only an omitted graph authorizes compatibility reconstruction from the borrowed modules.
pub fn checked_api_public_namespace(
    api: &CheckedApiMetadataPackage,
    module_path: &[String],
) -> Option<CheckedApiPublicNamespace> {
    checked_api_public_namespaces(api)
        .iter()
        .find(|namespace| namespace.path == module_path)
        .cloned()
}

/// Return whether checked metadata authorizes a declaration in an automatic package namespace.
pub fn checked_api_declaration_is_public_namespace_member(declaration: &ApiDeclaration) -> bool {
    match declaration {
        ApiDeclaration::Alias(alias) => alias.is_public,
        _ => true,
    }
}

/// Return the public spelling carried by one checked API declaration.
pub fn api_declaration_public_name(declaration: &ApiDeclaration) -> Option<&str> {
    match declaration {
        ApiDeclaration::Function(item) => Some(&item.name),
        ApiDeclaration::Model(item) => Some(&item.name),
        ApiDeclaration::Class(item) => Some(&item.name),
        ApiDeclaration::Trait(item) => Some(&item.name),
        ApiDeclaration::Enum(item) => Some(&item.name),
        ApiDeclaration::Newtype(item) => Some(&item.name),
        ApiDeclaration::TypeAlias(item) => Some(&item.name),
        ApiDeclaration::Const(item) => Some(&item.name),
        ApiDeclaration::Static(item) => Some(&item.name),
        ApiDeclaration::Alias(item) => Some(&item.name),
        ApiDeclaration::Partial(item) => Some(&item.name),
    }
}

/// Build the API declaration path for a module-local name.
pub(super) fn declaration_path(module_path: &[String], name: &str) -> Vec<String> {
    let mut path = module_path.to_vec();
    path.push(name.to_string());
    path
}

/// Resolve an alias target, as the source spelled it, to the declaration path the checked API keys it by.
///
/// Checked API modules, projections and namespace members are keyed by resolved declaration paths, while an alias
/// records its target as written in the module that declares it. Two spellings differ from the path they name:
///
/// - a bare name names a declaration of the owning module -- `pub run = alias helper` inside `provider` records
///   `["helper"]` for `["provider", "helper"]`;
/// - an explicit `loaf.` path starts at the package root. `pub from loaf.inner import greet` records `["crate",
///   "inner", "greet"]` for `["inner", "greet"]`, using the manifest's existing root marker.
///
/// Any other path is read from the package root as written, the reading a consumer of the published manifest applies
/// to the same target. The alias projections and the manifest's check that a namespace alias backs its identity-graph
/// entry both resolve through this function, so the two cannot read one spelling differently.
pub(crate) fn resolve_api_alias_target(owning_module: &[String], target_path: &[String]) -> Vec<String> {
    api_alias_target_coordinates(owning_module, target_path).into_owned()
}

/// Produce declaration coordinates from an authored API spelling. Full paths and explicit root markers borrow their
/// physical suffix; only a same-module leaf needs an owned path. Checked row paths never enter this syntax boundary.
pub(crate) fn api_alias_target_coordinates<'a>(
    owning_module: &[String],
    target_path: &'a [String],
) -> Cow<'a, [String]> {
    match target_path {
        [name] => Cow::Owned(declaration_path(owning_module, name)),
        [root, rest @ ..] if root == "crate" && !rest.is_empty() => Cow::Borrowed(rest),
        _ => Cow::Borrowed(target_path),
    }
}

/// Build callable metadata from a checked API function export.
pub(super) fn callable_from_function(function: &ApiFunction) -> ApiCallableMetadata {
    ApiCallableMetadata {
        result_dependency: function.result_dependency,
        ownership: function.ownership.clone(),
        name: function.name.clone(),
        anchor: function.anchor.clone(),
        type_params: function.type_params.clone(),
        receiver: None,
        params: function.params.clone(),
        return_type: function.return_type.clone(),
        is_async: function.is_async,
    }
}

/// Look up the checked export kind for a public name.
pub(super) fn checked_kind<'a>(
    exports: &'a HashMap<String, CheckedNamedExport>,
    name: &str,
) -> Option<&'a CheckedExportKind> {
    exports.get(name).map(|export| &export.kind)
}

/// Return whether a declaration visibility is public.
pub(super) fn public(visibility: Visibility) -> bool {
    matches!(visibility, Visibility::Public)
}
