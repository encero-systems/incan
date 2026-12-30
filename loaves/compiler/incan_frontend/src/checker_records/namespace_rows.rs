//! A stored namespace's package roots and warnings, read through its package path table resolved by the request's one
//! resolver of package paths.

use std::sync::Arc;

use incan_semantics_core::{CanonicalSymbolId, SymbolOrigin};

use super::GraphNamespaceHeader;
use crate::diagnostics::{CompileError, RelatedDeclaration};
use crate::package_paths::{PackagePathRefusal, PackagePathResolver, ResolvedRows, current_identity, stored_identity};

/// A namespace's package path table resolved once by the request's resolver, with its roots and warnings read through
/// it. Every page of the namespace is restored inside the same rows.
#[derive(Debug, Clone)]
pub struct ResolvedNamespaceRows {
    pub rows: ResolvedRows,
    pub package_roots: Arc<[CanonicalSymbolId]>,
    /// The warnings, each related declaration of another package where its library declares it now.
    pub warnings: Arc<[CompileError]>,
}

impl GraphNamespaceHeader {
    /// Resolve the namespace's package path table once, through `resolver`, the request's one resolver, and read its
    /// roots and warnings through it. A path that names no declaration now, or more than one, refuses the namespace:
    /// its module is checked again.
    pub fn resolve_package_roots(
        &self,
        resolver: &PackagePathResolver,
    ) -> Result<&ResolvedNamespaceRows, PackagePathRefusal> {
        if let Some(resolved) = self.resolved_rows.get() {
            return Ok(resolved);
        }
        let resolved = resolve_namespace_rows(&self.package_paths, &self.package_roots, &self.warnings, resolver)?;
        Ok(self.resolved_rows.get_or_init(|| resolved))
    }

    /// The package roots as the libraries declare them now: through the resolved table, or as stored when the
    /// namespace has no table. A table that was not resolved yields the stored roots, which name rows.
    pub fn current_package_roots(&self) -> &[CanonicalSymbolId] {
        match self.resolved_rows.get() {
            Some(resolved) => &resolved.package_roots,
            None => &self.package_roots,
        }
    }

    /// The warnings with each related declaration where its library declares it now, read as
    /// [`Self::current_package_roots`] reads the roots.
    pub fn current_warnings(&self) -> &[CompileError] {
        match self.resolved_rows.get() {
            Some(resolved) => &resolved.warnings,
            None => &self.warnings,
        }
    }
}

/// Resolve `paths` through `resolver` and read each stored root and warning through the resolved rows.
pub(crate) fn resolve_namespace_rows(
    paths: &[incan_semantics_core::stable_identity::package_path::PackageDeclarationPath],
    stored: &[CanonicalSymbolId],
    warnings: &[CompileError],
    resolver: &PackagePathResolver,
) -> Result<ResolvedNamespaceRows, PackagePathRefusal> {
    if paths.is_empty() {
        return Ok(ResolvedNamespaceRows {
            rows: ResolvedRows::default(),
            package_roots: stored.into(),
            warnings: warnings.into(),
        });
    }
    let rows = ResolvedRows::resolve(paths, |path| resolver.resolve(path))?;
    let (package_roots, warnings) = rows
        .restore(|| {
            let roots = stored
                .iter()
                .cloned()
                .map(current_identity)
                .collect::<Result<Vec<_>, _>>()?;
            let warnings = warnings
                .iter()
                .map(|warning| {
                    with_declaration_sites(warning, |related| {
                        current_identity(related.identity.clone()).map(|current| current.declaration_span)
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok((roots, warnings))
        })
        .map_err(|error| PackagePathRefusal::Unreadable(error.to_string()))?;
    Ok(ResolvedNamespaceRows {
        rows,
        package_roots: package_roots.into(),
        warnings: warnings.into(),
    })
}

/// The warnings as a namespace stores them, written inside its package rows' writing scope: each related declaration
/// of a package other than `own_library` names its row. `None` when such a declaration carries a site in its
/// library's file, which no path names; the namespace then keeps its positions.
pub fn stored_warnings(warnings: &[CompileError], own_library: Option<&str>) -> Option<Vec<CompileError>> {
    let other_package = |identity: &CanonicalSymbolId| matches!(&identity.origin, SymbolOrigin::Package { library, .. } if Some(library.as_str()) != own_library);
    warnings
        .iter()
        .map(|warning| {
            with_declaration_sites(warning, |related| match other_package(&related.identity) {
                true if related.site_span.is_some() => Err(String::new()),
                true => Ok(stored_identity(&related.identity).declaration_span),
                false => Ok(related.identity.declaration_span),
            })
            .ok()
        })
        .collect()
}

/// `warning` with each related declaration's site replaced by `site`; its wording and every other range unchanged.
fn with_declaration_sites(
    warning: &CompileError,
    mut site: impl FnMut(&RelatedDeclaration) -> Result<incan_semantics_core::HirSourceSpan, String>,
) -> Result<CompileError, String> {
    if warning.related_declarations().is_empty() {
        return Ok(warning.clone());
    }
    let sites = warning
        .related_declarations()
        .iter()
        .map(&mut site)
        .collect::<Result<Vec<_>, _>>()?;
    let (recipe, mut ranges) = warning.clone().into_recipe();
    ranges.declarations = sites;
    recipe
        .diagnostic(&ranges)
        .ok_or_else(|| "a warning's related declarations do not match its sites".to_owned())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use incan_semantics_core::stable_identity::package_path::PackageDeclarationPath;
    use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, SemanticSourceTargetKind, SymbolOrigin};

    use super::resolve_namespace_rows;
    use crate::diagnostics::CompileError;
    use crate::package_paths::{PackagePathRefusal, PackagePathResolver, PackageRows, stored_identity};

    /// A function of the package `remote` declared at `start..end`.
    fn declared(start: usize, end: usize) -> CanonicalSymbolId {
        CanonicalSymbolId {
            namespace: incan_semantics_core::SymbolNamespace::OrdinaryLexical,
            origin: SymbolOrigin::Package {
                library: "remote".into(),
                module_path: vec!["origin".into()],
            },
            declaration_name: "helper".into(),
            kind: SemanticSourceTargetKind::Function,
            scope_discriminant: None,
            declaration_span: HirSourceSpan::new(start, end),
        }
    }

    /// Two namespaces of one request that name the same package declaration are read through the request's one
    /// resolver: the path is resolved once, and both read the declaration where the library has it now.
    #[test]
    fn namespaces_of_one_request_resolve_a_shared_path_once() -> Result<(), Box<dyn std::error::Error>> {
        let mut rows = PackageRows::default();
        let stored = rows.write(|| vec![stored_identity(&declared(10, 40))])?;
        let paths = rows.paths(|identity| {
            PackageDeclarationPath::top_level(identity, None).ok_or(PackagePathRefusal::NotPackage)
        })?;
        let resolved = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&resolved);
        let resolver = PackagePathResolver::new(move |_| {
            counted.fetch_add(1, Ordering::SeqCst);
            Ok(declared(90, 120))
        });
        for _ in 0..2 {
            let namespace = resolve_namespace_rows(&paths, &stored, &[], &resolver)?;
            assert_eq!(namespace.package_roots.as_ref(), [declared(90, 120)]);
        }
        assert_eq!(resolved.load(Ordering::SeqCst), 1);
        Ok(())
    }

    /// A stored warning whose note says where a library declaration is declared names it by its row, and reads back
    /// with the note at the line the library declares it now: a moved declaration is never shown at its old line.
    #[test]
    fn a_stored_warning_says_where_a_moved_declaration_is_declared_now() -> Result<(), Box<dyn std::error::Error>> {
        let warning = CompileError::warning("unused".into(), HirSourceSpan::new(1, 2))
            .with_related_declaration(declared(10, 40), "'helper' is declared here");
        let mut rows = PackageRows::default();
        let (stored_roots, stored_warnings) = rows.write(|| {
            let warnings = super::stored_warnings(std::slice::from_ref(&warning), Some("local"));
            (vec![stored_identity(&declared(10, 40))], warnings)
        })?;
        let stored_warnings = stored_warnings.ok_or("a library declaration without a site has a row")?;
        assert_ne!(stored_warnings[0].related_declarations()[0].identity, declared(10, 40));
        let paths = rows.paths(|identity| {
            PackageDeclarationPath::top_level(identity, None).ok_or(PackagePathRefusal::NotPackage)
        })?;
        let resolver = PackagePathResolver::new(|_| Ok(declared(90, 120)));
        let namespace = resolve_namespace_rows(&paths, &stored_roots, &stored_warnings, &resolver)?;
        let read = &namespace.warnings[0];
        assert_eq!(read.related_declarations()[0].identity, declared(90, 120));
        assert_eq!(
            (read.span, read.kind, read.message.as_str()),
            (warning.span, warning.kind, "unused")
        );
        assert_eq!(read.related_declarations()[0].label, "'helper' is declared here");

        // The compiled package's own declarations keep their positions, and a library site no path names keeps
        // the namespace positioned.
        let own = super::stored_warnings(std::slice::from_ref(&warning), Some("remote"));
        assert_eq!(own, Some(vec![warning.clone()]));
        let sited = CompileError::new("unused".into(), HirSourceSpan::new(1, 2)).with_related_declaration_at(
            declared(10, 40),
            HirSourceSpan::new(12, 14),
            "used here",
        );
        assert_eq!(super::stored_warnings(&[sited], Some("local")), None);
        Ok(())
    }
}
