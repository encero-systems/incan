//! A stored namespace's package roots, read through its package path table resolved against the libraries as they
//! are now.

use std::sync::Arc;

use super::GraphNamespaceHeader;

/// A namespace's package path table resolved once against the libraries as they are now, with its roots read through
/// it. Every page of the namespace is restored inside the same rows.
#[derive(Debug, Clone)]
pub struct ResolvedNamespaceRows {
    pub rows: crate::package_paths::ResolvedRows,
    pub package_roots: Arc<[incan_semantics_core::CanonicalSymbolId]>,
}

impl GraphNamespaceHeader {
    /// Resolve the namespace's package path table against `loaves` once and read its roots through it. A path that
    /// names no declaration now, or more than one, refuses the namespace: its module is checked again.
    pub fn resolve_package_roots(
        &self,
        loaves: &Arc<crate::loaf_index::LoafIndex>,
    ) -> Result<&ResolvedNamespaceRows, crate::package_paths::PackagePathRefusal> {
        if let Some(resolved) = self.resolved_rows.get() {
            return Ok(resolved);
        }
        let resolved = resolve_namespace_rows(&self.package_paths, &self.package_roots, loaves)?;
        Ok(self.resolved_rows.get_or_init(|| resolved))
    }

    /// The package roots as the libraries declare them now: through the resolved table, or as stored when the
    /// namespace has no table. A table that was not resolved yields the stored roots, which name rows.
    pub fn current_package_roots(&self) -> &[incan_semantics_core::CanonicalSymbolId] {
        match self.resolved_rows.get() {
            Some(resolved) => &resolved.package_roots,
            None => &self.package_roots,
        }
    }
}

/// Resolve `paths` against `loaves` and read each stored root through the resolved rows.
pub(crate) fn resolve_namespace_rows(
    paths: &[incan_semantics_core::stable_identity::package_path::PackageDeclarationPath],
    stored: &[incan_semantics_core::CanonicalSymbolId],
    loaves: &Arc<crate::loaf_index::LoafIndex>,
) -> Result<ResolvedNamespaceRows, crate::package_paths::PackagePathRefusal> {
    use crate::package_paths::{PackagePathRefusal, ResolvedRows, current_identity};
    if paths.is_empty() {
        return Ok(ResolvedNamespaceRows {
            rows: ResolvedRows::default(),
            package_roots: stored.into(),
        });
    }
    let mut checker = crate::typechecker::TypeChecker::new();
    checker.set_loaves(Arc::clone(loaves));
    let rows = ResolvedRows::resolve(paths, |path| checker.resolve_package_path(path))?;
    let package_roots = rows
        .restore(|| {
            stored
                .iter()
                .cloned()
                .map(current_identity)
                .collect::<Result<Vec<_>, _>>()
        })
        .map_err(|error| PackagePathRefusal::Unreadable(error.to_string()))?;
    Ok(ResolvedNamespaceRows {
        rows,
        package_roots: package_roots.into(),
    })
}
