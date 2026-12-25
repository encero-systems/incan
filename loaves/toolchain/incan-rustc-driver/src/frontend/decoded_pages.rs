//! Graph body pages this driver process has already checked, by observed file generation and byte digest.
//!
//! A resident worker checks one program keystroke after keystroke, and the engine offers it the same unchanged pages
//! each time. Decoding and authenticating a page through the shared checker codec costs more than checking the body
//! afresh, so a later request for the same bytes and owner reuses the authenticated record while it is retained.
//! A stable file with a retained observation needs no new read or hash. Replacement is observed independently.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use incan_frontend::checker_records::GraphBodyRecord;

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
    /// Borrow the authenticated identity before sharing its immutable payload with a new invocation.
    fn lookup(&self, digest: [u8; 32], identity: &str) -> Option<DecodedBodyPage> {
        let cached = self.pages.get(&digest)?;
        (cached.page.record.identity == identity).then(|| cached.page.clone())
    }

    /// Admit a digest and its optional file observation, retaining existing values when the digest is already cached.
    /// The page is charged its row's bytes and the bytes of the body item it holds.
    fn keep(&mut self, digest: [u8; 32], record: &DecodedBodyPage, row_bytes: u64, generation: Option<FileGeneration>) {
        let wire_bytes = row_bytes.saturating_add(record.item_bytes);
        if wire_bytes > MAX_DECODED_WIRE_BYTES {
            return;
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
}

static DECODED: Mutex<Option<DecodedPages>> = Mutex::new(None);

/// Pages admitted through the codec, so each check reports exactly its own new decodes.
static DECODES: AtomicUsize = AtomicUsize::new(0);

/// Read a record from that exact file generation without opening, reading or hashing its payload.
pub(super) fn observed(generation: FileGeneration, identity: &str) -> Option<DecodedBodyPage> {
    let guard = DECODED.lock().ok()?;
    let pages = guard.as_ref()?;
    let digest = pages.generations.get(&generation)?;
    pages.lookup(*digest, identity)
}

/// Recover the earlier logical record when another file contains those exact bytes under the same owner.
pub(super) fn decoded(digest: [u8; 32], identity: &str, generation: Option<FileGeneration>) -> Option<DecodedBodyPage> {
    let mut guard = DECODED.lock().ok()?;
    let pages = guard.as_mut()?;
    let record = pages.lookup(digest, identity)?;
    pages.remember_generation(generation, digest);
    Some(record)
}

/// Keep one newly admitted record and the exact file generation that delivered it; `bytes` is the row's length.
pub(super) fn remember(digest: [u8; 32], generation: Option<FileGeneration>, record: &DecodedBodyPage, bytes: usize) {
    DECODES.fetch_add(1, Ordering::Relaxed);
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
        assert!(cache.lookup(oldest, "owner-0").is_none());
        assert!(cache.lookup(warm, "owner-1").is_some());

        let mut cache = DecodedPages::default();
        let oldest = admit_page(&mut cache, 0, MAX_DECODED_WIRE_BYTES / 2);
        let warm = admit_page(&mut cache, 1, MAX_DECODED_WIRE_BYTES / 2);
        let oversized = admit_page(&mut cache, 2, MAX_DECODED_WIRE_BYTES + 1);
        assert_eq!(cache.bytes, MAX_DECODED_WIRE_BYTES);
        assert!(cache.lookup(oversized, "owner-2").is_none());
        assert!(cache.lookup(oldest, "owner-0").is_some());
        admit_page(&mut cache, 1, MAX_DECODED_WIRE_BYTES / 2);
        assert_eq!(cache.bytes, MAX_DECODED_WIRE_BYTES);
        assert!(cache.lookup(oldest, "owner-0").is_some());

        let newest = admit_page(&mut cache, 3, 10);
        assert_eq!(cache.bytes, MAX_DECODED_WIRE_BYTES / 2 + 10);
        assert!(cache.lookup(oldest, "owner-0").is_none());
        assert!(cache.lookup(warm, "owner-1").is_some());
        assert!(cache.lookup(newest, "owner-3").is_some());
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
        assert!(cache.lookup(first, "owner-0").is_none());
        assert!(cache.lookup(second, "owner-1").is_some());
        let (oversized, held) = page(2, MAX_DECODED_WIRE_BYTES);
        cache.keep(oversized, &held, 10, None);
        assert!(cache.lookup(oversized, "owner-2").is_none());
        assert!(cache.lookup(second, "owner-1").is_some());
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
            assert!(cache.lookup(*digest, identity).is_some());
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
