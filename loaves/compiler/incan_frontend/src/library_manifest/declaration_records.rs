//! Lookup from a module's authored spelling to the declaration already published by its owner.

use internal_models_native::library_declaration_rows::{LibraryDeclarationKey, LibraryDeclarationKind};
use serde::{Deserialize, Serialize};

/// The selected checked declaration row for an authored binding.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) enum DeclarationSource {
    /// A declaration also exported directly at the Loaf root uses its checked root row.
    Root { kind: LibraryDeclarationKind, name: String },
    /// An authored declaration addressed by its checked declaration key.
    Scoped(LibraryDeclarationKey),
}

/// Spell the authored address within a Loaf, independent of how a consumer imports it.
pub(crate) fn qualified_name(module: &[String], name: &str) -> String {
    module
        .iter()
        .map(String::as_str)
        .chain(std::iter::once(name))
        .collect::<Vec<_>>()
        .join("::")
}
