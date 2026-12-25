//! A namespace's package roots as its record stores them: rows of its package path table, named by their paths.

use incan_frontend::package_paths::{PackagePathBook, stored_identity};

use super::PendingNamespaceValue;

impl PendingNamespaceValue {
    /// The namespace's roots as its record stores them, with its package path table: inside the namespace's writing
    /// scope each root names its row, and every row is named by its path from `book`. A namespace without a proof, a
    /// compilation without a book, or a row without a path keeps `positioned`, the roots with their spans, and no
    /// table; a refused path is traced by its reason, and a move in its library has the module checked again.
    pub(super) fn stored_roots(
        &mut self,
        book: Option<&PackagePathBook>,
        positioned: &[String],
    ) -> Result<(Vec<String>, Vec<Vec<u8>>), String> {
        let Some(book) = book.filter(|_| !self.identity_proof.is_empty() && !self.package_roots.is_empty()) else {
            return Ok((positioned.to_vec(), Vec::new()));
        };
        let roots = &self.package_roots;
        let mut stored = self
            .rows
            .write(|| {
                roots
                    .iter()
                    .map(|root| incan_semantics_core::encode_checked_declaration_identity(&stored_identity(root)))
                    .collect::<Vec<_>>()
            })
            .map_err(|error| error.to_string())?;
        match self.rows.paths(|identity| book.path(identity)) {
            Ok(paths) => {
                stored.sort_unstable();
                let paths = paths
                    .iter()
                    .map(incan_semantics_core::emitted_symbol::encode_package_path_bytes)
                    .collect();
                Ok((stored, paths))
            }
            Err(refusal) => {
                super::super::namespace_crumb::refused_package_path(&self.module, refusal.reason());
                Ok((positioned.to_vec(), Vec::new()))
            }
        }
    }
}
