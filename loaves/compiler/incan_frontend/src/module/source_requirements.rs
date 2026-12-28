//! Source module requests made by capability requirements through imported namespaces.

use std::collections::{HashMap, HashSet};

use super::{Declaration, ImportDecl, ImportKind, ImportPath, Program, Span};
use crate::ast::Expr;

/// Select additional source modules read by qualified capability requirements through source import bindings.
///
/// This selects dependencies only. The ordinary source resolver chooses files; the checker must still obtain each
/// leaf's identity from its checked declaration through the canonical member-link walker. Prefixes include the
/// imported child namespace so its binding can be materialized before the requirement is checked. Explicitly imported
/// providers are not requested again. The temporary binding index borrows the program and dies with this projection.
#[must_use]
pub fn capability_requirement_modules(program: &Program) -> Vec<(ImportPath, Span)> {
    if !program
        .declarations
        .iter()
        .any(|decl| matches!(&decl.node, Declaration::Capability(capability) if !capability.requires.is_empty()))
    {
        return Vec::new();
    }

    // ---- Source import bindings ----
    let mut bindings = HashMap::new();
    let mut selected = HashSet::new();
    for decl in &program.declarations {
        let Declaration::Import(import) = &decl.node else {
            continue;
        };
        let path = match &import.kind {
            ImportKind::From { module, items } => {
                for item in items {
                    bindings.insert(
                        item.alias.as_ref().unwrap_or(&item.name).as_str(),
                        (module, Some(item.name.as_str())),
                    );
                }
                module
            }
            ImportKind::Module(path) => {
                if let Some(local) = import.alias.as_ref().or_else(|| path.segments.last()) {
                    bindings.insert(local.as_str(), (path, None));
                }
                path
            }
            _ => continue,
        };
        selected.insert((
            path.parent_levels,
            path.is_absolute,
            super::canonicalize_source_module_segments(&path.segments),
        ));
        for segments in super::stdlib_namespace_items(import).submodules {
            selected.insert((0, false, segments));
        }
    }

    // ---- Additional requirement providers ----
    let mut modules = Vec::new();
    for decl in &program.declarations {
        let Declaration::Capability(capability) = &decl.node else {
            continue;
        };
        for requirement in &capability.requires {
            let Some(mut names) = reference_names(&requirement.node) else {
                continue;
            };
            names.pop();
            let Some((head, tail)) = names.split_first() else {
                continue;
            };
            let Some(&(binding, child)) = bindings.get(head) else {
                continue;
            };
            let base = super::canonicalize_source_module_segments(&binding.segments);
            let mut segments = base.iter().map(String::as_str).collect::<Vec<_>>();
            for name in child.into_iter().chain(tail.iter().copied()) {
                segments.push(name);
                let owned = segments.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>();
                if selected.insert((binding.parent_levels, binding.is_absolute, owned.clone())) {
                    modules.push((
                        ImportPath {
                            parent_levels: binding.parent_levels,
                            is_absolute: binding.is_absolute,
                            segments: owned,
                        },
                        requirement.span,
                    ));
                }
            }
        }
    }
    modules
}

/// Resolve projected requests with exact `from`-module semantics, retaining absent probes without diagnosing a
/// nonexistent prefix as an import. A bound name may be a declaration instead; only the checker decides that.
pub(super) fn resolve_requirement_modules(
    program: &Program,
    base_dir: &std::path::Path,
    source_root: Option<&std::path::Path>,
) -> Vec<super::ResolvedProgramSourceImport> {
    capability_requirement_modules(program)
        .into_iter()
        .map(|(module, span)| {
            let import = ImportDecl {
                visibility: super::Visibility::Private,
                kind: ImportKind::From {
                    module,
                    items: Vec::new(),
                },
                alias: None,
            };
            let mut probed = Vec::new();
            let resolution = super::resolve_source_module_import_probing(
                base_dir,
                source_root,
                program.source_path.as_deref().map(std::path::Path::new),
                &import,
                &mut probed,
            );
            super::ResolvedProgramSourceImport {
                span,
                resolution: match resolution {
                    super::SourceModuleImportResolution::Missing(_) => super::SourceModuleImportResolution::External,
                    other => other,
                },
                probed,
            }
        })
        .collect()
}

/// Borrow the names in a reference without evaluating an expression or copying identifier text.
fn reference_names(mut expr: &Expr) -> Option<Vec<&str>> {
    let mut names = Vec::new();
    loop {
        match expr {
            Expr::Ident(name) => {
                names.push(name.as_str());
                names.reverse();
                return Some(names);
            }
            Expr::Field(base, name) => {
                names.push(name.as_str());
                expr = &base.node;
            }
            _ => return None,
        }
    }
}
