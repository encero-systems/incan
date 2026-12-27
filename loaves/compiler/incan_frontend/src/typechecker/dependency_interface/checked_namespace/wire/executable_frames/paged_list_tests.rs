//! A directory's lists are stored in pages cut by their content, so no count of declarations bounds a directory, the
//! same module always stores the same pages, and an edit rewrites one page of a list.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use sha2::{Digest, Sha256};

use super::super::Cell;
use super::namespace_directory::{ExecutableItemAddress, ItemBytes, NamespaceItems};
use super::namespace_items_tests::{SOURCE, repeated};
use super::paged_list::{
    BINARY_PAGES, KEY_PAGES, PAGE_MAXIMUM, PAGE_MINIMUM, PageCache, PageWriter, PagedList, page_count, resolve,
};
use super::{
    BodyIrModule, ExecutableScopeRecords, NamespacePlanRoster, RosterItems, encode_graph_executable_namespace,
    encode_namespace_plan_roster, open_graph_executable_scope, restore_graph_executable_namespace,
};
use crate::checker_records::{NamespaceDeclarationUse, NamespacePlanningError, NamespaceReceiverDemand};
use crate::typechecker::dependency_interface::checked_namespace::CheckedNamespaceInterface;

/// More one-line functions than one stored write could list in a planning roster directory before.
const PAST_ONE_WRITE: usize = 110_000;

/// A digest-like entry for position `index`.
fn digest(index: usize) -> Cell {
    Cell::Binary(Sha256::digest(index.to_be_bytes()).to_vec())
}

/// A written list: its directory cell and its pages by digest.
struct Written {
    root: Cell,
    pages: HashMap<String, ItemBytes>,
}

/// Write `entries` as a positional list, keeping its directory cell and each written page by its digest.
fn write(entries: Vec<Cell>) -> Result<Written, String> {
    let mut items = Vec::new();
    let root = PageWriter::new(SOURCE, &mut items).positional(BINARY_PAGES, entries)?;
    let pages = items
        .iter()
        .map(|bytes| (hex::encode(Sha256::digest(bytes)), ItemBytes::from(bytes.as_slice())))
        .collect();
    Ok(Written { root, pages })
}

impl Written {
    /// A page supply that counts each demand in `demands` and refuses a page that was not written.
    fn supply(&self, demands: &AtomicUsize) -> impl FnMut(&[ExecutableItemAddress]) -> Result<Vec<ItemBytes>, String> {
        move |addresses| {
            demands.fetch_add(1, Ordering::Relaxed);
            addresses
                .iter()
                .map(|address| {
                    self.pages
                        .get(&address.digest)
                        .cloned()
                        .ok_or_else(|| "missing page".to_owned())
                })
                .collect()
        }
    }

    /// The digests of the written pages.
    fn digests(&self) -> BTreeSet<&String> {
        self.pages.keys().collect()
    }
}

/// A list that fits one page stays in its directory: nothing is written beside it and no read fetches a page.
#[test]
fn a_list_that_fits_one_page_stays_in_its_directory() -> Result<(), Box<dyn std::error::Error>> {
    let entries: Vec<Cell> = (0..PAGE_MINIMUM).map(digest).collect();
    let written = write(entries.clone())?;
    assert!(written.pages.is_empty());
    let list = PagedList::positional(BINARY_PAGES, written.root.clone())?;
    assert!(list.is_whole());
    assert_eq!(list.whole(), Some(entries.as_slice()));
    Ok(())
}

/// Equal entries hash alike, so a run of them is cut only at the page maximum: still one stored write per page, and
/// still the same pages for the same entries.
#[test]
fn equal_entries_are_cut_at_the_page_maximum() -> Result<(), Box<dyn std::error::Error>> {
    let entries = vec![digest(0); 2 * PAGE_MAXIMUM + 1];
    let written = write(entries.clone())?;
    let list = PagedList::positional(BINARY_PAGES, written.root.clone())?;
    assert_eq!(page_count(&list), 3);
    // The two full pages hold equal entries, so they are one stored page; the last holds one entry.
    assert_eq!(written.pages.len(), 2);
    assert_eq!(write(entries.clone())?.digests(), written.digests());
    let demands = AtomicUsize::new(0);
    let cache = PageCache::new(SOURCE);
    let read = list.all(&cache, &mut written.supply(&demands))?;
    assert_eq!(read, entries);
    Ok(())
}

/// The same entries always give the same pages; changing one entry rewrites its page and the top page only, undoing
/// it gives the first pages back, and an inserted entry rewrites at most two pages. Every entry reads back.
#[test]
fn the_same_entries_always_give_the_same_pages() -> Result<(), Box<dyn std::error::Error>> {
    let entries: Vec<Cell> = (0..60_000).map(digest).collect();
    let first = write(entries.clone())?;
    let again = write(entries.clone())?;
    assert_eq!(first.root, again.root);
    assert_eq!(first.digests(), again.digests());
    assert!(first.pages.len() > 1);

    let mut edited = entries.clone();
    edited[30_000] = digest(1_000_000);
    let changed = write(edited)?;
    assert_ne!(changed.root, first.root);
    assert_eq!(changed.digests().difference(&first.digests()).count(), 1);
    let undone = write(entries.clone())?;
    assert_eq!(undone.root, first.root);
    assert_eq!(undone.digests(), first.digests());

    let mut inserted = entries.clone();
    inserted.insert(10, digest(2_000_000));
    let grown = write(inserted)?;
    assert!(grown.digests().difference(&first.digests()).count() <= 2);

    let demands = AtomicUsize::new(0);
    let list = PagedList::positional(BINARY_PAGES, first.root.clone())?;
    assert_eq!(list.len(), entries.len());
    let cache = PageCache::new(SOURCE);
    let [last] = <[Cell; 1]>::try_from(resolve(&[(&list, 59_999)], &cache, &mut first.supply(&demands))?)
        .map_err(|_| "one entry")?;
    assert_eq!(last, entries[59_999]);
    assert_eq!(demands.load(Ordering::Relaxed), 1);
    assert_eq!(list.all(&cache, &mut first.supply(&demands))?, entries);
    assert_eq!(demands.load(Ordering::Relaxed), 2);
    Ok(())
}

/// A keyed list finds an entry by its key through one page per level, and reports a key it lacks.
#[test]
fn a_keyed_list_finds_an_entry_through_one_page() -> Result<(), Box<dyn std::error::Error>> {
    let key = |entry: &Cell| match entry {
        Cell::Tuple(parts) => match parts.first() {
            Some(Cell::Binary(key)) => Ok(key.clone()),
            _ => Err("invalid entry".to_owned()),
        },
        _ => Err("invalid entry".to_owned()),
    };
    let entries: Vec<Cell> = (0..50_000_u64)
        .map(|index| {
            Cell::Tuple(vec![
                Cell::Binary((index * 2).to_be_bytes().to_vec()),
                Cell::Unsigned(index),
                Cell::Boolean(false),
            ])
        })
        .collect();
    let mut items = Vec::new();
    let root = PageWriter::new(SOURCE, &mut items).keyed(KEY_PAGES, entries.clone(), key)?;
    let written = Written {
        root,
        pages: items
            .iter()
            .map(|bytes| (hex::encode(Sha256::digest(bytes)), ItemBytes::from(bytes.as_slice())))
            .collect(),
    };
    let list = PagedList::keyed(KEY_PAGES, key, written.root.clone())?;
    assert!(page_count(&list) > 1);
    let cache = PageCache::new(SOURCE);
    let demands = AtomicUsize::new(0);
    let found = list.find(&(41_234_u64 * 2).to_be_bytes(), &cache, &mut written.supply(&demands))?;
    assert_eq!(found, Some((41_234, entries[41_234].clone())));
    assert_eq!(demands.load(Ordering::Relaxed), 1);
    assert_eq!(
        list.find(&7_u64.to_be_bytes(), &cache, &mut written.supply(&demands))?,
        None
    );
    Ok(())
}

/// The roster's items and pages by digest, counting the demands made of them.
fn counted(items: RosterItems, demands: Arc<AtomicUsize>) -> RosterItems {
    Arc::new(move |addresses: &[ExecutableItemAddress]| {
        demands.fetch_add(1, Ordering::Relaxed);
        items(addresses)
    })
}

/// 110,000 one-line functions, past what one stored write could list in a roster directory, store a roster and a
/// namespace that read back whole and by one declaration.
#[test]
fn a_module_past_one_stored_write_stores_and_reads_back() -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(CheckedNamespaceInterface::SCHEMA, 26);
    let mut module = repeated(PAST_ONE_WRITE, 1)?;
    // Each function gets its own canonical identity, so the roster's body lookup holds one key per function.
    for body in &mut module.bodies {
        if let Some(canonical) = &mut body.canonical {
            canonical.declaration_name = body.name.clone();
        }
    }
    let scopes = ExecutableScopeRecords::pack(SOURCE, &mut module, None)?;

    let namespace = encode_graph_executable_namespace(SOURCE, &mut module, &scopes.digests, &scopes.slots, None)?;
    assert!(namespace.items.len() > PAST_ONE_WRITE + 1);
    let items = NamespaceItems::new(&namespace);
    let restored = restore_graph_executable_namespace(
        internal_models::decode_executable_namespace_frame(&namespace.directory)?,
        SOURCE,
        |addresses| items.all(addresses).map_err(String::from),
        |digest| {
            let bytes = scopes.values.get(digest).ok_or("missing test scope")?;
            Ok(open_graph_executable_scope(bytes, SOURCE, digest)?)
        },
    )?;
    let mut expected = module.clone();
    expected.published_callables.clear();
    assert_eq!(restored, expected);
    // One demand for the pages of every list, one for the items.
    assert_eq!(items.demands(), 2);

    let roster = encode_namespace_plan_roster(SOURCE, &mut module, &scopes, &[], None)?;
    let demands = Arc::new(AtomicUsize::new(0));
    let view = internal_models_native::checker_records::decode_owned_namespace_view(
        &internal_models_native::checker_records::encode_graph_namespace_value(&internal_models::GraphNamespaceValue {
            entry_exit_status_known: true,
            invalid_exit_status: None,
            package_paths: Vec::new(),
            module: SOURCE.into(),
            interface: vec![1],
            body_ir: roster.directory.clone(),
            lowering_inputs: Vec::new(),
            package_roots: Vec::new(),
            call_reads: Vec::new(),
            call_reads_known: true,
            identity_proof: Vec::new(),
            stored_callable_evidence: Vec::new(),
        })
        .map_err(|error| format!("{error:?}"))?,
    )
    .map_err(|error| format!("{error:?}"))?;
    let opened = NamespacePlanRoster::open(view.body_ir, SOURCE, counted(roster.supplier(), Arc::clone(&demands)))?;
    let last = module.bodies[PAST_ONE_WRITE - 1]
        .canonical
        .clone()
        .ok_or("missing last identity")?;
    let mut positioned = opened.positioned()?.ok_or("missing positioned declarations")?;
    assert!(positioned.read(NamespaceReceiverDemand::Method(&last))?.is_some());
    // One lookup page, then the digest page and the item: no other page of the roster.
    assert_eq!(demands.load(Ordering::Relaxed), 3);
    drop(positioned);
    let plan_only = NamespaceDeclarationUse::NativePreparation(&Default::default());
    let none = |_: &str, _: &str, _: &str| Err(NamespacePlanningError::MissingScope);
    let whole = opened.declarations(plan_only, none)?;
    assert_eq!(whole.bodies.len(), PAST_ONE_WRITE + 1);
    Ok(())
}

/// Encode a module's namespace and roster, returning each directory and the set of everything written beside it.
fn stored(module: &mut BodyIrModule) -> Result<(Vec<u8>, BTreeSet<Vec<u8>>, Vec<u8>, BTreeSet<Vec<u8>>), String> {
    let scopes = ExecutableScopeRecords::pack(SOURCE, module, None)?;
    let namespace = encode_graph_executable_namespace(SOURCE, module, &scopes.digests, &scopes.slots, None)
        .map_err(|error| format!("{error:?}"))?;
    let roster = encode_namespace_plan_roster(SOURCE, module, &scopes, &[], None)?;
    Ok((
        namespace.directory,
        namespace.items.into_iter().collect(),
        roster.directory,
        roster.items.into_iter().collect(),
    ))
}

/// Two builds of one module store identical directories and pages, an edit of one function rewrites its item and the
/// pages that name it, and undoing the edit stores the first directories again.
#[test]
fn an_edit_rewrites_one_item_and_its_pages() -> Result<(), Box<dyn std::error::Error>> {
    let count = 30_000;
    let mut module = repeated(count, 1)?;
    let first = stored(&mut module.clone())?;
    assert_eq!(stored(&mut module.clone())?, first);

    let name = module.bodies[20_000].name.clone();
    module.bodies[20_000].name = "renamed".into();
    let edited = stored(&mut module.clone())?;
    // The namespace rewrites the function's item and the one page of body digests that names it.
    assert_eq!(edited.1.difference(&first.1).count(), 2);
    // The roster also rewrites the lookup pages its identity leaves and joins.
    let roster_changes = edited.3.difference(&first.3).count();
    assert!(
        (2..=4).contains(&roster_changes),
        "the roster rewrote {roster_changes} items and pages"
    );

    module.bodies[20_000].name = name;
    assert_eq!(stored(&mut module)?, first);
    Ok(())
}
