//! The Loaf interfaces a namespace selected by a key alone was checked against, compared with those a unit loaded.

use incan_frontend::loaf_index::LoafIndex;
use internal_models_native::LoafInterfaceRead;

/// Whether every named Loaf is loaded with the interface the namespace was checked against. A Loaf the unit does not
/// load fails the comparison like a changed one.
pub(super) fn loaf_interfaces_current(named: &[LoafInterfaceRead], loaded: impl Fn(&str) -> Option<String>) -> bool {
    named
        .iter()
        .all(|read| loaded(&read.loaf).is_some_and(|interface| interface == read.interface))
}

/// The interface of the Loaf `key` as this unit loaded it: the semantic facts its publication receipt names for the
/// exact manifest the index admitted, or that manifest's digest when the Loaf publishes no facts at all. `None` when
/// the unit does not load the Loaf or its receipt cannot be read.
pub(super) fn loaded_loaf_interface(loaves: &LoafIndex, key: &str) -> Option<String> {
    let artifact = &loaves.demand(key).ok()??.artifact;
    let digest = &artifact.identity.digest;
    let digest = digest.strip_prefix("sha256:").unwrap_or(digest);
    let facts = artifact
        .dir
        .join(format!("{}.incnfacts", incan_loaf_names::artifact_stem(&artifact.name)));
    if !facts.is_file() {
        return Some(format!("manifest {digest}"));
    }
    match internal_models_native::library_fact_archive::published_archive_semantic_facts(
        &facts.to_string_lossy(),
        digest,
    ) {
        Ok(Some(published)) => Some(format!("facts {published}")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(loaf: &str, interface: &str) -> LoafInterfaceRead {
        LoafInterfaceRead {
            loaf: loaf.into(),
            interface: interface.into(),
        }
    }

    fn loaded(key: &str) -> Option<String> {
        match key {
            "cells" => Some("facts a".into()),
            "std" => Some("manifest b".into()),
            _ => None,
        }
    }

    #[test]
    fn a_keyed_namespace_whose_loaf_interface_changed_is_not_admitted() {
        assert!(loaf_interfaces_current(
            &[read("cells", "facts a"), read("std", "manifest b")],
            loaded
        ));
        assert!(!loaf_interfaces_current(
            &[read("cells", "facts z"), read("std", "manifest b")],
            loaded
        ));
    }

    #[test]
    fn a_keyed_namespace_that_names_a_loaf_the_unit_does_not_load_is_not_admitted() {
        assert!(!loaf_interfaces_current(
            &[read("cells", "facts a"), read("gone", "facts a")],
            loaded
        ));
    }
}
