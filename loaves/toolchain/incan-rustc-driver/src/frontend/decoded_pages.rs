//! Graph body pages this driver process has already checked, by observed file generation and byte digest.
//!
//! A resident worker checks one program keystroke after keystroke, and the engine offers it the same unchanged pages
//! each time. Decoding and authenticating a page through the shared checker codec costs more than checking the body
//! afresh, so a later request for the same bytes and owner reuses the authenticated record while it is retained.
//! A stable file with a retained observation needs no new read or hash. Replacement is observed independently.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use incan_frontend::checker_records::GraphBodyRecord;
use incan_frontend::package_paths::AdoptedTables;

use crate::byte_lengths::recorded_length;
use crate::native_search::FileGeneration;

/// Distinct decoded values and file observations retained by this worker.
const MAX_DECODED_PAGES: usize = 4096;
/// Encoded charge for retained pages. A measured 18.7 MiB working set released 63.2 MiB of live heap on macOS.
/// A page is charged the encoded bytes of what it holds: its row, and the body item it fetched when the row names one.
const MAX_DECODED_WIRE_BYTES: u64 = 20 * 1024 * 1024;

#[derive(Default)]
struct DecodedPages {
    pages: HashMap<[u8; 32], CachedPage>,
    /// A checking identity points into the same bounded pages; it owns no payload.
    checking_pages: HashMap<[u8; 32], [u8; 32]>,
    page_order: VecDeque<[u8; 32]>,
    generations: HashMap<FileGeneration, [u8; 32]>,
    generation_order: VecDeque<FileGeneration>,
    /// The bytes the kept pages and the body items they fetched were decoded from.
    bytes: u64,
}

struct CachedPage {
    page: DecodedBodyPage,
    wire_bytes: u64,
}

impl DecodedPages {
    /// Borrow the authenticated identity before sharing its immutable payload with a new invocation. A page whose
    /// package path tables `current` finds resolving otherwise now names declarations that moved: it is not lent.
    fn lookup(&self, digest: [u8; 32], identity: &str, current: Current<'_>) -> Option<DecodedBodyPage> {
        let cached = self.pages.get(&digest)?;
        let current = cached.page.tables.as_ref().is_none_or(current);
        (current && cached.page.record.identity == identity).then(|| cached.page.clone())
    }

    /// Share a retained page's checking fields independently of its executable frame, while the checking fields' own
    /// package-path bindings remain current. The index never outlives the complete page it names.
    fn lookup_checking(&self, digest: [u8; 32], identity: &str, current: Current<'_>) -> Option<CheckingPair> {
        let page = &self.pages.get(self.checking_pages.get(&digest)?)?.page;
        let checking = page.checking.as_ref()?;
        if page.record.identity != identity
            || checking.digest != digest
            || !checking.tables.as_ref().is_none_or(current)
        {
            return None;
        }
        Some(CheckingPair {
            local: Arc::clone(&page.record.local),
            final_value: Arc::clone(&page.record.final_value),
            identity: checking.clone(),
        })
    }

    /// Remove only an alias still pointing at the evicted page; a later page may retain the same checking pair.
    fn forget_checking(&mut self, digest: [u8; 32], page: &DecodedBodyPage) {
        if let Some(checking) = &page.checking
            && self.checking_pages.get(&checking.digest) == Some(&digest)
        {
            self.checking_pages.remove(&checking.digest);
        }
    }

    /// Admit a digest and its optional file observation, retaining existing values when the digest is already cached
    /// with the same package path resolution; a page read again through tables that resolve otherwise replaces it.
    /// The page is charged its row's bytes and the bytes of the body item it holds.
    fn keep(&mut self, digest: [u8; 32], record: &DecodedBodyPage, row_bytes: u64, generation: Option<FileGeneration>) {
        let wire_bytes = row_bytes.saturating_add(record.item_bytes);
        if wire_bytes > MAX_DECODED_WIRE_BYTES {
            return;
        }
        if self
            .pages
            .get(&digest)
            .is_some_and(|cached| cached.page.tables != record.tables)
            && let Some(replaced) = self.pages.remove(&digest)
        {
            self.bytes -= replaced.wire_bytes;
            self.forget_checking(digest, &replaced.page);
            self.page_order.retain(|kept| *kept != digest);
        }
        if !self.pages.contains_key(&digest) {
            self.make_room(wire_bytes);
            self.pages.insert(
                digest,
                CachedPage {
                    page: record.clone(),
                    wire_bytes,
                },
            );
            self.page_order.push_back(digest);
            self.bytes += wire_bytes;
        }
        if let Some(checking) = &record.checking {
            self.checking_pages.insert(checking.digest, digest);
        }
        self.remember_generation(generation, digest);
    }

    /// Retire the oldest entries until the new page fits both limits. Every entry has one queue position.
    fn make_room(&mut self, wire_bytes: u64) {
        while self.pages.len() >= MAX_DECODED_PAGES || self.bytes > MAX_DECODED_WIRE_BYTES - wire_bytes {
            let Some(oldest) = self.page_order.pop_front() else {
                return;
            };
            if let Some(evicted) = self.pages.remove(&oldest) {
                self.bytes -= evicted.wire_bytes;
                self.forget_checking(oldest, &evicted.page);
            }
        }
    }

    /// Keep a bounded file-generation hint independently of the payload cache. A hint can outlive its page.
    fn remember_generation(&mut self, generation: Option<FileGeneration>, digest: [u8; 32]) {
        let Some(generation) = generation else { return };
        if self.generations.insert(generation, digest).is_some() {
            return;
        }
        if self.generation_order.len() == MAX_DECODED_PAGES
            && let Some(oldest) = self.generation_order.pop_front()
        {
            self.generations.remove(&oldest);
        }
        self.generation_order.push_back(generation);
    }
}

/// Whether a page's package path tables resolve now as they did when it was read.
pub(super) type Current<'a> = &'a dyn Fn(&AdoptedTables) -> bool;

/// The exact encoded checking pair and the package paths its own decoder adopted, independently of Body IR.
#[derive(Clone)]
pub(super) struct CheckingIdentity {
    pub(super) digest: [u8; 32],
    pub(super) tables: Option<AdoptedTables>,
}

/// Immutable admitted checking fields borrowed from an entry of the existing page cache.
pub(super) struct CheckingPair {
    pub(super) local: Arc<internal_models_native::CheckerFields>,
    pub(super) final_value: Arc<internal_models_native::CheckerFields>,
    pub(super) identity: CheckingIdentity,
}

/// A decoded checker page before this request resolves its typed executable scope against the pinned snapshot.
#[derive(Clone)]
pub(super) struct DecodedBodyPage {
    pub(super) record: GraphBodyRecord,
    /// An owner row that names its body item, until the item is opened; the record then holds the body.
    pub(super) stored: Option<incan_frontend::typechecker::executable_frames::StoredExecutableOwner>,
    pub(super) scope_digest: Option<String>,
    /// Encoded bytes of the body item fetched for this page, which its record now holds; zero when the page carried
    /// its body.
    pub(super) item_bytes: u64,
    /// The package path tables the page was read through, and what they named then; none when read without a
    /// resolver.
    pub(super) tables: Option<AdoptedTables>,
    pub(super) checking: Option<CheckingIdentity>,
}

static DECODED: Mutex<Option<DecodedPages>> = Mutex::new(None);

/// Checking pairs admitted through the validating codec, so each check reports its own new checking decodes.
static DECODES: AtomicUsize = AtomicUsize::new(0);

/// Read a record from that exact file generation without opening, reading or hashing its payload.
pub(super) fn observed(generation: FileGeneration, identity: &str, current: Current<'_>) -> Option<DecodedBodyPage> {
    let guard = DECODED.lock().ok()?;
    let pages = guard.as_ref()?;
    let digest = pages.generations.get(&generation)?;
    pages.lookup(*digest, identity, current)
}

/// Recover the earlier logical record when another file contains those exact bytes under the same owner.
pub(super) fn decoded(
    digest: [u8; 32],
    identity: &str,
    generation: Option<FileGeneration>,
    current: Current<'_>,
) -> Option<DecodedBodyPage> {
    let mut guard = DECODED.lock().ok()?;
    let pages = guard.as_mut()?;
    let record = pages.lookup(digest, identity, current)?;
    pages.remember_generation(generation, digest);
    Some(record)
}

/// Borrow a checking pair by its exact bytes while its declaring package paths still resolve identically.
pub(super) fn checking(digest: [u8; 32], identity: &str, current: Current<'_>) -> Option<CheckingPair> {
    let guard = DECODED.lock().ok()?;
    guard.as_ref()?.lookup_checking(digest, identity, current)
}

/// Record a successful checking-codec evaluation at the decoder boundary, independently of page admission.
pub(super) fn note_checking_decode() {
    DECODES.fetch_add(1, Ordering::Relaxed);
}

/// Keep one admitted complete page and the exact file generation that delivered it; `bytes` is its wire length.
pub(super) fn remember(digest: [u8; 32], generation: Option<FileGeneration>, record: &DecodedBodyPage, bytes: usize) {
    let Ok(mut guard) = DECODED.lock() else {
        return;
    };
    let pages = guard.get_or_insert_with(DecodedPages::default);
    pages.keep(digest, record, recorded_length(bytes), generation);
}

/// Pages decoded by this process so far; a check reports the difference across its own activation.
pub(crate) fn decodes() -> usize {
    DECODES.load(Ordering::Relaxed)
}

/// Drop every checked page this worker keeps, as an idle worker does; the next read decodes its page again.
pub(crate) fn release() {
    if let Ok(mut guard) = DECODED.lock() {
        *guard = None;
    }
}

/// The checked pages this worker keeps and the bytes they were decoded from.
pub(crate) fn inventory() -> (usize, u64) {
    DECODED
        .lock()
        .ok()
        .and_then(|guard| guard.as_ref().map(|pages| (pages.pages.len(), pages.bytes)))
        .unwrap_or((0, 0))
}

#[cfg(test)]
mod tests {
    use super::{DecodedBodyPage, DecodedPages, GraphBodyRecord, MAX_DECODED_PAGES, MAX_DECODED_WIRE_BYTES};

    /// Populate the ordinary cache with distinct authenticated positions without reusing a digest.
    fn admit_page(cache: &mut DecodedPages, position: usize, bytes: u64) -> [u8; 32] {
        let mut digest = [0; 32];
        digest[..std::mem::size_of::<usize>()].copy_from_slice(&position.to_be_bytes());
        let page = DecodedBodyPage {
            record: GraphBodyRecord {
                identity: format!("owner-{position}"),
                local: Default::default(),
                final_value: Default::default(),
                body_ir: None,
            },
            stored: None,
            scope_digest: None,
            item_bytes: 0,
            tables: None,
            checking: Some(super::CheckingIdentity { digest, tables: None }),
        };
        cache.keep(digest, &page, bytes, None);
        digest
    }

    /// One new page at capacity preserves the warm suffix and evicts the oldest page.
    #[test]
    fn page_eviction_keeps_the_warm_suffix() {
        let mut cache = DecodedPages::default();
        let oldest = admit_page(&mut cache, 0, 10);
        let warm = admit_page(&mut cache, 1, 10);
        for position in 2..=MAX_DECODED_PAGES {
            admit_page(&mut cache, position, 10);
        }
        assert_eq!(cache.pages.len(), MAX_DECODED_PAGES);
        assert!(cache.lookup(oldest, "owner-0", &|_| true).is_none());
        assert!(cache.lookup(warm, "owner-1", &|_| true).is_some());
        assert!(cache.lookup_checking(oldest, "owner-0", &|_| true).is_none());
        assert!(cache.lookup_checking(warm, "owner-1", &|_| true).is_some());
        assert_eq!(cache.checking_pages.len(), cache.pages.len());
        if let Some(page) = cache.lookup(warm, "owner-1", &|_| true) {
            cache.keep([255; 32], &page, 10, None);
        }
        assert!(cache.lookup(warm, "owner-1", &|_| true).is_none());
        assert!(cache.lookup_checking(warm, "owner-1", &|_| true).is_some());
        assert_eq!(cache.checking_pages.get(&warm), Some(&[255; 32]));
        assert_eq!(cache.checking_pages.len(), cache.pages.len());

        let mut cache = DecodedPages::default();
        let oldest = admit_page(&mut cache, 0, MAX_DECODED_WIRE_BYTES / 2);
        let warm = admit_page(&mut cache, 1, MAX_DECODED_WIRE_BYTES / 2);
        let oversized = admit_page(&mut cache, 2, MAX_DECODED_WIRE_BYTES + 1);
        assert_eq!(cache.bytes, MAX_DECODED_WIRE_BYTES);
        assert!(cache.lookup(oversized, "owner-2", &|_| true).is_none());
        assert!(cache.lookup(oldest, "owner-0", &|_| true).is_some());
        admit_page(&mut cache, 1, MAX_DECODED_WIRE_BYTES / 2);
        assert_eq!(cache.bytes, MAX_DECODED_WIRE_BYTES);
        assert!(cache.lookup(oldest, "owner-0", &|_| true).is_some());

        let newest = admit_page(&mut cache, 3, 10);
        assert_eq!(cache.bytes, MAX_DECODED_WIRE_BYTES / 2 + 10);
        assert!(cache.lookup(oldest, "owner-0", &|_| true).is_none());
        assert!(cache.lookup(warm, "owner-1", &|_| true).is_some());
        assert!(cache.lookup(newest, "owner-3", &|_| true).is_some());
    }

    /// A page that fetched its body item is charged the item too: two small rows whose items fill the bound do not
    /// both stay, and an item past the bound is not kept at all.
    #[test]
    fn a_page_is_charged_the_body_item_it_holds() {
        let page = |position: usize, item_bytes: u64| {
            let mut digest = [0; 32];
            digest[..std::mem::size_of::<usize>()].copy_from_slice(&position.to_be_bytes());
            let page = DecodedBodyPage {
                record: GraphBodyRecord {
                    identity: format!("owner-{position}"),
                    local: Default::default(),
                    final_value: Default::default(),
                    body_ir: None,
                },
                stored: None,
                scope_digest: None,
                item_bytes,
                tables: None,
                checking: None,
            };
            (digest, page)
        };
        let mut cache = DecodedPages::default();
        let (first, held) = page(0, MAX_DECODED_WIRE_BYTES / 2);
        cache.keep(first, &held, 10, None);
        assert_eq!(cache.bytes, MAX_DECODED_WIRE_BYTES / 2 + 10);
        let (second, held) = page(1, MAX_DECODED_WIRE_BYTES / 2);
        cache.keep(second, &held, 10, None);
        assert_eq!(cache.bytes, MAX_DECODED_WIRE_BYTES / 2 + 10);
        assert!(cache.lookup(first, "owner-0", &|_| true).is_none());
        assert!(cache.lookup(second, "owner-1", &|_| true).is_some());
        let (oversized, held) = page(2, MAX_DECODED_WIRE_BYTES);
        cache.keep(oversized, &held, 10, None);
        assert!(cache.lookup(oversized, "owner-2", &|_| true).is_none());
        assert!(cache.lookup(second, "owner-1", &|_| true).is_some());
    }

    /// A kept page read through package path tables is lent only while they resolve as they did; read again through
    /// tables that resolve otherwise, it replaces the kept page and is charged once.
    #[test]
    fn a_page_whose_paths_resolve_otherwise_is_read_again_and_replaced() {
        use incan_frontend::package_paths::AdoptedTables;
        let tables = |digest: u8| AdoptedTables {
            paths: std::sync::Arc::from([]),
            digest: [digest; 32],
        };
        let page = |digest: u8| DecodedBodyPage {
            record: GraphBodyRecord {
                identity: "owner".into(),
                local: Default::default(),
                final_value: Default::default(),
                body_ir: None,
            },
            stored: None,
            scope_digest: None,
            item_bytes: 0,
            tables: Some(tables(digest)),
            checking: Some(super::CheckingIdentity {
                digest: [9; 32],
                tables: Some(tables(8)),
            }),
        };
        let key = [7; 32];
        let mut cache = DecodedPages::default();
        cache.keep(key, &page(1), 10, None);
        let now = |digest: u8| move |held: &AdoptedTables| held.digest == [digest; 32];
        assert!(cache.lookup(key, "owner", &now(1)).is_some());
        assert!(cache.lookup_checking([9; 32], "owner", &now(8)).is_some());
        assert!(cache.lookup_checking([9; 32], "owner", &now(2)).is_none());
        assert!(cache.lookup_checking([9; 32], "another-owner", &now(8)).is_none());
        assert!(
            cache.lookup(key, "owner", &now(2)).is_none(),
            "a moved declaration's page was lent"
        );
        cache.keep(key, &page(2), 10, None);
        assert!(cache.lookup(key, "owner", &now(2)).is_some());
        assert!(cache.lookup(key, "owner", &now(1)).is_none());
        assert_eq!((cache.pages.len(), cache.page_order.len(), cache.bytes), (1, 1, 10));
    }

    /// Measure the allocations retained for checked body pages and confirm the whole batch stays warm.
    #[test]
    fn decoded_body_cache_retains_the_measured_working_set() -> Result<(), Box<dyn std::error::Error>> {
        use crate::frontend::{graph_body_output::tests::checked_body_page_inputs, graph_body_pages::decode_body_page};
        use sha2::{Digest, Sha256};

        let inputs = checked_body_page_inputs()?;
        let mut digests = Vec::with_capacity(inputs.len());
        let mut cache = DecodedPages::default();
        for (identity, encoded) in &inputs {
            let digest = <[u8; 32]>::from(Sha256::digest(encoded));
            let page = decode_body_page(encoded, identity).map_err(|why| format!("{why:?}"))?;
            cache.keep(digest, &page, super::recorded_length(encoded.len()), None);
            digests.push(digest);
        }
        let pages = cache.pages.len();
        let wire_bytes = cache.bytes;
        assert_eq!(inputs.len(), 384);
        assert_eq!(pages, inputs.len());
        for ((identity, _), digest) in inputs.iter().zip(digests.iter()) {
            assert!(cache.lookup(*digest, identity, &|_| true).is_some());
        }
        let live_before_release = crate::memory_readings::live_heap();
        drop(cache);
        let released = if live_before_release < 0 {
            None
        } else {
            Some(live_before_release - crate::memory_readings::live_heap())
        };
        println!(
            "retained decoded body pages: {pages}, wire bytes: {wire_bytes}, live heap bytes released: {released:?}"
        );
        Ok(())
    }
}
