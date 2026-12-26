//! A namespace's package roots and warnings as its record stores them: rows of its package path table, named by their
//! paths.

use incan_frontend::diagnostics::CompileError;
use incan_frontend::package_paths::{PackagePathBook, stored_identity};

use super::PendingNamespaceValue;

/// What a namespace's record stores of its package roots and warnings, with the package path table they name.
pub(super) struct StoredPackageFields {
    pub(super) roots: Vec<String>,
    pub(super) paths: Vec<Vec<u8>>,
    pub(super) warnings: Option<Vec<CompileError>>,
}

impl PendingNamespaceValue {
    /// The namespace's roots and warnings as its record stores them, with its package path table: inside the
    /// namespace's writing scope each root, and each related declaration of another package in a warning, names its
    /// row, and every row is named by its path from `book`. A namespace without a proof, a compilation without a book,
    /// a warning citing a site in another package's file, or a row without a path keeps `positioned`, the roots with
    /// their spans, its warnings as checked (`warnings` is `None`) and no table; a refused path is traced by its
    /// reason, and a move in its library has the module checked again.
    pub(super) fn stored_package_fields(
        &mut self,
        book: Option<&PackagePathBook>,
        own_library: Option<&str>,
        positioned: &[String],
    ) -> Result<StoredPackageFields, String> {
        let unnamed = || StoredPackageFields {
            roots: positioned.to_vec(),
            paths: Vec::new(),
            warnings: None,
        };
        let Some(book) = book.filter(|_| !self.identity_proof.is_empty()) else {
            return Ok(unnamed());
        };
        let roots = &self.package_roots;
        let warnings = &self.warnings;
        let (mut stored, warnings) = self
            .rows
            .write(|| {
                let roots = roots
                    .iter()
                    .map(|root| incan_semantics_core::encode_checked_declaration_identity(&stored_identity(root)))
                    .collect::<Vec<_>>();
                (
                    roots,
                    incan_frontend::checker_records::stored_warnings(warnings, own_library),
                )
            })
            .map_err(|error| error.to_string())?;
        let Some(warnings) = warnings else {
            super::super::namespace_crumb::refused_package_path(&self.module, "warning site");
            return Ok(unnamed());
        };
        match self.rows.paths(|identity| book.path(identity)) {
            Ok(paths) if paths.is_empty() => Ok(unnamed()),
            Ok(paths) => {
                stored.sort_unstable();
                let paths = paths
                    .iter()
                    .map(incan_semantics_core::emitted_symbol::encode_package_path_bytes)
                    .collect();
                Ok(StoredPackageFields {
                    roots: stored,
                    paths,
                    warnings: Some(warnings),
                })
            }
            Err(refusal) => {
                super::super::namespace_crumb::refused_package_path(&self.module, refusal.reason());
                Ok(unnamed())
            }
        }
    }
}
