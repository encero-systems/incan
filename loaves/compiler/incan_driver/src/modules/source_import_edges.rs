//! Resolve source checking edges without dropping children imported through a standard namespace.

use super::{
    BTreeSet, HashMap, ImportKind, ImportPath, ParsedModule, StandardPackageNamespacePolicy,
    canonicalize_source_module_segments, logical_source_import_candidates, stdlib,
};
use incan_frontend::module::{capability_requirement_modules, stdlib_namespace_items};

/// Collect imported and capability-required providers through the same module projection as source discovery.
/// The owning closure walk supplies the collected-module index and filters its own back edges.
pub(super) fn direct_local_dep_indexes(
    modules: &[ParsedModule],
    module_index: usize,
    module_idx_by_key: &HashMap<String, usize>,
    own_standard_package: Option<&'static StandardPackageNamespacePolicy>,
) -> BTreeSet<usize> {
    let mut dep_indexes: BTreeSet<usize> = BTreeSet::new();
    for decl in &modules[module_index].ast.declarations {
        let incan_frontend::ast::Declaration::Import(import) = &decl.node else {
            continue;
        };
        match &import.kind {
            ImportKind::From { module, .. } => {
                // ---- Imported members and child namespaces ----
                let standard = owns_standard_path(module, own_standard_package).then(|| stdlib_namespace_items(import));
                if standard.as_ref().is_none_or(|items| !items.only_submodules)
                    && let Some(dep_idx) = resolve_local_dep_index(
                        &modules[module_index].path_segments,
                        module,
                        module_idx_by_key,
                        own_standard_package,
                    )
                    && dep_idx != module_index
                {
                    dep_indexes.insert(dep_idx);
                }
                if let Some(standard) = standard {
                    for segments in standard.submodules {
                        if let Some(dep_idx) = resolve_local_dep_index(
                            &modules[module_index].path_segments,
                            &ImportPath::simple(segments),
                            module_idx_by_key,
                            own_standard_package,
                        ) && dep_idx != module_index
                        {
                            dep_indexes.insert(dep_idx);
                        }
                    }
                }
            }
            ImportKind::Module(path) => {
                // ---- Whole modules and qualified members ----
                let dep_idx = resolve_local_dep_index(
                    &modules[module_index].path_segments,
                    path,
                    module_idx_by_key,
                    own_standard_package,
                )
                .or_else(|| {
                    let mut parent_path = path.clone();
                    parent_path.segments.pop();
                    resolve_local_dep_index(
                        &modules[module_index].path_segments,
                        &parent_path,
                        module_idx_by_key,
                        own_standard_package,
                    )
                });
                if let Some(dep_idx) = dep_idx
                    && dep_idx != module_index
                {
                    dep_indexes.insert(dep_idx);
                }
            }
            _ => {}
        }
    }
    for (path, _) in capability_requirement_modules(&modules[module_index].ast) {
        if let Some(dep_idx) = resolve_local_dep_index(
            &modules[module_index].path_segments,
            &path,
            module_idx_by_key,
            own_standard_package,
        ) && dep_idx != module_index
        {
            dep_indexes.insert(dep_idx);
        }
    }
    dep_indexes
}

/// Resolve one import path to the exact collected source module, including a safe nested-entry fallback.
fn resolve_local_dep_index(
    current_module_path: &[String],
    path: &ImportPath,
    module_idx_by_key: &HashMap<String, usize>,
    own_standard_package: Option<&'static StandardPackageNamespacePolicy>,
) -> Option<usize> {
    // ---- Standard namespace source ownership ----
    if path.parent_levels == 0
        && !path.is_absolute
        && path.segments.first().map(String::as_str) == Some(stdlib::STDLIB_ROOT)
    {
        if !owns_standard_path(path, own_standard_package) {
            return None;
        }
        let physical_key = canonicalize_source_module_segments(&path.segments[1..]).join("_");
        return module_idx_by_key.get(&physical_key).copied();
    }

    // ---- Relative source candidates ----
    let exact = logical_source_import_candidates(current_module_path, path)
        .into_iter()
        .find_map(|candidate| {
            let key = canonicalize_source_module_segments(&candidate).join("_");
            module_idx_by_key.get(&key).copied()
        });
    if exact.is_some() {
        return exact;
    }
    if path.is_absolute || path.parent_levels > 0 {
        return None;
    }

    // ---- Nested entry points ----
    // CLI entrypoints retain the synthetic logical name `main` even when their file lives in a nested source
    // directory. The on-disk resolver has already admitted the sibling into this module set; recover that
    // canonical identity only when the bare import suffix identifies exactly one collected module.
    let suffix = canonicalize_source_module_segments(&path.segments).join("_");
    if suffix.is_empty() {
        return None;
    }
    let suffix = format!("_{suffix}");
    let mut matches = module_idx_by_key
        .iter()
        .filter_map(|(key, index)| key.ends_with(&suffix).then_some(*index))
        .collect::<Vec<_>>();
    matches.sort_unstable();
    matches.dedup();
    match matches.as_slice() {
        [index] => Some(*index),
        _ => None,
    }
}

/// Only a namespace's source owner may turn its public standard spelling into a local checking edge.
fn owns_standard_path(path: &ImportPath, policy: Option<&'static StandardPackageNamespacePolicy>) -> bool {
    path.parent_levels == 0
        && !path.is_absolute
        && path.segments.first().map(String::as_str) == Some(stdlib::STDLIB_ROOT)
        && policy.is_some_and(|policy| {
            path.segments
                .get(1)
                .is_some_and(|root| policy.namespace_roots.contains(&root.as_str()))
        })
}
