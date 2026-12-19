//! Plan products this worker process has already read, by the bytes they were read from.
//!
//! A resident worker lowers one program edit after edit, and every edit restores each unchanged module's bodies from
//! the same module page. Decoding a page's events and placing their products through the Crumb codec costs more than
//! lowering many bodies, so the worker keeps what it read: each module page by the digest of its bytes, its module
//! name and its placement, and on that page each restored product by the inputs it was restored with. A product
//! placed on the keyed route is kept by its bytes and the nodes it was placed at. Every kept value is immutable and
//! fully determined by its key, so what it restores is exactly what a fresh read restores; the stores start over
//! rather than grow past their bounds.

mod full_pages;

use std::collections::HashMap;
use std::ops::Deref;
use std::sync::{Arc, Mutex};

use incan_mir_plan_native::{
    ExternalFunction, FunctionSlot, NominalReference, PlacedRecord, ProductNominal, RestoreApplicability,
};
use sha2::{Digest, Sha256};

use full_pages::FullPages;

use crate::plan_indices::recorded_length;
use crate::plan_modules::{AdmittedPage, AdmittedProduct, PublicationPage, SegmentRange};
use crate::program_entries::modules::PositionedModule;
use crate::record_positions::placed_record;
use crate::scalar_store::AdmittedPayload;

/// Distinct placements one worker keeps.
const MAX_PLACEMENTS: usize = 16384;
/// Distinct module pages one worker keeps.
const MAX_PAGES: usize = 4096;

static PLACED: Mutex<Option<ResidentPlacements>> = Mutex::new(None);
static PAGES: Mutex<Option<ResidentPages>> = Mutex::new(None);
/// Module pages with their events, by the digest of their bytes, and the bytes they were read from in all.
static FULL_PAGES: Mutex<Option<FullPages<PublicationPage>>> = Mutex::new(None);
/// The bytes of module pages with their events one worker keeps: one program's pages, many times over.
const MAX_FULL_PAGE_BYTES: u64 = 2 << 30;
/// Bound admitted directory and reuse metadata by the size of their verified backing.
const MAX_PAGE_BYTES: u64 = MAX_FULL_PAGE_BYTES;
/// Bound positioned products by the total encoded product size retained across placements.
const MAX_PLACED_BYTES: u64 = MAX_FULL_PAGE_BYTES;

#[derive(Default)]
struct ResidentPlacements {
    entries: HashMap<[u8; 32], PlacedRecord>,
    bytes: u64,
}

/// A verified member before the current unit's carrier fold and runtime redirects.
// E2-finalized-plan-slot-interop and E2-current-whole-plan-applicability retain the native restore result together.
pub(crate) struct FinalizedMember {
    /// Helper-bearing members prove roster membership but use their ordinary restore to recover the helpers.
    pub lending: Option<(FunctionSlot, Vec<ExternalFunction>)>,
    pub product: AdmittedProduct,
    pub identity: String,
    pub nominals: Vec<ProductNominal>,
    pub references: Vec<NominalReference>,
    pub applicability: RestoreApplicability,
}

impl FinalizedMember {
    /// Retain the checked inputs and the slot when the ordinary restore carries no helper frames.
    pub(crate) fn retain(
        payload: &AdmittedPayload,
        references: Vec<NominalReference>,
        lending: Option<(&FunctionSlot, &[ExternalFunction])>,
        applicability: RestoreApplicability,
    ) -> Arc<Self> {
        Arc::new(Self {
            lending: lending.map(|(slot, runtime)| (slot.clone(), runtime.to_vec())),
            product: AdmittedProduct {
                key: payload.event.key.clone(),
                digest: payload.digest.clone(),
                // A helper-bearing member proves roster membership. Its body and helpers are restored together.
                helpers: Vec::new(),
            },
            identity: payload.event.identity.clone(),
            nominals: payload.function.nominals().to_vec(),
            references,
            applicability,
        })
    }

    /// A mixed roster can lend the slots that keep their placement through the current carrier fold.
    pub(crate) fn lends_unchanged_in_mixed_module(&self) -> bool {
        self.lending.as_ref().is_some_and(|(slot, _)| slot.keeps_placement())
    }
}

pub(crate) type FinalizedSlots = HashMap<([u8; 32], String, i64), Arc<FinalizedMember>>;

#[derive(Default)]
struct ResidentPages {
    pages: HashMap<[u8; 32], Arc<ResidentPage>>,
    bytes: u64,
    finalized_bytes: u64,
}

/// Previously settled outcomes backed by one positioned page.
#[derive(Default)]
struct PositionedOutcomes {
    slots: Option<Arc<FinalizedSlots>>,
    module: Option<Arc<PositionedModule>>,
}

/// Admitted member products and the authenticated segment that supplies their immutable page.
#[derive(Default)]
struct RestoredProducts {
    members: HashMap<[u8; 32], Arc<AdmittedPayload>>,
    segment: Option<SegmentRange>,
}

/// What a product restored from a module page is a function of besides the page's bytes: the body's frame name, its
/// file and line, overflow policy, checker witness, producer profile, and independently selected meaning and positions.
/// A page without a new placement keeps the event's own current position map.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RestoreInputs<'a> {
    pub frame: &'a str,
    pub file: &'a str,
    pub line: i64,
    pub overflow: bool,
    pub reads: &'a str,
    pub generation: &'a str,
    /// Checked frame meaning if the selected namespace carries it separately.
    pub meaning: Option<&'a str>,
    /// Current node placement when the admitted page requires it.
    pub positions: Option<&'a [(i64, i64)]>,
}

impl RestoreInputs<'_> {
    /// The digest of every input, each length-prefixed, the positions after whether there are any.
    pub(crate) fn digest(&self) -> [u8; 32] {
        let mut hasher = Sha256::new();
        for text in [
            self.frame,
            self.file,
            self.reads,
            self.generation,
            self.meaning.unwrap_or(""),
        ] {
            hasher.update(recorded_length(text.len()).to_le_bytes());
            hasher.update(text.as_bytes());
        }
        hasher.update(self.line.to_le_bytes());
        hasher.update([u8::from(self.overflow)]);
        match self.positions {
            None => hasher.update([0]),
            Some(positions) => {
                hasher.update([1]);
                hasher.update(recorded_length(positions.len()).to_le_bytes());
                for (node, column) in positions {
                    hasher.update(node.to_le_bytes());
                    hasher.update(column.to_le_bytes());
                }
            }
        }
        hasher.finalize().into()
    }
}

/// One module page as this worker read it, and each product restored from it by its restore inputs. A product is
/// added once and never changed.
pub struct ResidentPage {
    page: AdmittedPage,
    /// The bytes the page was read from; none for a page read for one request only.
    bytes: u64,
    cache_key: Option<[u8; 32]>,
    /// Products by their restore inputs, sharing the page's last verified segment identity.
    restored: Mutex<RestoredProducts>,
    /// One completed positioned inventory for this content, keyed by the checked body inputs.
    finalized: Mutex<Option<PositionedOutcomes>>,
}

impl Deref for ResidentPage {
    type Target = AdmittedPage;

    fn deref(&self) -> &AdmittedPage {
        &self.page
    }
}

impl ResidentPage {
    /// A page read for this request only.
    pub fn unkept(page: AdmittedPage) -> Arc<Self> {
        Arc::new(Self {
            page,
            bytes: 0,
            cache_key: None,
            restored: Mutex::new(RestoredProducts::default()),
            finalized: Mutex::new(None),
        })
    }

    /// Reuse a matching range only when the earlier authentication established freshness.
    pub(crate) fn authenticated_segment(&self, range: &SegmentRange) -> bool {
        self.restored
            .lock()
            .is_ok_and(|held| held.segment.as_ref().is_some_and(|kept| kept.authenticates(range)))
    }

    /// Retain the identity of the verified range for an unchanged request.
    pub(crate) fn remember_segment(&self, range: SegmentRange) {
        if let Ok(mut held) = self.restored.lock() {
            held.segment = Some(range);
        }
    }

    /// The product restored from this page for `inputs`, restored with `restore` the first time; a product that does
    /// not restore is not kept, so its reason is given again.
    pub fn restored<E>(
        &self,
        inputs: &RestoreInputs<'_>,
        restore: impl FnOnce() -> Result<AdmittedPayload, E>,
    ) -> Result<Arc<AdmittedPayload>, E> {
        let key = inputs.digest();
        if let Ok(guard) = self.restored.lock()
            && let Some(kept) = guard.members.get(&key)
        {
            return Ok(kept.clone());
        }
        let payload = Arc::new(restore()?);
        if let Ok(mut guard) = self.restored.lock() {
            guard.members.insert(key, payload.clone());
        }
        Ok(payload)
    }

    /// Borrow the prior complete inventory while the current request checks its body witnesses.
    pub(crate) fn finalized(&self) -> Option<Arc<FinalizedSlots>> {
        self.finalized.lock().ok()?.as_ref()?.slots.clone()
    }

    /// Borrow the complete module without consulting its member restoration cache.
    pub(crate) fn positioned_module(&self) -> Option<Arc<PositionedModule>> {
        self.finalized.lock().ok()?.as_ref()?.module.clone()
    }

    /// Retain the completed module alongside any reusable members while it fits the existing page budget.
    pub(crate) fn keep_finalized(&self, slots: Option<FinalizedSlots>, module: Option<PositionedModule>) {
        let Some(key) = self.cache_key else {
            return;
        };
        if self.bytes == 0 || self.bytes > MAX_FULL_PAGE_BYTES {
            return;
        }
        let slots = slots.filter(|slots| {
            !slots.values().any(|member| member.lending.is_none())
                || slots.values().any(|member| member.lends_unchanged_in_mixed_module())
        });
        if slots.is_none() && module.is_none() {
            return;
        }
        if let Ok(mut guard) = PAGES.lock()
            && let Some(pages) = guard.as_mut()
        {
            if !pages
                .pages
                .get(&key)
                .is_some_and(|page| std::ptr::eq(page.as_ref(), self))
            {
                return;
            }
            let exists = self.finalized.lock().is_ok_and(|value| value.is_some());
            if !exists && pages.finalized_bytes.saturating_add(self.bytes) > MAX_FULL_PAGE_BYTES {
                for page in pages.pages.values() {
                    if let Ok(mut value) = page.finalized.lock() {
                        *value = None;
                    }
                }
                pages.finalized_bytes = 0;
            }
            if let Ok(mut kept) = self.finalized.lock() {
                if kept.is_none() {
                    pages.finalized_bytes += self.bytes;
                }
                let outcomes = kept.get_or_insert_with(PositionedOutcomes::default);
                if module.is_some() && self.page.reuse.is_some() {
                    if let Ok(mut restored) = self.restored.lock() {
                        restored.members.clear();
                    }
                    outcomes.slots = None;
                } else if let Some(slots) = slots {
                    if let Ok(mut restored) = self.restored.lock() {
                        for ((key, _, _), member) in &slots {
                            if member.lending.is_some() {
                                restored.members.remove(key);
                            }
                        }
                    }
                    outcomes.slots = Some(Arc::new(slots));
                }
                if let Some(module) = module {
                    outcomes.module = Some(Arc::new(module));
                }
            }
        }
    }
}

/// The page this worker read for the same content, module and placement, or the one `read` makes now with the number
/// of bytes it read; `content` is the SHA-256 digest of the page's bytes. `None` when `read` refuses, which is not
/// kept.
pub fn resident_page(
    content: &[u8; 32],
    module: &str,
    inspect: bool,
    read: impl FnOnce() -> Option<(AdmittedPage, u64)>,
) -> Option<Arc<ResidentPage>> {
    let key = page_key(content, module, inspect);
    if let Ok(guard) = PAGES.lock()
        && let Some(kept) = guard.as_ref().and_then(|pages| pages.pages.get(&key))
    {
        return Some(kept.clone());
    }
    let (page, bytes) = read()?;
    if bytes > MAX_PAGE_BYTES {
        return Some(ResidentPage::unkept(page));
    }
    let page = Arc::new(ResidentPage {
        page,
        bytes,
        cache_key: Some(key),
        restored: Mutex::new(RestoredProducts::default()),
        finalized: Mutex::new(None),
    });
    if let Ok(mut guard) = PAGES.lock() {
        let pages = guard.get_or_insert_with(ResidentPages::default);
        if let Some(current) = pages.pages.get(&key) {
            return Some(current.clone());
        }
        if pages.pages.len() >= MAX_PAGES || pages.bytes.saturating_add(bytes) > MAX_PAGE_BYTES {
            *pages = ResidentPages::default();
        }
        pages.pages.insert(key, page.clone());
        pages.bytes += bytes;
    }
    Some(page)
}

/// Bind a page directory and its backing to the exact content and placement selected for its owner.
pub(crate) fn page_key(content: &[u8; 32], module: &str, inspect: bool) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(recorded_length(module.len()).to_le_bytes());
    hasher.update(module.as_bytes());
    hasher.update([u8::from(inspect)]);
    hasher.update(content);
    hasher.finalize().into()
}

/// The page with its events this worker read and checked for `content`, the selected content and placement key, or the
/// one `read` makes now with the number of bytes it read. A worker restoring every unchanged module of an edit then
/// reads, hashes and decodes only the pages whose content changed. A page `read` refuses is not kept, and its refusal
/// is returned as `read` gave it.
pub(crate) fn resident_full_page<E>(
    content: &[u8; 32],
    read: impl FnOnce() -> Result<(PublicationPage, u64), E>,
) -> Result<Arc<PublicationPage>, E> {
    FullPages::read(&FULL_PAGES, *content, read)
}

/// Place a product's bytes at `positions` in `file` from `line`, or read the placement this worker already made of
/// the same bytes at the same nodes; the flag says whether the worker kept it. Only Lowering's own product reads place
/// products, so this stays inside the crate.
pub(crate) fn resident_placed(
    encoded: &[u8],
    positions: &[(i64, i64)],
    file: &str,
    line: i64,
) -> Result<(PlacedRecord, bool), String> {
    let key = placement_key(encoded, positions, file, line);
    if let Ok(guard) = PLACED.lock()
        && let Some(kept) = guard.as_ref().and_then(|placements| placements.entries.get(&key))
    {
        return Ok((kept.clone(), true));
    }
    let placed = placed_record(encoded, positions, file, line)?;
    let bytes = recorded_length(encoded.len());
    if bytes <= MAX_PLACED_BYTES
        && let Ok(mut guard) = PLACED.lock()
    {
        let placements = guard.get_or_insert_with(ResidentPlacements::default);
        if let Some(kept) = placements.entries.get(&key) {
            return Ok((kept.clone(), true));
        }
        if placements.entries.len() >= MAX_PLACEMENTS || placements.bytes.saturating_add(bytes) > MAX_PLACED_BYTES {
            *placements = ResidentPlacements::default();
        }
        placements.entries.insert(key, placed.clone());
        placements.bytes += bytes;
    }
    Ok((placed, false))
}

/// Drop scratch placements and individually decoded member products. A complete module can still lend its immutable
/// slots after the next request has authenticated the exact selected page and checked placement context.
pub fn release_idle_scratch() {
    if let Ok(mut guard) = PLACED.lock() {
        *guard = None;
    }
    if let Ok(mut guard) = PAGES.lock()
        && let Some(pages) = guard.as_mut()
    {
        let mut bytes = 0;
        pages.pages.retain(|_, page| {
            let Ok(mut outcomes) = page.finalized.lock() else {
                return false;
            };
            let Some(outcomes) = outcomes.as_mut().filter(|outcomes| outcomes.module.is_some()) else {
                return false;
            };
            outcomes.slots = None;
            if let Ok(mut restored) = page.restored.lock() {
                restored.members = HashMap::new();
            }
            bytes += page.bytes;
            true
        });
        pages.pages.shrink_to_fit();
        pages.bytes = bytes;
        pages.finalized_bytes = bytes;
    }
    if let Ok(mut guard) = FULL_PAGES.lock()
        && let Some(pages) = guard.as_mut()
    {
        pages.clear();
    }
}

/// What the worker keeps between requests and the source bytes each group covers. A restored product's source
/// envelope also belongs to its mapped page. Its wire charge is attributed here without implying an extra mapping.
pub fn resident_inventory() -> Vec<(&'static str, usize, u64)> {
    let mut inventory = Vec::new();
    if let Ok(guard) = PAGES.lock()
        && let Some(pages) = guard.as_ref()
    {
        let mut restored_count = 0;
        let mut restored_bytes = 0;
        for page in pages.pages.values() {
            if let Ok(restored) = page.restored.lock() {
                restored_count += restored.members.len();
                restored_bytes += restored
                    .members
                    .values()
                    .map(|product| recorded_length(product.wire_bytes))
                    .sum::<u64>();
            }
        }
        inventory.push(("lowering module pages", pages.pages.len(), pages.bytes));
        inventory.push(("lowering restored products", restored_count, restored_bytes));
    }
    if let Ok(guard) = FULL_PAGES.lock()
        && let Some(pages) = guard.as_ref()
    {
        let (count, bytes) = pages.inventory();
        inventory.push(("lowering module pages with events", count, bytes));
    }
    if let Ok(guard) = PLACED.lock()
        && let Some(placements) = guard.as_ref()
    {
        inventory.push(("lowering placed products", placements.entries.len(), placements.bytes));
    }
    inventory
}

/// The digest of everything a placement is a function of: the product bytes, each node position, the file and line.
fn placement_key(encoded: &[u8], positions: &[(i64, i64)], file: &str, line: i64) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(recorded_length(encoded.len()).to_le_bytes());
    hasher.update(encoded);
    hasher.update(recorded_length(positions.len()).to_le_bytes());
    for (node, column) in positions {
        hasher.update(node.to_le_bytes());
        hasher.update(column.to_le_bytes());
    }
    hasher.update(recorded_length(file.len()).to_le_bytes());
    hasher.update(file.as_bytes());
    hasher.update(line.to_le_bytes());
    hasher.finalize().into()
}
