//! Lookup from a module's authored spelling to the declaration already published by its owner.

pub(crate) use internal_models_native::library_name_facts::DeclarationSource;

/// Spell the authored address within a Loaf, independent of how a consumer imports it.
pub(crate) fn qualified_name(module: &[String], name: &str) -> String {
    module
        .iter()
        .map(String::as_str)
        .chain(std::iter::once(name))
        .collect::<Vec<_>>()
        .join("::")
}
