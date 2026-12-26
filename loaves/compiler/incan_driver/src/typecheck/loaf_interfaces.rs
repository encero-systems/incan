//! The Loaf interfaces a namespace selected by a key alone was checked against, compared with those a unit loaded.

use std::collections::HashMap;

use incan_frontend::loaf_index::LoafIndex;
use internal_models_native::LoafInterfaceRead;

/// The interface of each Loaf a check compares a keyed namespace against, read once per Loaf key and check: every
/// namespace that names a Loaf compares the same answer, which depends only on the key.
#[derive(Default)]
pub(super) struct LoadedInterfaces {
    read: HashMap<String, Option<String>>,
}

impl LoadedInterfaces {
    /// Whether every named Loaf is loaded with the interface the namespace was checked against, reading a Loaf's
    /// interface with `load` only the first time any namespace names it. A Loaf the unit does not load fails the
    /// comparison like a changed one.
    pub(super) fn current(&mut self, named: &[LoafInterfaceRead], load: impl Fn(&str) -> Option<String>) -> bool {
        named.iter().all(|read| {
            if !self.read.contains_key(&read.loaf) {
                self.read.insert(read.loaf.clone(), load(&read.loaf));
            }
            self.read
                .get(&read.loaf)
                .is_some_and(|interface| interface.as_deref() == Some(read.interface.as_str()))
        })
    }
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
    use std::cell::Cell;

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
        let mut interfaces = LoadedInterfaces::default();
        assert!(interfaces.current(&[read("cells", "facts a"), read("std", "manifest b")], loaded));
        assert!(!interfaces.current(&[read("cells", "facts z"), read("std", "manifest b")], loaded));
    }

    #[test]
    fn a_keyed_namespace_that_names_a_loaf_the_unit_does_not_load_is_not_admitted() {
        let mut interfaces = LoadedInterfaces::default();
        assert!(!interfaces.current(&[read("cells", "facts a"), read("gone", "facts a")], loaded));
    }

    /// Namespaces that name the same Loaves read each Loaf's interface once, the one that is absent included.
    #[test]
    fn each_loaf_interface_is_read_once_per_check() {
        let reads = Cell::new(0);
        let counted = |key: &str| {
            reads.set(reads.get() + 1);
            loaded(key)
        };
        let mut interfaces = LoadedInterfaces::default();
        for _ in 0..3 {
            assert!(interfaces.current(&[read("cells", "facts a"), read("std", "manifest b")], counted));
            assert!(!interfaces.current(&[read("gone", "facts a")], counted));
        }
        assert_eq!(reads.get(), 3);
    }
}
