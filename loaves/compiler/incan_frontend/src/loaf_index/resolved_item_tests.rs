//! Resolved Rust item tests: a Loaf index reads its retained Rust ABI items and names them by their resolved paths.

use super::lazy_entry::IndexedLoaf;
use super::{LoafIdentity, LoafIndex, LoafNamespace};
use crate::library_manifest::{LibraryManifest, LibraryRustAbi};
use incan_lang::interop::{RustItemKind, RustItemMetadata, RustTypeInfo, RustVisibility};
use incan_loaf_names::artifact_stem;
use std::collections::BTreeSet;
use std::sync::Arc;

/// A Rust path no Loaf's summary names is looked up in each Loaf's Rust facet, read and authenticated at the index
/// revision the Loaf's summary names, so the lookup demands no Loaf's manifest.
#[test]
fn a_shipped_abi_cache_answers_without_its_loafs_manifest() -> Result<(), Box<dyn std::error::Error>> {
    let path = "native::Header";
    let directory = tempfile::tempdir()?;
    let item = RustItemMetadata {
        canonical_path: path.to_owned(),
        definition_path: None,
        visibility: RustVisibility::Public,
        kind: RustItemKind::Type(RustTypeInfo::default()),
    };
    let mut manifest = LibraryManifest::new("catalog", "1.0.0");
    manifest.rust_abi = LibraryRustAbi::from_items(vec![item]);
    let native = manifest.prepare_native_records()?;
    let digest = manifest
        .rust_abi
        .as_ref()
        .and_then(|abi| abi.cache_digest.clone())
        .ok_or("the facet has no index revision")?;
    let header = manifest.publication_header()?;
    let facts = manifest.prepare_loaf_publication_facts(&header, None, None, None, native)?;
    let marker = directory.path().join(format!("{}.incnlib", artifact_stem("catalog")));
    std::fs::write(marker.with_extension("incnrecords"), facts.records)?;
    std::fs::write(marker.with_extension("incnfacts"), facts.receipt)?;
    std::fs::write(&marker, header)?;
    let identity = LoafIdentity {
        name: "catalog".to_owned(),
        version: "1.0.0".to_owned(),
        digest: "admitted-digest".to_owned(),
        feature_projection: BTreeSet::new(),
    };
    let namespace = LoafNamespace::Dependency {
        key: "catalog".to_owned(),
    };
    let mut indexed = IndexedLoaf::summary_only("catalog".to_owned(), namespace, identity);
    // The summary alone names the facet: the lookup reads the facet's records, not the Loaf's manifest.
    indexed.dir = directory.path().to_path_buf();
    let mut summary = serde_json::to_value(indexed.summary()?)?;
    summary["rust_abi_cache_declared"] = true.into();
    summary["rust_abi_cache"] = true.into();
    summary["rust_abi_cache_digest"] = digest.into();
    let updated = serde_json::from_value(summary)?;
    indexed = IndexedLoaf::known(indexed.key, indexed.namespace, indexed.dir, updated);
    let observation = indexed.clone();
    let mut index = LoafIndex::default();
    index.entries.insert("catalog".to_owned(), indexed);

    let found = index
        .rust_abi_item(path)
        .ok_or("the shipped ABI cache did not answer")?;

    assert_eq!(found.canonical_path, path);
    assert!(!observation.was_demanded(), "the lookup demanded the Loaf's manifest");
    Ok(())
}

/// Releasing decoded items after checking drops every shared item the index held, and a later lookup answers
/// again through the same lookup order instead of from a retained copy.
#[test]
fn released_items_leave_the_index_and_decode_again() -> Result<(), Box<dyn std::error::Error>> {
    let path = "native::Header";
    let mut index = LoafIndex::default();
    index.add_rust_facts(
        &Default::default(),
        [(
            path.to_owned(),
            RustItemMetadata {
                canonical_path: path.to_owned(),
                definition_path: None,
                visibility: RustVisibility::Public,
                kind: RustItemKind::Type(RustTypeInfo::default()),
            },
        )]
        .into_iter()
        .collect(),
    );
    let first = index.rust_abi_item(path).ok_or("the installed fact did not answer")?;
    assert_eq!(Arc::strong_count(&first), 2, "the index shares the item it decoded");

    index.release_resolved_rust_items();

    assert_eq!(
        Arc::strong_count(&first),
        1,
        "the released index still holds the decoded item"
    );
    let again = index.rust_abi_item(path).ok_or("a released item no longer answers")?;
    assert!(!Arc::ptr_eq(&first, &again), "the lookup answered from a retained copy");
    assert_eq!(again.canonical_path, path);
    Ok(())
}

/// A path no provider holds is looked up once: the index keeps its absence with the items it decoded, so a later
/// lookup doesn't walk the Loaves again. Adding a provider releases the absence with every other answer.
#[test]
fn an_absent_path_is_looked_up_once_until_a_provider_is_added() -> Result<(), Box<dyn std::error::Error>> {
    let path = "native::Header";
    let item = RustItemMetadata {
        canonical_path: path.to_owned(),
        definition_path: None,
        visibility: RustVisibility::Public,
        kind: RustItemKind::Type(RustTypeInfo::default()),
    };
    let mut index = LoafIndex::default();
    assert!(index.rust_abi_item(path).is_none(), "an empty index found the path");

    // A fact that appears without a provider being added isn't read: the lookup answers from the kept absence.
    index.rust_facts.insert(path.to_owned(), item.clone());
    assert!(
        index.rust_abi_item(path).is_none(),
        "the second lookup walked the providers again"
    );

    index.add_rust_facts(&Default::default(), [(path.to_owned(), item)].into_iter().collect());
    let found = index
        .rust_abi_item(path)
        .ok_or("an added provider did not release the absence")?;
    assert_eq!(found.canonical_path, path);
    Ok(())
}

/// The dependency Loaves' published Rust paths are built once per inventory: each unit's copy of the index, as a
/// request compiling several units against one dependency makes them, reads the same set.
#[test]
fn the_published_rust_paths_are_built_once_for_every_unit_of_an_inventory() -> Result<(), Box<dyn std::error::Error>> {
    let identity = LoafIdentity {
        name: "catalog".to_owned(),
        version: "1.0.0".to_owned(),
        digest: "admitted-digest".to_owned(),
        feature_projection: BTreeSet::new(),
    };
    let namespace = LoafNamespace::Dependency {
        key: "catalog".to_owned(),
    };
    let indexed = IndexedLoaf::summary_only("catalog".to_owned(), namespace, identity);
    let mut summary = indexed.summary()?.clone();
    summary.rust_paths = BTreeSet::from(["native::Header".to_owned(), "native::Body".to_owned()]);
    let indexed = IndexedLoaf::known(indexed.key, indexed.namespace, indexed.dir, summary);
    let mut index = LoafIndex::default();
    index.entries.insert("catalog".to_owned(), indexed);

    let units = [index.clone(), index.clone(), index];
    let first = units[0].published_rust_record_paths()?;
    assert_eq!(
        first.iter().map(String::as_str).collect::<Vec<_>>(),
        ["native::Body", "native::Header"]
    );
    for unit in &units[1..] {
        assert!(
            Arc::ptr_eq(&first, &unit.published_rust_record_paths()?),
            "a unit rebuilt the published set"
        );
    }
    Ok(())
}

/// A Loaf whose manifest declares a Rust facet this compiler did not read, as one published at an older revision,
/// answers none of its paths from the facet: its unit extracts them. The summary's paths are the manifest's Rust
/// items and bindings, the whole list such a Loaf names.
#[test]
fn a_facet_at_an_unread_revision_hands_its_paths_to_extraction() -> Result<(), Box<dyn std::error::Error>> {
    let identity = LoafIdentity {
        name: "catalog".to_owned(),
        version: "1.0.0".to_owned(),
        digest: "admitted-digest".to_owned(),
        feature_projection: BTreeSet::new(),
    };
    let namespace = LoafNamespace::Dependency {
        key: "catalog".to_owned(),
    };
    let indexed = IndexedLoaf::summary_only("catalog".to_owned(), namespace, identity);
    let mut summary = indexed.summary()?.clone();
    summary.rust_paths = BTreeSet::from(["native::Header".to_owned()]);
    summary.rust_abi_cache_declared = true;
    summary.rust_abi_cache = false;
    // A revision of the older indexed form, which this compiler does not read.
    summary.rust_abi_cache_digest = Some("sha256:older-index".to_owned());
    let indexed = IndexedLoaf::known(indexed.key, indexed.namespace, indexed.dir, summary);
    let mut index = LoafIndex::default();
    index.entries.insert("catalog".to_owned(), indexed);

    assert_eq!(
        index.stale_shipped_rust_paths(),
        BTreeSet::from(["native::Header".to_owned()])
    );
    assert!(index.rust_abi_item("native::Header").is_none());
    index.validate_demands()?;
    Ok(())
}
